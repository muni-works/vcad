//! Booleans with a lofted solid as an operand (lymb, rose#37).
//!
//! The report: `[difference loft box]` came out inside-out (≈ box volume) and
//! `[intersection loft [difference big-box cut]]` came out empty. Neither was
//! the loft: loon's booleans are subject-LAST (`[difference tool subject]` =
//! subject − tool, see `lib/src/lib.loon`), so both expressions asked for the
//! cut tool minus the loft. These tests pin, end to end through loon and the
//! kernel, that a superellipse-section loft is an outward solid that behaves
//! in every boolean slot — for either section winding — and that the operand
//! order means what lib.loon says it means.
//!
//! Section points are written with float math only, so the test isolates the
//! kernel from loon's int-division semantics.

use std::f64::consts::PI;
use vcad_eval::{evaluate_document, EvalOptions};
use vcad_loon::eval_vcad;

/// Signed volume of the single root solid. Signed on purpose: an inside-out
/// solid must fail here rather than be rescued by `abs()`.
fn signed_volume(src: &str) -> f64 {
    let doc = eval_vcad(src, None).expect("loon eval");
    let scene = evaluate_document(&doc, &EvalOptions::default()).expect("kernel eval");
    assert!(scene.failures.is_empty(), "failures: {:?}", scene.failures);
    scene.parts[0]
        .solid
        .as_ref()
        .expect("loft booleans stay BRep (no mesh fallback)")
        .volume()
}

const SE_N: f64 = 3.0;
const SE_K: usize = 48;
const W: f64 = 40.0;
const H: f64 = 30.0;

/// n = 3 superellipse, `k` points, half-axes (a, b) — float math only.
fn se_pts(a: f64, b: f64) -> Vec<(f64, f64)> {
    let e = 2.0 / SE_N;
    let spow = |v: f64| v.signum() * v.abs().max(1e-9).powf(e);
    (0..SE_K)
        .map(|i| {
            let t = i as f64 * 2.0 * PI / SE_K as f64;
            (a * spow(t.cos()), b * spow(t.sin()))
        })
        .collect()
}

fn shoelace(pts: &[(f64, f64)]) -> f64 {
    (0..pts.len())
        .map(|i| {
            let (x0, y0) = pts[i];
            let (x1, y1) = pts[(i + 1) % pts.len()];
            x0 * y1 - x1 * y0
        })
        .sum::<f64>()
        .abs()
        / 2.0
}

/// A loft of identical superellipse sections in the YZ plane at x = 0, 10,
/// 20, 30. `flip` describes the sections on a left-handed frame (u = -Y), so
/// the loops wind the other way round the stacking axis.
fn loft_src(flip: bool) -> String {
    let u = if flip { "0.0 -1.0 0.0" } else { "0.0 1.0 0.0" };
    let pts: String = se_pts(W / 2.0, H / 2.0)
        .iter()
        .map(|(a, b)| format!("{a:.12} {b:.12} "))
        .collect();
    let sec = |x: f64| format!("[sketch {x:.1} 0.0 0.0 {u} 0.0 0.0 1.0 #[[polygon #[{pts}]]]]");
    format!(
        "[loft #[{} {} {} {}]]",
        sec(0.0),
        sec(10.0),
        sec(20.0),
        sec(30.0)
    )
}

/// The half-space x ≥ 15 (within reach of the loft): cuts the loft in half.
const HALF_BOX: &str = "[translate 15.0 -100.0 -100.0 [cube 100.0 200.0 200.0]]";
const HALF_BOX_VOL: f64 = 100.0 * 200.0 * 200.0;
/// A box that swallows the loft.
const BIG_BOX: &str = "[translate -50.0 -100.0 -100.0 [cube 200.0 200.0 200.0]]";

fn close(v: f64, want: f64, what: &str) {
    assert!(
        (v - want).abs() <= 1e-6 * want.abs().max(1.0),
        "{what}: volume {v}, want {want}"
    );
}

#[test]
fn superellipse_loft_is_outward_for_either_winding() {
    let want = shoelace(&se_pts(W / 2.0, H / 2.0)) * 30.0;
    for flip in [false, true] {
        close(
            signed_volume(&loft_src(flip)),
            want,
            &format!("loft flip={flip}"),
        );
    }
}

#[test]
fn loft_minus_box_is_subject_last() {
    let loft_vol = shoelace(&se_pts(W / 2.0, H / 2.0)) * 30.0;
    for flip in [false, true] {
        let l = loft_src(flip);
        // [difference tool subject] = subject − tool: loft minus the box.
        close(
            signed_volume(&format!("[difference {HALF_BOX} {l}]")),
            loft_vol / 2.0,
            &format!("loft − box, flip={flip}"),
        );
        // The rose#37 spelling, [difference loft box], is box − loft. Pinned so
        // the "inside-out" reading of it can't come back as a kernel bug.
        close(
            signed_volume(&format!("[difference {l} {HALF_BOX}]")),
            HALF_BOX_VOL - loft_vol / 2.0,
            &format!("box − loft, flip={flip}"),
        );
    }
}

#[test]
fn loft_intersections_keep_the_loft() {
    let loft_vol = shoelace(&se_pts(W / 2.0, H / 2.0)) * 30.0;
    for flip in [false, true] {
        let l = loft_src(flip);
        // A containing box keeps all of the loft, in either slot.
        close(
            signed_volume(&format!("[intersection {l} {BIG_BOX}]")),
            loft_vol,
            &format!("loft ∩ big, flip={flip}"),
        );
        close(
            signed_volume(&format!("[intersection {BIG_BOX} {l}]")),
            loft_vol,
            &format!("big ∩ loft, flip={flip}"),
        );
        // Faces crossing the loft (L4).
        close(
            signed_volume(&format!("[intersection {l} {HALF_BOX}]")),
            loft_vol / 2.0,
            &format!("loft ∩ half, flip={flip}"),
        );
        // loft ∩ (big − half) = loft − half. Written subject-last; the
        // subject-first spelling [difference BIG HALF] is half − big = ∅, which
        // is the "intersection with a swallowing box is empty" report.
        close(
            signed_volume(&format!(
                "[intersection {l} [difference {HALF_BOX} {BIG_BOX}]]"
            )),
            loft_vol / 2.0,
            &format!("loft ∩ (big − half), flip={flip}"),
        );
    }
}
