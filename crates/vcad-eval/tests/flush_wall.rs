//! Joined bodies whose mesh contains a triangle with its corners in one line.

use vcad_eval::{evaluate_document_with_sheet_metal, EvalOptions};
use vcad_loon::eval_vcad;

/// A wall flush with a plate's edge, next to a disc and on a foot. Taking out the
/// straight triangle by merging two of its corners left a closed surface that was
/// 8 % short.
#[test]
fn a_wall_flush_with_the_plate_keeps_its_volume() {
    let source = r#"
[let up [fn [y l p] [extrude 0.0 l 0.0 [sketch 0.0 y 0.0 1.0 0.0 0.0 0.0 0.0 1.0 #[[polygon p]]]]]]
[let plate [up 0.0 7.75 #[-6.002674975 32.880811837 17.755373191 35.943255648 36.997765345 50.21048239 37.0 -103.0 -13.5 -103.0 -13.5 -37.0 -6.0 -33.0]]]
[let disc [up 4.0 9.25 #[-5.997349628 -28.883936668 6.987975861 -28.660394159 18.61891761 -22.881999629 26.641209334 -12.668700219 29.5 0.0 26.641209334 12.668700219 18.61891761 22.881999629 6.987975861 28.660394159 -5.997349628 28.883936668]]]
[let wall [translate 33.5 3.0 -103.0 [cube 3.5 55.5 149.0]]]
[let foot [extrude 0.0 0.0 8.0 [sketch 0.0 0.0 -104.0 1.0 0.0 0.0 0.0 1.0 0.0 #[[polygon #[-13.5 0.0 37.0 0.0 37.0 59.0 -13.5 59.0]]]]]]
[root [union [union [union plate disc] wall] foot] "x"]"#;
    let doc = eval_vcad(source, None).expect("loon eval");
    let result =
        evaluate_document_with_sheet_metal(&doc, &EvalOptions::default()).expect("kernel eval");
    let solid = result.parts[0].solid.as_ref().expect("a solid");
    assert_eq!(solid.to_mesh(32).boundary_edges().len(), 0);
    // Areas of the outlines added up level by level.
    let exact = 106_531.5;
    let off = (solid.volume() - exact).abs();
    assert!(off < 1.0, "volume {off:.1} mm³ off");
}
