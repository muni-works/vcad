//! Countersinks across a step a few thousandths or hundredths high.
//!
//! Two plates of nearly the same height leave such a step. The piece of the
//! countersink's wall between the two levels used to get lost, and the part
//! came out open or as triangles.

use std::f64::consts::PI;
use vcad_kernel::vcad_kernel_math::{Point2, Point3, Vec3};
use vcad_kernel::vcad_kernel_sketch::{SketchProfile, SketchSegment};
use vcad_kernel::Solid;

/// A prism over `corners`, given in the plane through `origin`.
fn prism(corners: &[(f64, f64)], origin: Point3, x: Vec3, y: Vec3, along: Vec3) -> Solid {
    let at = |i: usize| {
        let (u, v) = corners[i % corners.len()];
        Point2::new(u, v)
    };
    let sides = (0..corners.len())
        .map(|i| SketchSegment::Line {
            start: at(i),
            end: at(i + 1),
        })
        .collect();
    Solid::extrude(SketchProfile::new(origin, x, y, sides).unwrap(), along).unwrap()
}

fn check(name: &str, part: &Solid, volume: f64, tolerance: f64) {
    assert!(
        part.degradations().is_empty(),
        "{name}: {:?}",
        part.degradations()
    );
    assert!(part.brep().is_some(), "{name}: triangles");
    let open = part.to_mesh(32).boundary_edges().len();
    assert_eq!(open, 0, "{name}: open edges");
    let got = part.volume();
    assert!(
        (got - volume).abs() < tolerance,
        "{name}: volume {got}, expected {volume}"
    );
}

/// A countersink 2.2 wide at z = 3, opening at 45 degrees, with its axis at
/// `y`, in a plate 20 x 20 that is `low` high up to y = 12 and `high` beyond,
/// its two halves joined in either order.
fn countersunk(low: f64, high: f64, y: f64) -> ([Solid; 2], f64) {
    let lower = Solid::cube(20.0, 12.0, low);
    let higher = Solid::cube(20.0, 8.0, high).translate(0.0, 12.0, 0.0);
    let tool = Solid::cone(2.2, 4.6, 2.4, 0).translate(10.0, y, 3.0);
    // The cone up to the lower level, then the slices beyond the step.
    let r = |z: f64| 2.2 + z - 3.0;
    let mut gone = PI * (r(low).powi(3) - 2.2f64.powi(3)) / 3.0;
    let slices = 200;
    for k in 0..slices {
        let r = r(low + (high - low) * (k as f64 + 0.5) / slices as f64);
        let d = 12.0 - y;
        let beyond = r * r * (d / r).acos() - d * (r * r - d * d).sqrt();
        gone += beyond * (high - low) / slices as f64;
    }
    let volume = 20.0 * 12.0 * low + 20.0 * 8.0 * high - gone;
    let plates = [lower.union(&higher), higher.union(&lower)];
    (plates.map(|plate| plate.difference(&tool)), volume)
}

/// The step's wall cuts the countersink along two straight lines when it runs
/// through the axis. The half on the low side was never cut off at its level.
#[test]
fn countersink_with_a_step_through_its_axis() {
    for high in [4.606, 4.62, 4.7, 5.2] {
        let (parts, volume) = countersunk(4.6, high, 12.0);
        for part in &parts {
            check(&format!("step to {high}"), part, volume, 0.6);
        }
    }
}

#[test]
fn countersink_with_a_step_beside_its_axis() {
    for high in [4.606, 4.62, 4.7] {
        let (parts, volume) = countersunk(4.6, high, 10.4);
        for part in &parts {
            check(&format!("step to {high}"), part, volume, 0.6);
        }
    }
}

/// The higher plate ends in a slanted side. What is left of the countersink's
/// wall between the two levels then has an end that isn't straight, and it got
/// no triangles at all.
#[test]
fn countersink_across_a_step_with_a_slanted_end() {
    let plate = Solid::cube(40.0, 40.0, 3.6);
    for corner in [3.5, 3.55] {
        let side = [
            (31.0, 5.0),
            (28.6, corner),
            (28.6, 0.0),
            (0.0, 0.0),
            (0.0, 5.0),
        ];
        // Drawn in x and z, 20 deep.
        let slanted = prism(
            &side,
            Point3::new(0.0, 48.0, 0.0),
            Vec3::x(),
            Vec3::z(),
            Vec3::new(0.0, -20.0, 0.0),
        );
        let upper = slanted.intersection(&Solid::cube(40.0, 14.0, 3.606).translate(0.0, 32.0, 0.0));
        let whole = plate.union(&upper);
        let tool = Solid::cone(2.2, 4.6, 2.4, 0).translate(26.0, 30.4, 2.0);
        let part = whole.difference(&tool);
        let gone = PI * (3.8f64.powi(3) - 2.2f64.powi(3)) / 3.0;
        let name = format!("corner at {corner}");
        check(&name, &part, whole.volume() - gone, 0.6);
    }
}
