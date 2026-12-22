//! Curved tracks are not written to the fabrication files yet. Until they are,
//! no fabrication file may be made from a board that has them.

use serde_json::json;
use vcad_ecad_export::{bom, excellon, gerber, pick_place};
use vcad_ir::ecad::{Pcb, PcbLayer};

fn board(arcs: serde_json::Value) -> Pcb {
    serde_json::from_value(json!({
        "outline": {"vertices": [{"x": 0, "y": 0}, {"x": 40, "y": 0}, {"x": 40, "y": 30}, {"x": 0, "y": 30}],
                    "thickness": 1.6},
        "stackup": {"layers": [{"layer": "FCu"}, {"layer": "BCu"}]},
        "nets": [{"id": "1", "name": "SIG"}],
        "rules": {
            "defaultRules": {"name": "Default", "traceWidth": 0.3, "clearance": 0.2,
                             "viaDiameter": 1.0, "viaDrill": 0.4},
            "edgeClearance": 0.5, "holeToHole": 0.5, "minAnnularRing": 0.15, "minDrill": 0.2
        },
        "vias": [{"position": {"x": 10, "y": 10}, "diameter": 1.0, "drill": 0.4,
                  "startLayer": "FCu", "endLayer": "BCu", "net": "1"}],
        "traceArcs": arcs
    }))
    .unwrap()
}

/// What each writer says, by name.
fn refusals(pcb: &Pcb) -> Vec<(&'static str, Option<String>)> {
    vec![
        (
            "gerbers",
            gerber::generate_gerbers(pcb).err().map(|e| e.to_string()),
        ),
        (
            "one layer",
            gerber::write_gerber_layer(&mut Vec::new(), pcb, PcbLayer::FCu)
                .err()
                .map(|e| e.to_string()),
        ),
        (
            "drill files",
            excellon::generate_drill_files(pcb)
                .err()
                .map(|e| e.to_string()),
        ),
        (
            "one drill file",
            excellon::write_excellon(&mut Vec::new(), pcb)
                .err()
                .map(|e| e.to_string()),
        ),
        (
            "pick and place",
            pick_place::write_pick_place(&mut Vec::new(), pcb)
                .err()
                .map(|e| e.to_string()),
        ),
        (
            "bom",
            bom::write_bom(&mut Vec::new(), pcb)
                .err()
                .map(|e| e.to_string()),
        ),
    ]
}

#[test]
fn a_board_with_curved_tracks_is_not_for_fab() {
    let arc = json!({"center": {"x": 20, "y": 15}, "radius": 5, "startAngle": 0,
                     "endAngle": 90, "width": 0.3, "layer": "FCu", "net": "1"});
    for (what, said) in refusals(&board(json!([arc]))) {
        let said = said.unwrap_or_else(|| panic!("{what} written without the curve"));
        assert!(
            said.contains("curved tracks") && said.contains("SIG"),
            "{what}: {said}"
        );
    }
    for (what, said) in refusals(&board(json!([]))) {
        assert_eq!(said, None, "{what}");
    }
}
