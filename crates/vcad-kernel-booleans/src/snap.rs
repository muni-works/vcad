//! Snapping of near-coincident planes and axes between operands.
//!
//! Two operands often meet on a plane both were built to share, but reach it
//! through different float arithmetic: a flange `translate -8.3` of a height-8
//! cylinder has its top at `-0.3000000000000007`, while a body translated to
//! `-0.3` has its base at `-0.3`. The pipeline's coincidence handling is
//! tuned for exactly-equal planes, and a 7e-16 offset sends the shared seam
//! down a different split/classify path that left the K1 flange ∪
//! half-cylinder union with 132 open edges. Offsets this small are float
//! noise, not geometry, so B's face is moved onto A's plane before anything
//! downstream sees it.

use std::collections::BTreeSet;

use vcad_kernel_geom::{ConeSurface, CylinderSurface, Plane, Surface};
use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::FaceId;

fn get(p: &Point3, k: usize) -> f64 {
    [p.x, p.y, p.z][k]
}

fn set(p: &mut Point3, k: usize, v: f64) {
    match k {
        0 => p.x = v,
        1 => p.y = v,
        _ => p.z = v,
    }
}

/// Relative offset below which two parallel planes are the same plane.
const SNAP_REL: f64 = 1e-9;

/// The axis `k` a plane's normal is aligned with, if any.
fn axis_of(p: &Plane) -> Option<usize> {
    let n = p.normal_dir.as_ref();
    let n = [n.x, n.y, n.z];
    (0..3).find(|&k| (n[k].abs() - 1.0).abs() < 1e-12)
}

fn planes(s: &BRepSolid) -> impl Iterator<Item = (FaceId, &Plane)> {
    s.topology.faces.iter().filter_map(|(fid, f)| {
        s.geometry.surfaces[f.surface_index]
            .as_any()
            .downcast_ref::<Plane>()
            .map(|p| (fid, p))
    })
}

/// Move every axis-aligned planar face of `b` that lies within float noise of
/// a parallel face of `a` exactly onto `a`'s plane, vertices included.
pub(crate) fn snap_coplanar_offsets(a: &BRepSolid, b: &mut BRepSolid) {
    let mut targets: [Vec<f64>; 3] = Default::default();
    for (_, p) in planes(a) {
        if let Some(k) = axis_of(p) {
            targets[k].push(get(&p.origin, k));
        }
    }
    let snaps: Vec<(FaceId, usize, f64, f64)> = planes(b)
        .filter_map(|(fid, p)| {
            let k = axis_of(p)?;
            let from = get(&p.origin, k);
            let to = *targets[k].iter().find(|&&t| {
                let d = (t - from).abs();
                d > 0.0 && d <= SNAP_REL * t.abs().max(from.abs()).max(1.0)
            })?;
            Some((fid, k, from, to))
        })
        .collect();

    for (fid, k, from, to) in snaps {
        let tol = SNAP_REL * from.abs().max(1.0);
        let face = &b.topology.faces[fid];
        let surface_index = face.surface_index;
        let loops: Vec<_> = std::iter::once(face.outer_loop)
            .chain(face.inner_loops.iter().copied())
            .collect();
        let verts: Vec<_> = loops
            .into_iter()
            .flat_map(|lp| b.topology.loop_half_edges(lp).collect::<Vec<_>>())
            .map(|he| b.topology.half_edges[he].origin)
            .collect();
        for v in verts {
            let pt = &mut b.topology.vertices[v].point;
            if (get(pt, k) - from).abs() <= tol {
                set(pt, k, to);
            }
        }
        if let Some(p) = b.geometry.surfaces[surface_index]
            .as_any()
            .downcast_ref::<Plane>()
        {
            let mut p = p.clone();
            set(&mut p.origin, k, to);
            b.geometry.surfaces[surface_index] = Box::new(p);
        }
    }
}

/// Two axes closer than this are one axis (mm).
///
/// A hole placed by `36.5·cos 20°` and the countersink typed in as `34.299`
/// miss each other by less than this. No drawing means it: the crossing would
/// be a curve a thousandth out of round.
const SHARED_AXIS: f64 = 1e-3;

/// The axis of a cylinder or cone, and whether it is a cone.
fn turned(s: &dyn Surface) -> Option<(Point3, Vec3, bool)> {
    if let Some(c) = s.as_any().downcast_ref::<CylinderSurface>() {
        return Some((c.center, c.axis.into_inner(), false));
    }
    let k = s.as_any().downcast_ref::<ConeSurface>()?;
    Some((k.apex, k.axis.into_inner(), true))
}

/// From `p` straight across to the axis through `q`, if the two are parallel.
fn across(p: Point3, axis: Vec3, q: Point3, other: Vec3) -> Option<Vec3> {
    let d = q - p;
    (axis.cross(other).norm() <= 1e-9).then(|| d - axis * d.dot(axis))
}

/// `b` with its cones and cylinders moved onto an axis of `a` that they miss
/// by no more than [`SHARED_AXIS`], or `None` when there is nothing to move.
///
/// Only pairs with a cone in them, and only where it changes nothing else:
/// every face that shares a corner with the moved ones must be a plane square
/// to the axis, which stays as it is.
pub(crate) fn share_axes(a: &BRepSolid, b: &BRepSolid) -> Option<BRepSolid> {
    let axes = |s: &BRepSolid| -> Vec<(FaceId, Point3, Vec3, bool)> {
        let faces = s.topology.faces.iter();
        faces
            .filter_map(|(id, f)| {
                let (p, axis, cone) = turned(s.geometry.surfaces[f.surface_index].as_ref())?;
                Some((id, p, axis, cone))
            })
            .collect()
    };
    let (of_a, of_b) = (axes(a), axes(b));
    let corners = |s: &BRepSolid, face: FaceId| -> BTreeSet<_> {
        let f = &s.topology.faces[face];
        let loops = std::iter::once(f.outer_loop).chain(f.inner_loops.iter().copied());
        loops
            .flat_map(|l| s.topology.loop_half_edges(l).collect::<Vec<_>>())
            .map(|he| s.topology.half_edges[he].origin)
            .collect()
    };
    let mut moved: Option<BRepSolid> = None;
    let mut done: BTreeSet<FaceId> = BTreeSet::new();
    for &(face, p, axis, cone) in &of_b {
        if done.contains(&face) {
            continue;
        }
        let shift = of_a
            .iter()
            .filter(|other| cone || other.3)
            .filter_map(|&(_, q, other, _)| across(p, axis, q, other))
            .min_by(|x, y| x.norm().total_cmp(&y.norm()));
        let size = 1.0 + p.to_vec().norm();
        let Some(shift) = shift.filter(|s| s.norm() > 1e-10 * size && s.norm() <= SHARED_AXIS)
        else {
            continue;
        };
        // Everything on this axis moves together.
        let group: BTreeSet<FaceId> = of_b
            .iter()
            .filter(|(_, q, other, _)| {
                across(p, axis, *q, *other).is_some_and(|d| d.norm() <= 1e-9 * size)
            })
            .map(|g| g.0)
            .collect();
        done.extend(&group);
        let verts: BTreeSet<_> = group.iter().flat_map(|&f| corners(b, f)).collect();
        let square = |f: FaceId| {
            b.geometry.surfaces[b.topology.faces[f].surface_index]
                .as_any()
                .downcast_ref::<Plane>()
                .is_some_and(|pl| pl.normal_dir.as_ref().cross(axis).norm() <= 1e-9)
        };
        let alone = b.topology.faces.keys().all(|f| {
            group.contains(&f) || square(f) || corners(b, f).intersection(&verts).next().is_none()
        });
        if !alone {
            continue;
        }
        let out = moved.get_or_insert_with(|| b.clone());
        for v in verts {
            let point = &mut out.topology.vertices[v].point;
            *point += shift;
        }
        let surfaces: BTreeSet<usize> = group
            .iter()
            .map(|&f| b.topology.faces[f].surface_index)
            .collect();
        for i in surfaces {
            let s = out.geometry.surfaces[i].as_any();
            let new: Box<dyn Surface> = if let Some(c) = s.downcast_ref::<CylinderSurface>() {
                let mut c = c.clone();
                c.center += shift;
                Box::new(c)
            } else if let Some(k) = s.downcast_ref::<ConeSurface>() {
                let mut k = k.clone();
                k.apex += shift;
                Box::new(k)
            } else {
                continue;
            };
            out.geometry.surfaces[i] = new;
        }
    }
    moved
}
