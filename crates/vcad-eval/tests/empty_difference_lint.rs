//! The empty-difference lint (`vcad_eval::empty_difference`), end to end.
//!
//! Loon's `[difference A B]` is B − A. Written subject-first around a tool
//! the part encloses, it is the empty solid, and nothing else fails: rose#37
//! cut a loft through `[intersection loft [difference box cut]]` and got a
//! part of volume 0. These tests pin that such a difference is reported,
//! and that correctly ordered cuts, crossing cuts and variadic chains are not.

use vcad_eval::empty_difference::EMPTY_DIFFERENCE;
use vcad_eval::{evaluate_document, EvalOptions};
use vcad_loon::eval_vcad;

fn lints(src: &str) -> Vec<String> {
    let doc = eval_vcad(src, None).expect("loon eval");
    let scene = evaluate_document(&doc, &EvalOptions::default()).expect("kernel eval");
    assert!(scene.failures.is_empty(), "failures: {:?}", scene.failures);
    scene
        .warnings
        .into_iter()
        .map(|w| w.error)
        .filter(|e| e.starts_with(EMPTY_DIFFERENCE))
        .collect()
}

/// A ruled loft of n = 3 superellipse sections (float math) along +X,
/// x 0..30, |y| ≤ 20, |z| ≤ 15 — the shape class rose#37 was cutting.
fn loft() -> String {
    let e = 2.0 / 3.0;
    let spow = |v: f64| v.signum() * v.abs().max(1e-9).powf(e);
    let pts: String = (0..48)
        .map(|i| {
            let t = i as f64 * std::f64::consts::TAU / 48.0;
            format!("{:.12} {:.12} ", 20.0 * spow(t.cos()), 15.0 * spow(t.sin()))
        })
        .collect();
    let sec =
        |x: f64| format!("[sketch {x:.1} 0.0 0.0 0.0 1.0 0.0 0.0 0.0 1.0 #[[polygon #[{pts}]]]]");
    format!("[loft #[{} {} {}]]", sec(0.0), sec(15.0), sec(30.0))
}

/// Inside the loft's region: a pocket the loft fully encloses.
const POCKET: &str = "[translate 10.0 -2.0 -2.0 [cube 10.0 4.0 4.0]]";
/// Crosses the loft: x ≥ 15.
const HALF: &str = "[translate 15.0 -100.0 -100.0 [cube 100.0 200.0 200.0]]";
/// Swallows the loft and the half-space box.
const BIG: &str = "[translate -500.0 -500.0 -500.0 [cube 1000.0 1000.0 1000.0]]";

#[test]
fn subject_first_pocket_in_a_loft_warns() {
    // Meant loft − pocket; written subject-first it is pocket − loft = ∅.
    let w = lints(&format!("[difference {} {POCKET}]", loft()));
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].contains("[difference A B] = B − A (subject last); for A − B write [difference B A]"),
        "{}",
        w[0]
    );
    assert!(
        w[0].contains("possibly because the operands") && w[0].contains("may be a kernel failure"),
        "both causes named: {}",
        w[0]
    );
    assert!(
        w[0].contains("(Loft)") && w[0].contains("(Translate)"),
        "{}",
        w[0]
    );
}

#[test]
fn rose37_intersection_through_a_subject_first_difference_warns() {
    // rose#37 L3: [intersection loft [difference BIG cut]] meant loft − cut,
    // but [difference BIG cut] = cut − BIG = ∅, so the part had volume 0.
    let w = lints(&format!(
        "[intersection {} [difference {BIG} {HALF}]]",
        loft()
    ));
    assert_eq!(w.len(), 1, "{w:?}");
}

#[test]
fn correctly_ordered_cuts_do_not_warn() {
    let l = loft();
    for src in [
        format!("[difference {POCKET} {l}]"),
        format!("[difference {HALF} {l}]"),
        format!("[intersection {l} [difference {HALF} {BIG}]]"),
        // A crossing cut that legitimately removes material, either order.
        format!("[difference {l} {HALF}]"),
    ] {
        assert!(lints(&src).is_empty(), "{src}: {:?}", lints(&src));
    }
}

#[test]
fn variadic_chains_are_deliberate_and_never_warn() {
    // [difference a b s] = (s − a) − b. Here s ⊂ a, so it is empty, but a
    // chain says plainly which operand is the subject.
    assert!(lints(&format!("[difference {BIG} {HALF} {}]", loft())).is_empty());
}
