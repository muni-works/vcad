//! A wedge cut out of a ring only 1 mm wide, with the wedge's tip in the
//! ring's hole. Where the wedge's sides cross the ring's flat faces was looked
//! for at points 1.5 mm apart, so at some angles a crossing was missed and
//! that flat face went missing, without a warning.

use vcad_kernel::vcad_kernel_math::{Point2, Point3, Vec3};
use vcad_kernel::vcad_kernel_sketch::{SketchProfile, SketchSegment};
use vcad_kernel::Solid;

/// Upright prism over the polygon `corners`, from height `from` to `to`.
fn prism(corners: &[(f64, f64)], from: f64, to: f64) -> Solid {
    // Rounded as written in a drawing.
    let at = |i: usize| {
        let (x, y) = corners[i % corners.len()];
        let round = |v: f64| (v * 1e3).round() / 1e3;
        Point2::new(round(x), round(y))
    };
    let segments = (0..corners.len())
        .map(|i| SketchSegment::Line {
            start: at(i),
            end: at(i + 1),
        })
        .collect();
    let origin = Point3::new(0.0, 0.0, from);
    let profile = SketchProfile::new(origin, Vec3::x(), Vec3::y(), segments).unwrap();
    Solid::extrude(profile, Vec3::new(0.0, 0.0, to - from)).unwrap()
}

fn on_circle(r: f64, degrees: f64) -> (f64, f64) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (r * cos, r * sin)
}

fn round(r: f64, sides: u32) -> Vec<(f64, f64)> {
    (0..sides)
        .map(|i| on_circle(r, 360.0 * f64::from(i) / f64::from(sides)))
        .collect()
}

#[test]
fn a_wedge_out_of_a_thin_ring_keeps_its_flat_faces() {
    let mut wrong = Vec::new();
    for sides in [24, 60, 120, 240] {
        let hole = prism(&round(48.0, sides), 8.0, 30.0);
        let disc = prism(&round(49.0, sides), 15.8, 17.8);
        for (a, b) in [(8.6, 27.4), (40.1, 90.4), (153.1, 171.4)] {
            let mid = 0.5 * (a + b);
            let mut corners = vec![(0.0, 0.0)];
            corners.extend([a, mid, b].map(|d| on_circle(90.0, d)));
            let wedge = prism(&corners, 5.0, 40.0);

            // The same piece in both orders. With the hole cut last the
            // volume was always right.
            let ring_first = disc.difference(&hole).intersection(&wedge);
            let hole_last = disc.intersection(&wedge).difference(&hole);
            let truth = hole_last.volume();
            for (order, piece) in [("ring first", ring_first), ("hole last", hole_last)] {
                let open = piece.to_mesh(32).boundary_edges().len();
                let volume = piece.volume();
                if open > 0 || (volume - truth).abs() > 1e-3 * truth {
                    wrong.push((sides, a, order, open, volume, truth));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "sides, angle, order, open edges, volume, truth: {wrong:?}"
    );
}
