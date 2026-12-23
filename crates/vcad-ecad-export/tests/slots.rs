//! Slots of an imported KiCad board, beside the holes KiCad drills for it.

use std::collections::BTreeMap;
use vcad_ecad_export::excellon::generate_drill_files;
use vcad_ecad_symbols::kicad_pcb::parse_kicad_pcb_with_warnings;
use vcad_ecad_symbols::write_kicad_pcb;
use vcad_ir::board_frame::flip_board_y;
use vcad_ir::ecad::{PadType, Pcb};

const BOARD: &str = include_str!("fixtures/slots/slots.kicad_pcb");
const DRILL: &str = include_str!("fixtures/slots/slots.drl");

/// Tool diameter and both ends; the ends of a round hole are the same.
type Hit = (f64, [f64; 2], [f64; 2]);

fn hits(text: &str) -> Vec<Hit> {
    let xy = |s: &str| {
        let (x, y) = s.strip_prefix('X').unwrap().split_once('Y').unwrap();
        [x.parse().unwrap(), y.parse().unwrap()]
    };
    let mut tools: BTreeMap<u32, f64> = BTreeMap::new();
    let (mut tool, mut hits) = (0.0, Vec::new());
    for line in text.lines() {
        if let Some(t) = line.strip_prefix('T').filter(|t| *t != "0") {
            match t.split_once('C') {
                Some((n, d)) => {
                    tools.insert(n.parse().unwrap(), d.parse().unwrap());
                }
                None => tool = tools[&t.parse().unwrap()],
            }
        } else if line.starts_with('X') {
            let (a, b) = line.split_once("G85").unwrap_or((line, line));
            hits.push((tool, xy(a), xy(b)));
        }
    }
    hits
}

/// The board has y down, a drill file y up.
fn drilled(pcb: &Pcb) -> Vec<Hit> {
    let mut pcb = pcb.clone();
    flip_board_y(&mut pcb, 0.0);
    let files = generate_drill_files(&pcb).unwrap();
    assert_eq!(files.len(), 1);
    hits(&files[0].1)
}

fn same_as_kicads(ours: &[Hit]) {
    let near = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.0011;
    let same = |p: &Hit, q: &Hit| {
        (p.0 - q.0).abs() < 1e-9
            && (near(p.1, q.1) && near(p.2, q.2) || near(p.1, q.2) && near(p.2, q.1))
    };
    let kicad = hits(DRILL);
    assert_eq!((ours.len(), kicad.len()), (20, 20));
    for hit in ours {
        assert_eq!(kicad.iter().filter(|o| same(hit, o)).count(), 1, "{hit:?}");
    }
}

#[test]
fn an_imported_board_keeps_its_slots() {
    let (pcb, warnings) = parse_kicad_pcb_with_warnings(BOARD).unwrap();
    assert!(!warnings.iter().any(|w| w.contains("hole")), "{warnings:?}");
    let unplated = (pcb.footprints.iter())
        .flat_map(|f| &f.pads)
        .filter(|p| p.pad_type == PadType::NPTH && p.drill.is_some());
    assert_eq!(unplated.count(), 4);
    same_as_kicads(&drilled(&pcb));
}

#[test]
fn there_and_back_changes_no_slot() {
    let (pcb, _) = parse_kicad_pcb_with_warnings(BOARD).unwrap();
    let written = write_kicad_pcb(&pcb);
    assert_eq!(written.matches("(drill oval ").count(), 16);
    let (again, _) = parse_kicad_pcb_with_warnings(&written).unwrap();
    same_as_kicads(&drilled(&again));
}
