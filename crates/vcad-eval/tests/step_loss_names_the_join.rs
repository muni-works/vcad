//! A part that lost its exact form has to say at which join, so that whoever
//! drew it finds the spot: the join's own node, not the last one of the chain it
//! is in, and the two shapes with their size and place.

use vcad_eval::checked::evaluate_root_solids_with_sheet_metal;

const PLATE: &str = "[cube 40 40 5]";
const BALL: &str = "[translate 20 20 10 [sphere 8]]";
const BAR: &str = "[translate 18 18 12 [cube 4 4 20]]";

/// The first loss of the part, as text.
fn first_loss(shape: &str) -> String {
    let doc = vcad_loon::eval_vcad(&format!("[root {shape} \"steel\"]"), None).unwrap();
    let roots = evaluate_root_solids_with_sheet_metal(&doc).unwrap();
    let solid = roots[0].solid.as_ref().unwrap();
    let event = solid.degradations().first().expect("a loss is recorded");
    let node = event.node.as_ref().unwrap().parse().unwrap();
    assert!(matches!(doc.nodes[&node].op, vcad_ir::CsgOp::Union { .. }));
    assert_ne!(node, roots[0].node_id, "{event}");
    event.to_string()
}

#[test]
fn an_inner_join_is_named_with_its_shapes() {
    let ball = "a ball of radius 8 around (20, 20, 10)";
    let bar = "a body with 6 flat faces, 4 x 4 x 20 mm from (18, 18, 12)";
    // The knob's own join, reached through the plate's.
    for shape in [
        format!("[union {PLATE} [union {BALL} {BAR}]]"),
        format!("[pipe {BALL} [union {BAR}] [union {PLATE}]]"),
    ] {
        let text = first_loss(&shape);
        assert!(text.contains(ball) && text.contains(bar), "{text}");
    }
}
