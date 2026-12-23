//! When the mesh cut loses the hole too, the part must be an error, never the
//! part without its hole. No drawing is known where that happens, so
//! `VCAD_FORCE_LOST_CUT=1` makes the second cut count as failed.
//! One test per file: it sets that process-wide env knob.

use vcad_eval::{evaluate_document, EvalOptions};

#[test]
fn a_cut_lost_twice_is_an_error() {
    let eval = |part: &str| {
        let doc = vcad_loon::eval_vcad(&format!("[root {part} \"steel\"]"), None).expect("loon");
        let scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluates");
        let failed: Vec<String> = scene.failures.iter().map(|f| f.error.clone()).collect();
        let triangles: usize = (scene.parts.iter()).map(|p| p.mesh.indices.len() / 3).sum();
        (triangles > 0, failed)
    };
    let drilled = "[difference [rotate 0 90 0 [translate 0 0 -30 [cylinder 1 60]]] [torus 10 3]]";
    let cut_again = format!("[difference [translate -30 9 -17 [cube 60 30 40]] {drilled}]");
    let missed = "[difference [translate 40 0 0 [cylinder 2 10]] [torus 10 3]]";

    std::env::set_var("VCAD_FORCE_LOST_CUT", "1");
    for part in [drilled, &cut_again] {
        let (geometry, failed) = eval(part);
        assert_eq!(failed.len(), 1, "{part}");
        assert!(!geometry, "{part}");
        assert!(failed[0].contains("nothing was removed"), "{}", failed[0]);
    }
    // A tool beside the ring has nothing to lose.
    assert_eq!(eval(missed), (true, vec![]));
    std::env::remove_var("VCAD_FORCE_LOST_CUT");
    assert_eq!(eval(drilled), (true, vec![]));
}
