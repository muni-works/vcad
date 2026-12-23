//! Round holes across a tube, placed over the straight lines that divide its
//! wall.
//!
//! A tube's wall can consist of several faces side by side, and every wall
//! has a seam. A cross hole over such a line used to be left out of the walls
//! there, or its outline had a corner only one of the two walls knew. The
//! part then came out with open edges.

use std::f64::consts::PI;

use vcad_kernel::vcad_kernel_math::{Point2, Point3, Vec3};
use vcad_kernel::vcad_kernel_sketch::{SketchProfile, SketchSegment};
use vcad_kernel::Solid;

const OUTER: f64 = 21.5;
const INNER: f64 = 19.0;
const LENGTH: f64 = 22.0;
const HOLE: f64 = 2.25;

/// A tube along x, from x = 0.
fn tube() -> Solid {
    let bar = |r: f64, from: f64, length: f64| {
        Solid::cylinder(r, length, 0)
            .rotate(0.0, 90.0, 0.0)
            .translate(from, 0.0, 0.0)
    };
    bar(OUTER, 0.0, LENGTH).difference(&bar(INNER, -1.0, LENGTH + 2.0))
}

/// The tube standing on a plate that is flush with it above and below, which
/// divides its outer wall into three.
fn tube_on_plate() -> Solid {
    tube().union(&Solid::cube(5.0, 50.0, 2.0 * OUTER).translate(-5.0, -OUTER, -OUTER))
}

/// A bar across the tube's axis, turned about that axis by `angle`.
fn across(bar: Solid, angle: f64) -> Solid {
    bar.translate(0.0, 0.0, -25.0)
        .rotate(angle, 0.0, 0.0)
        .translate(7.0, 0.0, 0.0)
}

/// A round bar drawn as two half circles that start at `from` degrees.
fn sketched_bar(from: f64) -> Solid {
    let (sin, cos) = from.to_radians().sin_cos();
    let (one, two) = (
        Point2::new(HOLE * cos, HOLE * sin),
        Point2::new(-HOLE * cos, -HOLE * sin),
    );
    let half = |start: Point2, end: Point2| SketchSegment::Arc {
        start,
        end,
        center: Point2::new(0.0, 0.0),
        ccw: true,
    };
    let profile = SketchProfile::new(
        Point3::origin(),
        Vec3::x(),
        Vec3::y(),
        vec![half(one, two), half(two, one)],
    )
    .expect("closed outline");
    Solid::extrude(profile, Vec3::new(0.0, 0.0, 50.0)).expect("bar")
}

/// What the hole takes out of the two walls it passes.
fn removed() -> f64 {
    let steps = 4000;
    let wall = |y: f64| (OUTER * OUTER - y * y).sqrt() - (INNER * INNER - y * y).sqrt();
    (0..steps)
        .map(|i| {
            let y = HOLE * (2.0 * (i as f64 + 0.5) / steps as f64 - 1.0);
            2.0 * (HOLE * HOLE - y * y).sqrt() * wall(y) * 2.0 * HOLE / steps as f64
        })
        .sum::<f64>()
        * 2.0
}

fn check(name: &str, s: &Solid, volume: f64) {
    assert!(s.as_brep().is_some(), "{name}: not exact");
    let open = s.to_mesh(64).boundary_edges().len();
    assert_eq!(open, 0, "{name}: open edges");
    let got = s.volume();
    assert!(
        (got - volume).abs() < 1e-3 * volume,
        "{name}: volume {got}, expected {volume}"
    );
}

#[test]
fn hole_over_the_line_between_two_walls() {
    let part = tube_on_plate();
    let whole = PI * (OUTER * OUTER - INNER * INNER) * LENGTH + 5.0 * 50.0 * 2.0 * OUTER;
    for angle in [0.0, 1.0, 4.0, 30.0, 87.0, 90.0, 178.0] {
        let cut = part.difference(&across(Solid::cylinder(HOLE, 50.0, 0), angle));
        check(&format!("at {angle}"), &cut, whole - removed());
    }
}

#[test]
fn sketched_hole_with_its_seam_anywhere() {
    let whole = PI * (OUTER * OUTER - INNER * INNER) * LENGTH;
    for from in [0.0, 37.0, 90.0, 180.0, 270.0] {
        let cut = tube().difference(&across(sketched_bar(from), 0.0));
        check(&format!("seam at {from}"), &cut, whole - removed());
    }
}
