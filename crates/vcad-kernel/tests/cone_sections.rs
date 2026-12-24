//! Cones that run out through the side of a part, touch its edge, or are cut
//! by a slanted plane. Every result has to be closed, keep its surfaces, and
//! have the volume of the shape it stands for, as a mesh and in STEP.

use std::f64::consts::PI;
use vcad_kernel::Solid;

const T: f64 = 2.0;
const HOLE: f64 = 1.7;
/// Radius of the countersink at the face; 45° down from there.
const WIDE: f64 = 3.0;

/// Radius of a countersink at height `z` of the plate, 0 below its tip.
fn sink(z: f64) -> f64 {
    let r = WIDE - (T - z);
    if r > HOLE {
        r
    } else {
        0.0
    }
}

/// Area of the discs `(x, y, r)` inside the rectangle `w` × `h`, each part
/// counted once.
fn covered(discs: &[(f64, f64, f64)], w: f64, h: f64) -> f64 {
    let n = 2000;
    let dx = w / f64::from(n);
    let strip = |i| {
        let x = (f64::from(i) + 0.5) * dx;
        let mut spans: Vec<(f64, f64)> = discs
            .iter()
            .filter_map(|(cx, cy, r)| {
                let half = (r * r - (x - cx).powi(2)).max(0.0).sqrt();
                let span = ((cy - half).max(0.0), (cy + half).min(h));
                (span.1 > span.0).then_some(span)
            })
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut upto, mut sum) = (0.0f64, 0.0);
        for (a, b) in spans {
            sum += (b - a.max(upto)).max(0.0);
            upto = upto.max(b);
        }
        sum
    };
    (0..n).map(strip).sum::<f64>() * dx
}

/// Volume of a plate `w` × `h` with countersunk holes at `at`; `holes` says
/// whether the holes are drilled as well.
fn plate(w: f64, h: f64, at: &[[f64; 2]], holes: bool) -> f64 {
    let n = 200;
    let dz = T / f64::from(n);
    let cut = |i| {
        let z = (f64::from(i) + 0.5) * dz;
        let r = sink(z).max(if holes { HOLE } else { 0.0 });
        let discs: Vec<_> = at.iter().map(|p| (p[0], p[1], r)).collect();
        covered(&discs, w, h)
    };
    w * h * T - (0..n).map(cut).sum::<f64>() * dz
}

/// `slack` is what the facets of a STEP read back may take, 64 to a circle.
fn closed(what: &str, solid: &Solid, slack: f64) {
    let worse = solid.degradations();
    assert!(worse.is_empty(), "{what}: {worse:?}");
    for segments in [32, 64, 96] {
        let mesh = solid.to_mesh(segments);
        let open = mesh.boundary_edges().len();
        assert_eq!(open, 0, "{what}, {segments} segments: open edges");
    }
    let step = solid.to_step_buffer().unwrap();
    let back = Solid::from_step_buffer(&step).unwrap();
    let open = back.to_mesh(64).boundary_edges().len();
    assert_eq!(open, 0, "{what}, STEP read back: open edges");
    let off = back.volume() - solid.volume();
    assert!(off.abs() < slack, "{what}: {off:.3} mm³ off in STEP");
}

fn right(what: &str, solid: &Solid, want: f64) {
    closed(what, solid, 0.05);
    let off = solid.volume() - want;
    assert!(off.abs() < 0.06, "{what}: {off:.3} mm³ off");
}

fn cut(w: f64, h: f64, at: &[[f64; 2]]) -> (Solid, Solid) {
    let joined = |make: &dyn Fn(&[f64; 2]) -> Solid| {
        let first = make(&at[0]);
        at[1..].iter().fold(first, |all, p| all.union(&make(p)))
    };
    // 0.2 past the face.
    let sinks = joined(&|p| {
        Solid::cone(HOLE, WIDE + 0.2, WIDE + 0.2 - HOLE, 32).translate(p[0], p[1], T - WIDE + HOLE)
    });
    let holes = joined(&|p| Solid::cylinder(HOLE, T + 2.0, 32).translate(p[0], p[1], -1.0));
    let sunk = Solid::cube(w, h, T).difference(&sinks);
    let drilled = sunk.difference(&holes);
    (sunk, drilled)
}

fn check(what: &str, w: f64, h: f64, at: &[[f64; 2]]) {
    let (sunk, drilled) = cut(w, h, at);
    right(what, &sunk, plate(w, h, at, false));
    right(&format!("{what}, drilled"), &drilled, plate(w, h, at, true));
}

#[test]
fn a_countersink_may_touch_the_edge() {
    check("one edge", 40.0, 20.0, &[[37.0, 10.0]]);
    check("corner", 40.0, 20.0, &[[37.0, 17.0]]);
    check("two edges across", 6.0, 20.0, &[[3.0, 10.0]]);
    check(
        "touching one edge, through the other",
        5.0,
        20.0,
        &[[2.0, 10.0]],
    );
}

#[test]
fn a_countersink_may_run_out_through_the_side() {
    for over in [0.001, 0.05, 0.15, 0.5, 1.2, 1.5, 3.0, 4.0] {
        let at = [[37.0 + over, 10.0]];
        check(&format!("{over} over the edge"), 40.0, 20.0, &at);
    }
}

#[test]
fn a_countersink_may_run_out_at_a_corner_or_next_to_another() {
    check("over the corner", 40.0, 20.0, &[[38.0, 18.0]]);
    check("beside the corner", 40.0, 20.0, &[[37.4, 17.4]]);
    check("two in a row", 40.0, 20.0, &[[37.3, 5.0], [37.3, 15.0]]);
}

#[test]
fn a_plane_cuts_a_cone_at_any_angle() {
    let full = PI * 10.0 / 3.0 * (16.0 + 32.0 + 64.0);
    for (r0, r1) in [(4.0, 8.0), (8.0, 4.0)] {
        let cone = Solid::cone(r0, r1, 10.0, 32).translate(0.0, 0.0, -5.0);
        let half = Solid::cube(40.0, 40.0, 40.0).translate(-20.0, -20.0, 0.0);
        let mut planes: Vec<(String, Solid)> = [0.0, 5.0, 20.0, 45.0, 70.0, 90.0, 100.0]
            .iter()
            .map(|a| (format!("{a}°"), half.rotate(*a, 0.0, 0.0)))
            .collect();
        for y in [1.0, 3.0, 5.0, 7.9] {
            let beside = half.rotate(90.0, 0.0, 0.0).translate(0.0, -y, 0.0);
            planes.push((format!("{y} beside the axis"), beside));
        }
        for (name, tool) in planes {
            let what = format!("cone {r0} to {r1}, {name}");
            let (rest, piece) = (cone.difference(&tool), cone.intersection(&tool));
            closed(&format!("{what}, rest"), &rest, 0.005 * full);
            closed(&format!("{what}, piece"), &piece, 0.005 * full);
            let off = rest.volume() + piece.volume() - full;
            assert!(off.abs() < 0.005 * full, "{what}: {off:.3} mm³ off");
        }
    }
}
