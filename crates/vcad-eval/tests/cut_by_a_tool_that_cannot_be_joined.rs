//! `base - (a ∪ b)` is `(base - a) - b`. So a cutting tool whose pieces can only
//! be joined as triangles doesn't have to cost the part its exact faces.

use vcad_eval::checked::evaluate_root_solids_with_sheet_metal;
use vcad_kernel::SolidFidelity;

/// Two round bars of the same radius, one across the other, 1 mm into each
/// other: joining them comes out as triangles.
const BARS: &str = "[union [translate -20 0 0 [rotate 0 90 0 [cylinder 15 40]]] \
    [translate 0 -20 29 [rotate -90 0 0 [cylinder 15 40]]]]";
/// Takes from both bars, but not where they run into each other.
const BLOCK: &str = "[translate 9 9 -5 [cube 30 30 40]]";

/// Volume of the block outside both bars, moved up by `moved`, by columns.
fn left_of_the_block(moved: f64) -> f64 {
    const N: usize = 1500;
    let step = 30.0 / N as f64;
    let half = |across: f64, along: f64| {
        let inside = across.abs() < 15.0 && along.abs() < 20.0;
        inside.then(|| (225.0 - across * across).sqrt())
    };
    let at = |i: usize| 9.0 + (i as f64 + 0.5) * step;
    let mut sum = 0.0;
    for (x, y) in (0..N * N).map(|k| (at(k / N), at(k % N))) {
        // The bars don't overlap here, and no column leaves the block upwards.
        let bar = |h: Option<f64>, z: f64| {
            h.map_or(0.0, |h| ((z + h).min(35.0) - (z - h).max(-5.0)).max(0.0))
        };
        sum += 40.0 - bar(half(y, x), moved) - bar(half(x, y), moved + 29.0);
    }
    sum * step * step
}

#[test]
fn the_part_is_cut_piece_by_piece_and_stays_exact() {
    let root = |shape: &str| {
        let doc = vcad_loon::eval_vcad(&format!("[root {shape} \"steel\"]"), None).unwrap();
        let mut roots = evaluate_root_solids_with_sheet_metal(&doc).unwrap();
        roots.remove(0).solid.unwrap()
    };
    assert_eq!(root(BARS).fidelity(), SolidFidelity::TriangleSoup);
    let hole = "[translate 30 30 -10 [cylinder 3 60]]";
    let drilled = std::f64::consts::PI * 9.0 * 40.0;
    for (name, shape, want) in [
        (
            "alone",
            format!("[difference {BARS} {BLOCK}]"),
            left_of_the_block(0.0),
        ),
        (
            "moved",
            format!("[difference [translate 0 0 1 {BARS}] {BLOCK}]"),
            left_of_the_block(1.0),
        ),
        (
            "with another tool",
            format!("[pipe {BLOCK} [difference {BARS}] [difference {hole}]]"),
            left_of_the_block(0.0) - drilled,
        ),
    ] {
        let part = root(&shape);
        assert_eq!(part.fidelity(), SolidFidelity::Analytic, "{name}");
        assert_eq!(part.degradations(), &[], "{name}");
        assert!(part.is_closed(), "{name}");
        let got = part.volume();
        assert!(
            (got - want).abs() < 2e-3 * want,
            "{name}: {got}, not {want}"
        );
    }
}
