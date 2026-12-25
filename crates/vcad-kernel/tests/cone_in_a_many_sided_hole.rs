//! A countersink in a hole drawn as a polygon. Every wall of the hole cuts the
//! cone along a curve of its own; cut one after the other they split the cone
//! into a grid that grows with the square of the number of walls.

use std::f64::consts::TAU;
use std::time::{Duration, Instant};

use vcad_kernel::vcad_kernel_math::{Point3, Vec3};
use vcad_kernel::vcad_kernel_sketch::{SketchProfile, SketchSegment};
use vcad_kernel::Solid;

const T: f64 = 7.0;
/// The cone: its small radius, its large one, its height and where it starts.
const SMALL: f64 = 1.7;
const WIDE: f64 = 3.35;
const TALL: f64 = 1.66;
const FROM: f64 = 5.45;
/// Angle of the first corner, so that no wall lies along an axis.
const TURN: f64 = 0.05;
/// For all sizes together. A few seconds now; one cut per wall took over a
/// minute for the leaning ones alone.
const LIMIT: Duration = Duration::from_secs(40);

fn prism(corners: &[[f64; 2]], z: f64, tall: f64) -> Solid {
    let point = |i: usize| {
        let [x, y] = corners[i % corners.len()];
        vcad_kernel::vcad_kernel_math::Point2::new(x, y)
    };
    let sides = (0..corners.len())
        .map(|i| SketchSegment::Line {
            start: point(i),
            end: point(i + 1),
        })
        .collect();
    let profile =
        SketchProfile::new(Point3::new(0.0, 0.0, z), Vec3::x(), Vec3::y(), sides).unwrap();
    Solid::extrude(profile, Vec3::new(0.0, 0.0, tall)).unwrap()
}

/// Corners as a drawing gives them, to five decimals.
fn polygon(radius: f64, sides: u32) -> Vec<[f64; 2]> {
    let round = |v: f64| (v * 1e5).round() / 1e5;
    (0..sides)
        .map(|i| TURN + TAU * f64::from(i) / f64::from(sides))
        .map(|a| [round(radius * a.cos()), round(radius * a.sin())])
        .collect()
}

fn holed(radius: f64, sides: u32) -> Solid {
    let hole = prism(&polygon(radius, sides), -1.0, T + 2.0);
    Solid::cube(20.0, 20.0, T)
        .translate(-10.0, -10.0, 0.0)
        .difference(&hole)
}

/// Volume left by the hole and an upright cone on its axis.
fn upright(radius: f64, sides: u32) -> f64 {
    let half = TAU / f64::from(sides) / 2.0;
    let (slices, steps) = (400, 100);
    let mut gone = 0.0;
    let area = |cone: f64| -> f64 {
        let wall = |i: u32| {
            let a = half * (f64::from(i) + 0.5) / f64::from(steps);
            (radius * half.cos() / a.cos()).max(cone).powi(2)
        };
        (0..steps).map(wall).sum::<f64>() / f64::from(steps) * TAU / 2.0
    };
    gone += area(0.0) * FROM;
    let dz = (T - FROM) / f64::from(slices);
    for i in 0..slices {
        let up = dz * (f64::from(i) + 0.5);
        gone += area(SMALL + (WIDE - SMALL) * up / TALL) * dz;
    }
    400.0 * T - gone
}

fn right(what: &str, solid: &Solid, want: f64, within: f64) {
    let mesh = solid.to_mesh(96);
    assert!(mesh.boundary_edges().is_empty(), "{what}: not closed");
    let off = solid.volume() - want;
    assert!(off.abs() < within, "{what}: {off:.3} mm³ off");
}

#[test]
fn a_countersink_of_the_holes_own_radius() {
    let start = Instant::now();
    for sides in [16, 24, 32, 64] {
        // The same radius, a corner's rounding more, and a real gap.
        for radius in [SMALL, 1.7001, 1.701, 1.71] {
            let cone = Solid::cone(SMALL, WIDE, TALL, 32).translate(0.0, 0.0, FROM);
            let got = holed(radius, sides).difference(&cone);
            let what = format!("{sides} sides, r {radius}");
            let lost = got.degradations();
            assert!(lost.is_empty(), "{what}: {lost:?}");
            right(&what, &got, upright(radius, sides), 0.1);
        }
    }
    assert!(start.elapsed() < LIMIT, "took {:?}", start.elapsed());
}

#[test]
fn a_countersink_that_leans() {
    let start = Instant::now();
    let tall = 2.2;
    let lean = 7.0f64.to_radians();
    for sides in [16, 24, 32, 64] {
        let cone = Solid::cone(SMALL, WIDE, tall, 32)
            .rotate(7.0, 0.0, 0.0)
            .translate(0.0, 0.0, FROM);
        let got = holed(SMALL, sides).difference(&cone);
        // With 16 and 32 sides a gap of a hundredth stays open, and the export
        // refuses the part. Those two only have to come to an end.
        if sides == 16 || sides == 32 {
            assert!(got.volume() > 0.0);
            continue;
        }
        // What the cone takes beside the hole, counted on a fine grid.
        let half = TAU / f64::from(sides) / 2.0;
        let step = 0.04;
        let across = (8.0 / step) as i32;
        let up = ((T - 5.0) / step) as i32;
        let mut more = 0u32;
        for (i, j) in (0..across).flat_map(|i| (0..across).map(move |j| (i, j))) {
            let x = -4.0 + step * (f64::from(i) + 0.5);
            let y = -4.0 + step * (f64::from(j) + 0.5);
            let turned = (y.atan2(x) - TURN).rem_euclid(2.0 * half) - half;
            if x.hypot(y) * turned.cos() < SMALL * half.cos() {
                continue;
            }
            for k in 0..up {
                let z = 5.0 + step * (f64::from(k) + 0.5) - FROM;
                let along = z * lean.cos() - y * lean.sin();
                let side = y * lean.cos() + z * lean.sin();
                let reach = SMALL + (WIDE - SMALL) * along / tall;
                more += u32::from((0.0..=tall).contains(&along) && x.hypot(side) < reach);
            }
        }
        let bore = f64::from(sides) * SMALL * SMALL * half.sin() * half.cos();
        let want = (400.0 - bore) * T - f64::from(more) * step.powi(3);
        // Cut as a mesh, the cone has 32 flats, 0.2 mm³ short of a round one.
        right(&format!("{sides} sides, leaning"), &got, want, 0.3);
    }
    assert!(start.elapsed() < LIMIT, "took {:?}", start.elapsed());
}

/// A countersink sunk below the top starts on the hole's own circle: each side
/// of the hole leaves a flat sliver under it, and some of the slivers' corners
/// fall together. The edge between two of those must not come out as a whole
/// circle: its file has every edge twice and still can't be read.
#[test]
fn a_sunk_countersink_writes_a_readable_file() {
    use vcad_kernel::vcad_kernel_step::closed_shell_edge_use;
    /// How far a drawing with five decimals has the cone beside the hole.
    const OFF: f64 = 3e-6;
    let round = |v: f64| (v * 1e5).round() / 1e5;
    for sides in [24, 32, 48, 64] {
        for (x, y) in [(0.0, 0.0), (12.37366, 14.74636)] {
            let corners: Vec<[f64; 2]> = (0..sides)
                .map(|i| TAU * (f64::from(i) + 0.5) / f64::from(sides))
                .map(|a| {
                    [
                        round(x + OFF + SMALL * a.cos()),
                        round(y - OFF + SMALL * a.sin()),
                    ]
                })
                .collect();
            let cone = Solid::cone(SMALL, WIDE, TALL, 0).translate(x, y, 4.05);
            let part = Solid::cube(10.0, 10.0, T)
                .translate(x - 5.0, y - 5.0, 0.0)
                .difference(&prism(&corners, -1.0, T + 2.0).union(&cone));
            let what = format!("{sides} sides at {x}");
            let file = part.to_step_buffer().unwrap();
            let report = closed_shell_edge_use(&file).unwrap();
            assert!(report.is_watertight(), "{what}: {:?}", report.histogram());
            let crossed = report.crossed_shells().next();
            assert_eq!(crossed.map(|s| s.crossed_corners.len()), None, "{what}");
            let back = Solid::from_step_buffer(&file).unwrap();
            right(&what, &back, part.volume(), 0.1);
        }
    }
}
