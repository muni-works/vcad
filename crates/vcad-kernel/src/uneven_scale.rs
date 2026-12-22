//! Which transforms a round face survives.
//!
//! A sphere, cylinder, cone or torus face is stored as a centre, an axis and
//! radii. Scaled by different amounts in different directions it is no
//! longer that kind of surface (a sphere becomes an ellipsoid), but
//! [`Surface::transform`](vcad_kernel_geom::Surface::transform) can only
//! return the same kind with one new radius, so the solid comes out as a
//! different shape. Planes, bilinear patches and NURBS move point by point
//! and are right under any affine transform, and so is a mesh.
//!
//! The check compares shapes, not factors: it moves points of each round
//! face by the transform and measures how far they land from the surface
//! the kernel would store. Mirrors, even scaling, a cylinder stretched along
//! its own axis and scales that cancel out therefore pass on their own, and
//! a shear (a scale across a rotated part) is caught.

use vcad_kernel_geom::{ConeSurface, CylinderSurface, SphereSurface, TorusSurface};
use vcad_kernel_math::{Point3, Transform, Vec3};
use vcad_kernel_primitives::BRepSolid;

use crate::{Solid, SolidRepr, TriangleMesh};

/// Largest shape error (mm) a transform may give a round face. Far below
/// anything a machine or a tessellation resolves, and far above rounding: a
/// factor of 1.0000001 on a 100 mm radius is off by 0.00001 mm.
pub const MAX_SHAPE_ERROR_MM: f64 = 1e-4;

/// A round face that a transform would give the wrong shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnevenScale {
    /// What the face is: `"ball-shaped"`, `"cylindrical"`, `"conical"` or
    /// `"ring-shaped"`.
    pub face: &'static str,
    /// How far (mm) the stored surface would lie from the true shape.
    pub error_mm: f64,
}

impl std::fmt::Display for UnevenScale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "it has a {} face, and scaling that by different amounts in different \
             directions gives a shape vcad cannot make yet (the result would be up \
             to {:.3} mm off). Scale it by the same amount in every direction, or \
             give the part its final sizes directly (radius, height) instead of \
             scaling it. A cylinder can be stretched along its own axis, and \
             flat-sided parts can be scaled freely",
            self.face, self.error_mm
        )
    }
}

/// Points on a circle to test. The deviation is a second-order harmonic in
/// the angle, so 32 points catch it to within 2 %.
const SAMPLES: usize = 32;

fn circle(x: Vec3, y: Vec3) -> impl Iterator<Item = Vec3> {
    (0..SAMPLES).map(move |i| {
        let u = std::f64::consts::TAU * i as f64 / SAMPLES as f64;
        x * u.cos() + y * u.sin()
    })
}

/// Distance from the axis and height along it, for `p` relative to a centre.
fn axial(p: Vec3, axis: Vec3) -> (f64, f64) {
    let z = p.dot(axis);
    ((p - axis * z).norm(), z)
}

/// Largest distance of the moved face from the surface `transform` makes of
/// it. `None` for a surface that moves exactly.
fn shape_error(
    surface: &dyn vcad_kernel_geom::Surface,
    t: &Transform,
    corners: &[Point3],
) -> Option<(&'static str, f64)> {
    let any = surface.as_any();
    let moved = surface.transform(t);
    let moved = moved.as_any();
    let max = |it: &mut dyn Iterator<Item = f64>| it.fold(0.0_f64, f64::max);

    if let (Some(s), Some(m)) = (
        any.downcast_ref::<CylinderSurface>(),
        moved.downcast_ref::<CylinderSurface>(),
    ) {
        let (x, a) = (*s.ref_dir.as_ref(), *s.axis.as_ref());
        let e = max(&mut circle(x, a.cross(x)).map(|d| {
            let (rho, _) = axial(t.apply_vec(&(d * s.radius)), *m.axis.as_ref());
            (rho - m.radius).abs()
        }));
        return Some(("cylindrical", e));
    }
    if let (Some(s), Some(m)) = (
        any.downcast_ref::<SphereSurface>(),
        moved.downcast_ref::<SphereSurface>(),
    ) {
        let (x, a) = (*s.ref_dir.as_ref(), *s.axis.as_ref());
        let e = max(&mut circle(x, a.cross(x)).flat_map(|d| {
            circle(d, a).map(|p| (t.apply_vec(&(p * s.radius)).norm() - m.radius).abs())
        }));
        return Some(("ball-shaped", e));
    }
    if let (Some(s), Some(m)) = (
        any.downcast_ref::<TorusSurface>(),
        moved.downcast_ref::<TorusSurface>(),
    ) {
        let (x, a) = (*s.ref_dir.as_ref(), *s.axis.as_ref());
        let e = max(&mut circle(x, a.cross(x)).flat_map(|d| {
            circle(d, a).map(move |p| {
                let q = t.apply_vec(&(d * s.major_radius + p * s.minor_radius));
                let (rho, z) = axial(q, *m.axis.as_ref());
                ((rho - m.major_radius).hypot(z) - m.minor_radius).abs()
            })
        }));
        return Some(("ring-shaped", e));
    }
    if let (Some(s), Some(m)) = (
        any.downcast_ref::<ConeSurface>(),
        moved.downcast_ref::<ConeSurface>(),
    ) {
        let (x, a) = (*s.ref_dir.as_ref(), *s.axis.as_ref());
        // A cone has no size of its own: use how far this face reaches.
        let reach = corners
            .iter()
            .map(|p| (*p - s.apex).dot(a).abs())
            .fold(0.0_f64, f64::max);
        let (sin, cos) = (m.half_angle.sin(), m.half_angle.cos());
        let e = max(&mut circle(x, a.cross(x)).map(|d| {
            let q = t.apply_vec(&((a + d * s.half_angle.tan()) * reach));
            let (rho, z) = axial(q, *m.axis.as_ref());
            (rho * cos - z.abs() * sin).abs()
        }));
        return Some(("conical", e));
    }
    None
}

/// The round face of `brep` that ends up furthest from its true shape under
/// `t`. Faces outside the solid's shells are leftovers of earlier operations
/// and don't count.
fn worst_face(brep: &BRepSolid, t: &Transform) -> Option<UnevenScale> {
    let topo = &brep.topology;
    let solid = topo.solids.get(brep.solid_id)?;
    std::iter::once(solid.outer_shell)
        .chain(solid.void_shells.iter().copied())
        .filter_map(|sh| topo.shells.get(sh))
        .flat_map(|sh| sh.faces.iter())
        .filter_map(|f| topo.faces.get(*f))
        .filter_map(|face| {
            let surface = brep.geometry.surfaces.get(face.surface_index)?;
            let corners: Vec<Point3> = std::iter::once(face.outer_loop)
                .chain(face.inner_loops.iter().copied())
                .flat_map(|l| topo.loop_half_edges(l))
                .filter_map(|he| topo.vertices.get(topo.half_edges.get(he)?.origin))
                .map(|v| v.point)
                .collect();
            shape_error(surface.as_ref(), t, &corners)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(face, error_mm)| UnevenScale { face, error_mm })
}

impl Solid {
    /// Would [`Solid::apply_transform`] give one of this solid's round faces
    /// the wrong shape? `None` when the transformed solid is right.
    ///
    /// `apply_transform` itself does not refuse. A caller whose result a
    /// person or an agent uses must ask this first.
    pub fn uneven_scale(&self, transform: &Transform) -> Option<UnevenScale> {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                worst_face(brep, transform).filter(|w| w.error_mm > MAX_SHAPE_ERROR_MM)
            }
            SolidRepr::Mesh(_) | SolidRepr::Empty => None,
        }
    }

    /// [`Solid::apply_transform`] for placing a finished part: where a round
    /// face can't follow the transform, the part's mesh is moved instead.
    /// That has the right shape, but no B-rep any more.
    pub fn place(&self, transform: &Transform) -> Solid {
        if self.uneven_scale(transform).is_none() {
            return self.apply_transform(transform);
        }
        let mesh: TriangleMesh = self.to_mesh(self.segments);
        Solid::from_mesh(mesh).apply_transform(transform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seven rotations and even scales in a row, up to a part 2 m across:
    /// rounding stays a million times below the limit.
    #[test]
    fn rounding_on_a_big_part_is_far_below_the_limit() {
        let shapes = [
            Solid::sphere(1.0, 32),
            Solid::cylinder(1.0, 2.0, 32),
            Solid::cone(1.0, 0.3, 2.0, 32),
            Solid::torus(0.8, 0.2, 32),
        ];
        let mut worst = 0.0_f64;
        for turn in 0..360 {
            let a = f64::from(turn) * 0.97;
            // 0.1, 25.4 and their inverses have no exact binary value.
            let t = [25.4, 0.1, 1.0 / 25.4, 7.3, 1000.0 / 7.3, 0.1, 100.0]
                .iter()
                .fold(Transform::identity(), |t, &f| {
                    Transform::translation(0.1 * f, -3.3, a)
                        .then(&Transform::scale(f, f, f))
                        .then(&Transform::rotation_z(-0.6 * a))
                        .then(&Transform::rotation_y(1.7 * a))
                        .then(&Transform::rotation_x(a))
                        .then(&t)
                });
            for s in &shapes {
                let SolidRepr::BRep(b) = &s.repr else {
                    unreachable!()
                };
                worst = worst.max(worst_face(b, &t).unwrap().error_mm);
            }
        }
        println!("largest rounding error {worst:e} mm");
        assert!(worst < 1e-9, "{worst}");
    }
}
