//! "No footprints" keepouts bar parts only from the side they are on.
//!
//! `data/keepout_sides.kicad_pcb` is a made-up board; the parts expected here
//! are the ones KiCad 10.0.9's own DRC reports on it.

use std::collections::BTreeSet;
use vcad_ecad_pcb::drc::{check_drc, DrcRuleType};
use vcad_ecad_symbols::kicad_pcb::parse_kicad_pcb;
use vcad_ecad_symbols::kicad_write::write_kicad_pcb;
use vcad_ir::ecad::Pcb;

fn barred(pcb: &Pcb) -> BTreeSet<String> {
    check_drc(pcb)
        .into_iter()
        .filter(|v| v.rule == DrcRuleType::Keepout)
        .filter_map(|v| Some(v.message.split('\'').nth(1)?.to_string()))
        .collect()
}

#[test]
fn the_same_parts_are_barred_as_in_kicad() {
    let pcb = parse_kicad_pcb(include_str!("data/keepout_sides.kicad_pcb")).unwrap();
    assert_eq!(pcb.keepouts.len(), 5);
    // F = front part, B = back part, in a keepout on: 1 the front, 2 the back,
    // 3 both, 4 an inner layer. GUEST stands in OWN's keepout; OWN may.
    let want: BTreeSet<String> = ["F1", "B2", "F3", "B3", "GUEST"].map(String::from).into();
    assert_eq!(barred(&pcb), want);

    // and again after a round trip through vcad's own .kicad_pcb
    let again = parse_kicad_pcb(&write_kicad_pcb(&pcb)).unwrap();
    assert_eq!(barred(&again), want);
}
