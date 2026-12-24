//! The same operations on the same input give the same mesh, down to the
//! order of its triangles.
//!
//! The kernel's hash tables used to be seeded at random, each one anew, so
//! building this part twice in one process already gave two orders.

use vcad_kernel::vcad_kernel_math::{Point2, Point3, Vec3};
use vcad_kernel::vcad_kernel_sketch::{SketchProfile, SketchSegment};
use vcad_kernel::Solid;

/// A round bar drawn as two half circles, from the origin along z.
fn sketched_bar(r: f64, length: f64) -> Solid {
    let (one, two) = (Point2::new(r, 0.0), Point2::new(-r, 0.0));
    let half = |start: Point2, end: Point2| SketchSegment::Arc {
        start,
        end,
        center: Point2::new(0.0, 0.0),
        ccw: true,
    };
    let profile = SketchProfile::new(
        Point3::origin(),
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        vec![half(one, two), half(two, one)],
    )
    .expect("closed outline");
    Solid::extrude(profile, Vec3::new(0.0, 0.0, length)).expect("bar")
}

/// A tube with a round hole across it.
fn tube() -> Solid {
    sketched_bar(20.0, 24.0)
        .difference(&sketched_bar(17.0, 26.0).translate(0.0, 0.0, -1.0))
        .difference(
            &sketched_bar(3.0, 50.0)
                .rotate(90.0, 0.0, 0.0)
                .translate(0.0, 25.0, 11.0),
        )
}

#[test]
fn a_part_built_again_has_the_same_mesh() {
    let mesh = || {
        let mesh = tube().merge_coplanar_faces().to_mesh(64);
        (mesh.vertices, mesh.indices)
    };
    let first = mesh();
    assert!(!first.1.is_empty());
    for run in 2..=6 {
        assert!(mesh() == first, "run {run} differs");
    }
}
