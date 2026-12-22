//! A part that evaluates cleanly to nothing is not ok: `eval_report` says
//! so, apart from an evaluation failure, and names the inputs that had
//! geometry. Every empty here is empty by construction (disjoint or fully
//! enclosed boxes), so no test depends on a kernel bug.

use std::rc::Rc;

use vcad_eval::cache::{MemoryMeshCache, RootMeshCache};
use vcad_eval::empty_root::{EMPTY_INPUTS, EMPTY_RESULT};
use vcad_render::report::{eval_report, EvalReport, PartReport};
use vcad_render::with_root_cache;

/// A small box minus a box that swallows it.
const GONE: &str = "[difference [cube 50 30 5] [translate 20 10 1 [cube 5 5 2]]]";

fn json(src: &str) -> String {
    let doc = vcad_loon::eval_vcad(src, None).expect("loon evaluates");
    serde_json::to_string(&doc).expect("serialize")
}

fn report(src: &str) -> EvalReport {
    eval_report(&json(src)).expect("eval_report")
}

fn assert_empty<'a>(p: &'a PartReport, prefix: &str) -> &'a str {
    assert!(!p.ok && p.empty, "{p:#?}");
    assert_eq!((p.volume, p.triangles), (Some(0.0), 0), "{p:#?}");
    let why = p.reason.as_deref().expect("a reason");
    assert!(why.starts_with(prefix), "{why}");
    why
}

#[test]
fn an_empty_root_is_not_ok_and_its_neighbours_keep_their_stats() {
    let r = report(&format!(
        "[root-named {GONE} \"steel\" \"gone\"]
         [root-named [translate 100 0 0 [cube 10 10 10]] \"steel\" \"keep\"]"
    ));
    assert_eq!((r.parts_ok, r.parts_failed), (1, 1), "{r:#?}");
    let why = assert_empty(&r.parts[0], EMPTY_RESULT);
    assert!(why.contains("'gone' (Difference)"), "{why}");
    assert!(
        why.contains("(Translate)") && why.contains("(Cube)"),
        "{why}"
    );
    let keep = &r.parts[1];
    assert!(keep.ok && !keep.empty && keep.reason.is_none(), "{keep:#?}");
    assert!((keep.volume.unwrap() - 1000.0).abs() < 1e-6, "{keep:#?}");
}

#[test]
fn a_transform_on_top_does_not_hide_the_operation() {
    let r = report(&format!("[translate 1 0 0 {GONE}]"));
    let why = assert_empty(&r.parts[0], EMPTY_RESULT);
    assert!(why.contains("(Difference) left no geometry"), "{why}");
}

#[test]
fn disjoint_intersection_and_batched_chain_are_empty() {
    let r = report("[intersection [cube 5 5 5] [translate 50 0 0 [cube 5 5 5]]]");
    assert_empty(&r.parts[0], EMPTY_RESULT);
    // A chain is cut in one go; its inner node is never evaluated by itself.
    let r = report("[difference [cube 9 9 9] [cube 8 8 8] [translate 1 1 1 [cube 2 2 2]]]");
    let why = assert_empty(&r.parts[0], EMPTY_RESULT);
    assert_eq!(why.matches("(Cube)").count(), 2, "{why}");
}

#[test]
fn empty_inputs_have_their_own_reason() {
    let r = report(&format!("[intersection [cube 5 5 5] {GONE}]"));
    let why = assert_empty(&r.parts[0], EMPTY_INPUTS);
    assert!(
        why.contains("(Intersection) has inputs with no geometry"),
        "{why}"
    );
    let source = why.split("First lost at: ").nth(1).expect("a source");
    assert!(source.contains("(Difference) left no geometry"), "{why}");
}

#[test]
fn an_instance_of_an_empty_part_is_empty_cold_and_cached() {
    let raw = json(&format!(
        "[assembly #[[part \"a\" {GONE} \"steel\"] [part \"b\" [cube 5 5 5] \"steel\"]]
           #[[instance \"ia\" \"a\" 0 0 0] [instance \"ib\" \"b\" 9 0 0]] #[] \"ib\"]"
    ));
    let cache = Rc::new(MemoryMeshCache::new());
    for run in ["cold", "warm"] {
        let r = with_root_cache(cache.clone() as Rc<dyn RootMeshCache>, 32, || {
            eval_report(&raw).expect("eval_report")
        });
        assert_eq!((r.parts_ok, r.parts_failed), (1, 1), "{run}: {r:#?}");
        assert_empty(&r.parts[0], EMPTY_RESULT);
        assert!((r.parts[1].volume.unwrap() - 125.0).abs() < 1e-6, "{run}");
    }
}

#[test]
fn a_failed_evaluation_is_not_called_empty() {
    let r = report("[fillet 9 [cube 10 10 10]]");
    let p = &r.parts[0];
    assert!(!p.ok && !p.empty && p.volume.is_none(), "{p:#?}");
    let v = serde_json::to_value(p).unwrap();
    assert!(v.get("empty").is_none(), "{v}");
}

#[test]
fn step_export_refuses_an_empty_root_by_name() {
    let doc = vcad_loon::eval_vcad(
        &format!("[root-named {GONE} \"steel\" \"gone\"] [root [cube 1 1 1] \"steel\"]"),
        None,
    )
    .unwrap();
    let roots = vcad_eval::evaluate_root_solids(&doc).unwrap();
    let err = vcad_eval::empty_root::refuse_empty_roots(&roots).unwrap_err();
    assert!(err.contains("1 of 2") && err.contains("'gone'"), "{err}");
    assert!(vcad_eval::empty_root::refuse_empty_roots(&roots[1..]).is_ok());
}
