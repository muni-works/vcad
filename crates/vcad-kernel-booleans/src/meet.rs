//! Exact corners on curved edges.
//!
//! The line where a flat and a round face meet, or two round ones, is stored
//! as short chords. A cut across such a chord has to give both faces the same
//! corner. Each of them splits on its own surface, though, one along the chord
//! and one around the bend, and the two corners land a few microns apart.
//! Giving the edge its corner beforehand, on both faces and on the plane of
//! the cut, leaves nothing to guess.

use vcad_kernel_geom::{ConeSurface, CylinderSurface, GeometryStore, Plane};
use vcad_kernel_math::hash::HashMap;
use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::{HalfEdgeId, VertexId};

/// Points closer than this (mm) are one point.
const SAME: f64 = 1e-6;
/// A cut this close (mm) to a corner goes through the corner.
const NEAR: f64 = 1e-4;

/// A face's surface, for telling how far a point is off it.
#[derive(Clone)]
enum Side {
    Flat(Point3, Vec3),
    Round(Point3, Vec3, f64),
    Tapered(Point3, Vec3, f64),
}

impl Side {
    fn of(geom: &GeometryStore, index: usize) -> Option<Side> {
        let surface = geom.surfaces[index].as_any();
        if let Some(p) = surface.downcast_ref::<Plane>() {
            return Some(Side::Flat(p.origin, *p.normal_dir.as_ref()));
        }
        if let Some(c) = surface.downcast_ref::<CylinderSurface>() {
            return Some(Side::Round(c.center, *c.axis.as_ref(), c.radius.abs()));
        }
        let c = surface.downcast_ref::<ConeSurface>()?;
        Some(Side::Tapered(c.apex, *c.axis.as_ref(), c.half_angle))
    }

    /// How far `p` is off the surface, and the way out of it.
    fn miss(&self, p: &Point3) -> (f64, Vec3) {
        match self {
            Side::Flat(origin, normal) => ((*p - *origin).dot(*normal), *normal),
            Side::Round(center, axis, radius) => {
                let d = *p - *center;
                let out = d - *axis * d.dot(*axis);
                let r = out.norm().max(1e-12);
                (r - radius, out / r)
            }
            Side::Tapered(apex, axis, half_angle) => {
                let d = *p - *apex;
                let h = d.dot(*axis);
                let out = d - *axis * h;
                let r = out.norm().max(1e-12);
                let (sin, cos) = half_angle.sin_cos();
                (r * cos - h * sin, out / r * cos - *axis * sin)
            }
        }
    }

    /// Whether the two surfaces share an axis direction, so that they meet
    /// in circles or straight lines, which have corners of their own.
    fn square_to(&self, other: &Side) -> bool {
        let axis = |s: &Side| match s {
            Side::Flat(_, a) | Side::Round(_, a, _) | Side::Tapered(_, a, _) => *a,
        };
        axis(self).cross(axis(other)).norm() < 1e-9
    }
}

/// The point next to `start` that lies on all three surfaces.
fn meeting_point(sides: [&Side; 3], start: Point3) -> Option<Point3> {
    let mut p = start;
    for _ in 0..20 {
        let [(d0, n0), (d1, n1), (d2, n2)] = sides.map(|s| s.miss(&p));
        let det = n0.dot(n1.cross(n2));
        // Surfaces that run into each other fix no point.
        if det.abs() < 1e-3 {
            return None;
        }
        p -= (n1.cross(n2) * d0 + n2.cross(n0) * d1 + n0.cross(n1) * d2) / det;
    }
    sides.iter().all(|s| s.miss(&p).0.abs() < 1e-9).then_some(p)
}

/// The flat, cylindrical and conical faces of a solid: surface and bounding box.
fn cutting_faces(solid: &BRepSolid) -> Vec<(Side, Point3, Point3)> {
    let topo = &solid.topology;
    topo.faces
        .values()
        .filter_map(|face| {
            let side = Side::of(&solid.geometry, face.surface_index)?;
            // A whole wall bounded by two plain circles has no box to read off.
            if !matches!(side, Side::Flat(..)) && topo.loop_len(face.outer_loop) < 8 {
                let far = 1e9;
                return Some((
                    side,
                    Point3::new(-far, -far, -far),
                    Point3::new(far, far, far),
                ));
            }
            let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
            for he in topo.loop_half_edges(face.outer_loop) {
                let p = topo.vertices[topo.half_edges[he].origin].point;
                for (k, x) in [p.x, p.y, p.z].into_iter().enumerate() {
                    lo[k] = lo[k].min(x);
                    hi[k] = hi[k].max(x);
                }
            }
            Some((
                side,
                Point3::new(lo[0], lo[1], lo[2]),
                Point3::new(hi[0], hi[1], hi[2]),
            ))
        })
        .collect()
}

/// Give the curved edges of `solid` a corner where one of `other`'s faces
/// cuts them.
pub(crate) fn corner_edges_at_cuts(solid: &mut BRepSolid, other: &BRepSolid) {
    let topo = &solid.topology;
    let mut uses: HashMap<(VertexId, VertexId), Vec<(HalfEdgeId, usize)>> = HashMap::default();
    let mut order = Vec::new();
    for face in topo.faces.values() {
        for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for he in topo.loop_half_edges(lp) {
                let (p, q) = (topo.half_edges[he].origin, topo.half_edge_dest(he));
                let key = if p < q { (p, q) } else { (q, p) };
                uses.entry(key)
                    .or_insert_with(|| {
                        order.push(key);
                        Vec::new()
                    })
                    .push((he, face.surface_index));
            }
        }
    }
    let mut cuts = Vec::new();
    let mut cutters = None;
    for key in order {
        let &[(first, s0), (second, s1)] = uses[&key].as_slice() else {
            continue;
        };
        let (Some(a), Some(b)) = (Side::of(&solid.geometry, s0), Side::of(&solid.geometry, s1))
        else {
            continue;
        };
        let (from, to) = (topo.vertices[key.0].point, topo.vertices[key.1].point);
        let middle = from + (to - from) * 0.5;
        // A seam whose end sits a hair off its wall is still a seam.
        if s0 == s1 && [from, to].iter().any(|p| a.miss(p).0.abs() >= SAME) {
            continue;
        }
        // A cut from an earlier split, slanting across one round wall, stands
        // for the line right above its chord.
        // A piece of a ring stands for the arc at its height.
        let (b, plain) = if s0 == s1 {
            let normal = match &a {
                Side::Round(_, axis, _) | Side::Tapered(_, axis, _)
                    if axis.dot(to - from).abs() < SAME =>
                {
                    *axis
                }
                _ => a.miss(&middle).1.cross(to - from),
            };
            if normal.norm() < 1e-9 {
                continue;
            }
            (Side::Flat(from, normal.normalize()), false)
        } else {
            let plain = a.square_to(&b);
            (b, plain)
        };
        if a.miss(&middle).0.abs() < SAME && (s0 == s1 || b.miss(&middle).0.abs() < SAME) {
            continue;
        }
        let length = (to - from).norm();
        let mut corners: Vec<(f64, Point3)> = Vec::new();
        for (cutter, lo, hi) in cutters.get_or_insert_with(|| cutting_faces(other)) {
            if plain && matches!(cutter, Side::Flat(..)) {
                continue;
            }
            let (below, above) = (cutter.miss(&from).0, cutter.miss(&to).0);
            if below * above >= 0.0 || below.abs() < NEAR || above.abs() < NEAR {
                continue;
            }
            let t = below / (below - above);
            let near = from + (to - from) * t;
            let reaches = |x: f64, l: f64, h: f64| x > l - 0.01 && x < h + 0.01;
            if !(reaches(near.x, lo.x, hi.x)
                && reaches(near.y, lo.y, hi.y)
                && reaches(near.z, lo.z, hi.z))
            {
                continue;
            }
            let Some(p) = meeting_point([&a, &b, cutter], near) else {
                continue;
            };
            let apart = |q: &Point3| (p - *q).norm() > NEAR;
            if (p - near).norm() < 0.1 * length
                && apart(&from)
                && apart(&to)
                && corners.iter().all(|(_, c)| apart(c))
            {
                corners.push(((p - from).dot(to - from), p));
            }
        }
        if !corners.is_empty() {
            corners.sort_by(|x, y| x.0.total_cmp(&y.0));
            cuts.push((key.0, [first, second], corners));
        }
    }
    if cuts.is_empty() {
        return;
    }
    let topo = &mut solid.topology;
    for (start, edges, corners) in cuts {
        let new: Vec<VertexId> = corners.iter().map(|(_, p)| topo.add_vertex(*p)).collect();
        for he in edges {
            let forward = topo.half_edges[he].origin == start;
            let (loop_id, next) = (topo.half_edges[he].loop_id, topo.half_edges[he].next);
            let mut prev = he;
            for k in 0..new.len() {
                let corner = new[if forward { k } else { new.len() - 1 - k }];
                let added = topo.add_half_edge(corner);
                topo.half_edges[added].loop_id = loop_id;
                topo.half_edges[added].prev = Some(prev);
                topo.half_edges[added].next = next;
                topo.half_edges[prev].next = Some(added);
                if let Some(next) = next {
                    topo.half_edges[next].prev = Some(added);
                }
                prev = added;
            }
            topo.half_edges[he].twin = None;
        }
    }
    crate::repair::pair_half_edges(topo, SAME);
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_kernel_geom::{Circle3d, SurfaceKind};
    use vcad_kernel_math::Transform;
    use vcad_kernel_primitives::{make_cone, make_cylinder};

    #[test]
    fn a_corner_on_a_cones_ring_stays_at_its_height() {
        let mut cone = make_cone(20.0, 22.5, 2.5, 32);
        crate::freeze::freeze_circle_loops(&mut cone, 64);
        let topo = &cone.topology;
        let side = topo
            .faces
            .iter()
            .find(|(_, f)| {
                cone.geometry.surfaces[f.surface_index].surface_type() == SurfaceKind::Cone
            })
            .map(|(id, _)| id)
            .expect("a cone's side");
        let up = Vec3::new(0.0, 0.0, 1.0);
        let ring = Circle3d::with_normal(Point3::new(0.0, 0.0, 1.0), 21.0, up);
        let ring = crate::ssi::IntersectionCurve::Circle(ring);
        let at = Point3::new(0.0, 0.0, 1.0);
        let cut = crate::split::split_conical_face(&mut cone, side, &ring, &at, &at, 64);
        assert_eq!(cut.sub_faces.len(), 2);
        crate::repair::pair_half_edges(&mut cone.topology, SAME);

        let mut hole = make_cylinder(3.0, 14.0, 32);
        let by = Transform::translation(19.0, 1.0, -2.0);
        for v in hole.topology.vertices.values_mut() {
            v.point = by.apply_point(&v.point);
        }
        for s in &mut hole.geometry.surfaces {
            *s = s.transform(&by);
        }
        let before: Vec<Point3> = cone.topology.vertices.values().map(|v| v.point).collect();
        corner_edges_at_cuts(&mut cone, &hole);
        let new: Vec<Point3> = cone
            .topology
            .vertices
            .values()
            .map(|v| v.point)
            .filter(|p| before.iter().all(|q| (*p - *q).norm() > 1e-9))
            .filter(|p| p.z > 0.5 && p.z < 1.5)
            .collect();
        assert_eq!(new.len(), 2, "{new:?}");
        for p in new {
            assert!((p.z - 1.0).abs() < 1e-9 && (p.x.hypot(p.y) - 21.0).abs() < 1e-9);
        }
    }
}
