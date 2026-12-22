//! A footprint can carry a "no footprints" keepout. It bars every part but its
//! own, also after vcad has written the board.
//!
//! `data/own_keepout.kicad_pcb` is a made-up board; the parts expected here are
//! the ones KiCad 10.0.9's own DRC reports, on it and on the board vcad writes.

use std::collections::BTreeSet;
use vcad_ecad_pcb::drc::{check_drc, DrcRuleType};
use vcad_ecad_symbols::kicad_pcb::parse_kicad_pcb;
use vcad_ecad_symbols::kicad_write::write_kicad_pcb;
use vcad_ir::ecad::Pcb;

fn board() -> Pcb {
    parse_kicad_pcb(include_str!("data/own_keepout.kicad_pcb")).unwrap()
}

fn barred(pcb: &Pcb) -> BTreeSet<String> {
    check_drc(pcb)
        .into_iter()
        .filter(|v| v.rule == DrcRuleType::Keepout)
        .filter_map(|v| Some(v.message.split('\'').nth(1)?.to_string()))
        .collect()
}

/// U1 is turned by 30 degrees on the front, U2 by 120 on the back. Each has a
/// keepout larger than its courtyard, with a guest of the same side in it.
#[test]
fn a_parts_own_keepout_bars_only_other_parts() {
    let want: BTreeSet<String> = ["GUEST1", "GUEST2"].map(String::from).into();
    assert_eq!(barred(&board()), want);
}

/// KiCad only exempts the part whose footprint contains the keepout, so the
/// file must have it there; the import names the part it found it in.
#[test]
fn a_parts_own_keepout_is_written_back_inside_the_part() {
    let pcb = board();
    let again = parse_kicad_pcb(&write_kicad_pcb(&pcb)).unwrap();
    let parts: Vec<_> = again.keepouts.iter().map(|k| k.part.as_deref()).collect();
    assert_eq!(parts, [Some("U1"), Some("U2")]);
    assert_eq!(again.keepouts, pcb.keepouts);
    assert_eq!(barred(&again), barred(&pcb));
}

/// A keepout whose part is gone, or whose part can't be told from another with
/// the same reference, is the board's: it bars every part and is not lost.
#[test]
fn a_keepout_without_a_clear_owner_belongs_to_the_board() {
    let mut pcb = board();
    pcb.footprints.retain(|f| f.reference != "U1");
    for f in &mut pcb.footprints {
        if f.reference == "FAR2" {
            f.reference = "U2".into();
        }
    }
    assert!(pcb.keepouts.iter().all(|k| pcb.keepout_owner(k).is_none()));
    let want: BTreeSet<String> = ["GUEST1", "GUEST2", "U2"].map(String::from).into();
    assert_eq!(barred(&pcb), want);

    let again = parse_kicad_pcb(&write_kicad_pcb(&pcb)).unwrap();
    assert!(again.keepouts.iter().all(|k| k.part.is_none()));
    assert_eq!(again.keepouts.len(), 2);
}
