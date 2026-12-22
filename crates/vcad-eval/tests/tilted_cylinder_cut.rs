//! A tilted plane through a cylinder's side wall that misses both end caps
//! used to return an EMPTY solid with `ok: true` (volume 0, 0 triangles):
//! the section is a closed ellipse whose trimmed span has coincident ends,
//! so its chord length read as zero and the boolean took the no-crossing
//! fast path (see `vcad-kernel-booleans/tests/closed_section_loop.rs`).
//!
//! These are the field repros, evaluated end to end through loon. Volumes
//! are held to the inscribed-64-gon deficit of the cylinder (0.16%), the
//! coarsest the kernel tessellates a round wall at default settings.

use std::collections::HashMap;
use std::f64::consts::PI;

use vcad_eval::{evaluate_document, EvalOptions};
use vcad_loon::eval_vcad;

const R: f64 = 6.4;

fn open_edges(positions: &[f32], indices: &[u32]) -> usize {
    let key = |i: u32| {
        let v = &positions[i as usize * 3..i as usize * 3 + 3];
        [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
    };
    let mut net = HashMap::<_, i32>::new();
    for t in indices.as_chunks::<3>().0 {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a == b {
                continue;
            }
            let (lo, hi, d) = if a < b { (a, b, 1) } else { (b, a, -1) };
            *net.entry((lo, hi)).or_default() += d;
        }
    }
    net.values().map(|n| n.unsigned_abs() as usize).sum()
}

fn signed_volume(positions: &[f32], indices: &[u32]) -> f64 {
    let p = |i: u32| {
        let v = &positions[i as usize * 3..i as usize * 3 + 3];
        [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
    };
    indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| {
            let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

fn eval(src: &str) -> (usize, f64) {
    let doc = eval_vcad(src, None).expect("loon eval");
    let scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluates");
    assert_eq!(scene.parts.len(), 1, "one root part");
    let m = &scene.parts[0].mesh;
    (
        open_edges(&m.positions, &m.indices),
        signed_volume(&m.positions, &m.indices),
    )
}

fn tol(whole: f64) -> f64 {
    let step = 2.0 * PI / 64.0;
    (1.0 - step.sin() / step) * whole
}

fn check(name: &str, src: &str, want: f64, whole: f64) {
    let (open, vol) = eval(src);
    assert!(
        (vol - want).abs() <= tol(whole),
        "{name}: volume {vol:.3}, analytic {want:.3} (tol {:.3})",
        tol(whole)
    );
    assert_eq!(open, 0, "{name}: open edges (volume {vol:.3})");
}

/// Plane through the centre, side wall only: exactly half the cylinder at
/// every tilt and either tilt axis — and the difference keeps the other
/// half.
#[test]
fn side_wall_only_cuts_keep_half_the_cylinder() {
    let whole = PI * R * R * 24.0;
    for (name, src) in [
        ("int_0", include_str!("fixtures/tilted_cylinder/int_0.loon")),
        ("int_1", include_str!("fixtures/tilted_cylinder/int_1.loon")),
        ("int_5", include_str!("fixtures/tilted_cylinder/int_5.loon")),
        (
            "int_14",
            include_str!("fixtures/tilted_cylinder/int_14.loon"),
        ),
        (
            "int_45",
            include_str!("fixtures/tilted_cylinder/int_45.loon"),
        ),
        (
            "int_x14",
            include_str!("fixtures/tilted_cylinder/int_x14.loon"),
        ),
        (
            "diff_14",
            include_str!("fixtures/tilted_cylinder/diff_14.loon"),
        ),
    ] {
        check(name, src, whole / 2.0, whole);
    }
}

/// The controls: a box (no curved wall) and a plane that also crosses the
/// bottom cap. Both were right before the fix and must stay right.
#[test]
fn controls_box_and_cap_crossing() {
    check(
        "box_14",
        include_str!("fixtures/tilted_cylinder/box_14.loon"),
        1200.0,
        2400.0,
    );
    // Cylinder z ∈ [−1, 23] above z = x·tan 14°: the column over (x, y)
    // is 23 − max(−1, x·t) = 24 − max(0, 1 + x·t), so
    // V = 24·πr² − ∫ max(0, 1 + x·t)·2√(r² − x²) dx (Simpson, 20k panels).
    let t = 14f64.to_radians().tan();
    let m = 20_000;
    let dx = 2.0 * R / f64::from(m);
    let integral = (0..=m)
        .map(|i| {
            let x = -R + f64::from(i) * dx;
            let w = if i == 0 || i == m {
                1.0
            } else if i % 2 == 1 {
                4.0
            } else {
                2.0
            };
            w * (1.0 + x * t).max(0.0) * 2.0 * (R * R - x * x).max(0.0).sqrt()
        })
        .sum::<f64>()
        * dx
        / 3.0;
    let whole = PI * R * R * 24.0;
    check(
        "cap_14",
        include_str!("fixtures/tilted_cylinder/cap_14.loon"),
        whole - integral,
        whole,
    );
}
