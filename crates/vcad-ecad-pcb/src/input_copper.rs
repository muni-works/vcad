//! Copper the board source itself carries ("input copper").
//!
//! `vcad route` marks every trace and via present on the board as loaded with
//! [`CopperSource::Input`]. No clean-up step deletes, moves, shortens or
//! resizes it: where a step would have, it keeps the copper and records an
//! [`InputNote`] instead, so the user sees what the router objected to and
//! where.
//!
//! [`compare_hand_copper`] is the shared check that this holds: every
//! hand-laid trace and via of the source must reach the routed board at the
//! same net, position, size and layer. It also lists copper the router added
//! on nets the source already connects completely, which a hand-routed net
//! should not need.

use crate::drc::net_islands;
use std::fmt;
use vcad_ir::ecad::{CopperSource, Pcb, PcbLayer, Trace, Via};
use vcad_ir::Vec2;

/// Whether copper came from the board source.
pub fn is_input(source: Option<CopperSource>) -> bool {
    matches!(source, Some(CopperSource::Input))
}

/// Mark every trace and via of `pcb` as input copper.
pub fn mark_input(pcb: &mut Pcb) {
    for t in &mut pcb.traces {
        t.source = Some(CopperSource::Input);
    }
    for v in &mut pcb.vias {
        v.source = Some(CopperSource::Input);
    }
}

/// One piece of input copper a step would have changed, and kept.
#[derive(Debug, Clone, PartialEq)]
pub struct InputNote {
    /// The step that objected (`prune`, `trim`, `dedupe`, `land`, `anchor`,
    /// `microvia resize`).
    pub step: &'static str,
    /// `trace` or `via`.
    pub kind: &'static str,
    /// The copper's net.
    pub net: String,
    /// Its layer (a via: its span, `F.Cu-B.Cu`).
    pub layer: String,
    /// Where: a trace's start, a via's centre (mm).
    pub at: Vec2,
    /// What the step would have done, and why.
    pub reason: String,
}

impl InputNote {
    /// A note about an input trace.
    pub fn trace(step: &'static str, t: &Trace, reason: impl Into<String>) -> Self {
        InputNote {
            step,
            kind: "trace",
            net: t.net.clone(),
            layer: format!("{:?}", t.layer),
            at: t.start,
            reason: reason.into(),
        }
    }

    /// A note about an input via.
    pub fn via(step: &'static str, v: &Via, reason: impl Into<String>) -> Self {
        InputNote {
            step,
            kind: "via",
            net: v.net.clone(),
            layer: format!("{:?}-{:?}", v.start_layer, v.end_layer),
            at: v.position,
            reason: reason.into(),
        }
    }
}

impl fmt::Display for InputNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "input copper kept: {} {} on {} at ({:.3}, {:.3}): {}: {}",
            self.kind, self.net, self.layer, self.at.x, self.at.y, self.step, self.reason
        )
    }
}

/// One closing line for a list of notes, counting distinct pieces of copper
/// (kind, net, layer, position), not lines: a piece several steps objected to
/// counts once in the total and once under each of those steps. `None` when
/// there are no notes.
pub fn summary(notes: &[InputNote]) -> Option<String> {
    use std::collections::{BTreeMap, BTreeSet};
    if notes.is_empty() {
        return None;
    }
    // positions are printed to the micrometre, so that is the identity too
    let key = |n: &InputNote| {
        (
            n.kind,
            n.net.clone(),
            n.layer.clone(),
            (n.at.x * 1000.0).round() as i64,
            (n.at.y * 1000.0).round() as i64,
        )
    };
    let all: BTreeSet<_> = notes.iter().map(key).collect();
    let mut by_step: Vec<(&str, BTreeSet<_>)> = Vec::new();
    for n in notes {
        match by_step.iter_mut().find(|(s, _)| *s == n.step) {
            Some((_, set)) => {
                set.insert(key(n));
            }
            None => by_step.push((n.step, BTreeSet::from([key(n)]))),
        }
    }
    let kinds: BTreeMap<&str, usize> = all.iter().fold(BTreeMap::new(), |mut m, k| {
        *m.entry(k.0).or_default() += 1;
        m
    });
    let steps: Vec<String> = by_step
        .iter()
        .map(|(s, set)| format!("{} at {s}", set.len()))
        .collect();
    let kinds: Vec<String> = kinds.iter().map(|(k, n)| format!("{n} {k}s")).collect();
    Some(format!(
        "input copper kept: {} pieces ({}): {}",
        all.len(),
        kinds.join(", "),
        steps.join(", ")
    ))
}

/// What happened to the source's hand-laid copper on a routed board.
#[derive(Debug, Default, Clone)]
pub struct HandCopperReport {
    /// Source traces with no identical trace (net, both ends, width, layer)
    /// on the routed board: deleted, moved, shortened or resized.
    pub changed_traces: Vec<Trace>,
    /// Source vias with no identical via (net, position, diameter, drill,
    /// span) on the routed board.
    pub changed_vias: Vec<Via>,
    /// Routed traces that are not source copper, on nets the source already
    /// connects completely (one island).
    pub added_traces: Vec<Trace>,
    /// Routed vias that are not source copper, on nets the source already
    /// connects completely.
    pub added_vias: Vec<Via>,
}

impl HandCopperReport {
    /// No source copper was changed.
    pub fn source_intact(&self) -> bool {
        self.changed_traces.is_empty() && self.changed_vias.is_empty()
    }
}

const EPS: f64 = 1e-4;

fn near(a: Vec2, b: Vec2) -> bool {
    (a.x - b.x).abs() <= EPS && (a.y - b.y).abs() <= EPS
}

fn same_trace(a: &Trace, b: &Trace) -> bool {
    a.net == b.net
        && a.layer == b.layer
        && (a.width - b.width).abs() <= EPS
        && ((near(a.start, b.start) && near(a.end, b.end))
            || (near(a.start, b.end) && near(a.end, b.start)))
}

fn span(v: &Via) -> (PcbLayer, PcbLayer) {
    // a KiCad round trip may write the span either way round
    let (a, b) = (v.start_layer, v.end_layer);
    if format!("{a:?}") <= format!("{b:?}") {
        (a, b)
    } else {
        (b, a)
    }
}

fn same_via(a: &Via, b: &Via) -> bool {
    a.net == b.net
        && near(a.position, b.position)
        && (a.diameter - b.diameter).abs() <= EPS
        && (a.drill - b.drill).abs() <= EPS
        && span(a) == span(b)
}

/// Compare the hand-laid copper of `source` (the board as the source
/// describes it, before routing) with `routed` (the written board, read back).
///
/// Every source trace and via must appear unchanged; anything missing is
/// listed in `changed_*`. Copper on `routed` that the source does not have,
/// on a net the source already connects completely, is listed in `added_*`.
/// Duplicates count: two identical source vias need two on the routed board.
pub fn compare_hand_copper(source: &Pcb, routed: &Pcb) -> HandCopperReport {
    let mut report = HandCopperReport::default();
    let mut used_t = vec![false; routed.traces.len()];
    for t in &source.traces {
        match (0..routed.traces.len()).find(|&i| !used_t[i] && same_trace(t, &routed.traces[i])) {
            Some(i) => used_t[i] = true,
            None => report.changed_traces.push(t.clone()),
        }
    }
    let mut used_v = vec![false; routed.vias.len()];
    for v in &source.vias {
        match (0..routed.vias.len()).find(|&i| !used_v[i] && same_via(v, &routed.vias[i])) {
            Some(i) => used_v[i] = true,
            None => report.changed_vias.push(v.clone()),
        }
    }
    let nets: Vec<String> = source.nets.iter().map(|n| n.name.clone()).collect();
    let islands = net_islands(source, &nets);
    let complete = |net: &str| {
        islands.get(net).copied() == Some(1)
            && (source.traces.iter().any(|t| t.net == net)
                || source.vias.iter().any(|v| v.net == net))
    };
    report.added_traces = routed
        .traces
        .iter()
        .zip(&used_t)
        .filter(|(t, used)| !**used && complete(&t.net))
        .map(|(t, _)| t.clone())
        .collect();
    report.added_vias = routed
        .vias
        .iter()
        .zip(&used_v)
        .filter(|(v, used)| !**used && complete(&v.net))
        .map(|(v, _)| v.clone())
        .collect();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ecad_symbols::kicad_pcb::parse_kicad_pcb;

    /// Two pads of `A` joined by a hand trace, a lone `B` via, one `C` pad.
    const BOARD: &str = r#"(kicad_pcb (version 20240108) (generator test)
  (general (thickness 1.6))
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "") (net 1 "A") (net 2 "B") (net 3 "C")
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 30 0) (end 30 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 30 20) (end 0 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 0 20) (end 0 0) (layer "Edge.Cuts") (width 0.05))
  (footprint "Pad" (layer "F.Cu") (at 5 5) (property "Reference" "J1")
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "A")))
  (footprint "Pad" (layer "F.Cu") (at 15 5) (property "Reference" "J2")
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "A")))
  (footprint "Pad" (layer "F.Cu") (at 5 15) (property "Reference" "J3")
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 3 "C")))
  (footprint "Pad" (layer "F.Cu") (at 15 15) (property "Reference" "J4")
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 3 "C")))
  (segment (start 5 5) (end 15 5) (width 0.25) (layer "F.Cu") (net 1))
  (via (at 20 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
)"#;

    fn board() -> Pcb {
        parse_kicad_pcb(BOARD).unwrap()
    }

    #[test]
    fn an_unchanged_board_compares_clean() {
        let b = board();
        let r = compare_hand_copper(&b, &b);
        assert!(r.source_intact());
        assert!(r.added_traces.is_empty() && r.added_vias.is_empty());
    }

    #[test]
    fn a_moved_thinned_or_missing_piece_is_reported() {
        let src = board();
        for change in 0..4 {
            let mut out = src.clone();
            match change {
                0 => out.traces[0].end.x -= 0.5, // shortened
                1 => out.traces[0].width = 0.2,  // thinned
                2 => out.vias[0].drill = 0.25,   // drill changed
                _ => out.vias.clear(),           // deleted
            }
            let r = compare_hand_copper(&src, &out);
            assert!(!r.source_intact(), "change {change} went unnoticed");
        }
    }

    #[test]
    fn a_duplicate_needs_both_copies() {
        let mut src = board();
        src.traces.push(src.traces[0].clone());
        let mut out = src.clone();
        out.traces.pop();
        assert_eq!(compare_hand_copper(&src, &out).changed_traces.len(), 1);
        assert!(compare_hand_copper(&src, &src).source_intact());
    }

    #[test]
    fn added_copper_is_listed_only_on_nets_the_source_completes() {
        let src = board();
        let mut out = src.clone();
        // a stub on A, which the source already connects
        let mut stub = src.traces[0].clone();
        stub.start = Vec2::new(15.0, 5.0);
        stub.end = Vec2::new(15.3, 5.0);
        out.traces.push(stub);
        // a route on C, which the source leaves open: the router's job
        let mut route = src.traces[0].clone();
        route.net = "C".into();
        route.start = Vec2::new(5.0, 15.0);
        route.end = Vec2::new(15.0, 15.0);
        out.traces.push(route);
        let r = compare_hand_copper(&src, &out);
        assert!(r.source_intact());
        assert_eq!(r.added_traces.len(), 1);
        assert_eq!(r.added_traces[0].net, "A");
    }

    fn keepout_over(x: f64, y: f64) -> vcad_ir::ecad::Keepout {
        vcad_ir::ecad::Keepout {
            outline: vec![
                Vec2::new(x - 1.0, y - 1.0),
                Vec2::new(x + 1.0, y - 1.0),
                Vec2::new(x + 1.0, y + 1.0),
                Vec2::new(x - 1.0, y + 1.0),
            ],
            layers: vec![PcbLayer::FCu, PcbLayer::BCu],
            no_tracks: false,
            no_vias: true,
            no_pour: false,
            no_components: false,
            part: None,
        }
    }

    /// A source via inside a keepout that forbids vias is kept and noted by
    /// position, and the DRC still reports it.
    #[test]
    fn a_source_via_in_a_keepout_is_kept_noted_and_still_a_violation() {
        let mut pcb = board();
        pcb.keepouts.push(keepout_over(20.0, 10.0));
        mark_input(&mut pcb);
        let notes = crate::drc::input_copper_in_keepouts(&pcb);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!((notes[0].step, notes[0].kind), ("keepout", "via"));
        assert!(
            notes[0].to_string().contains("(20.000, 10.000)"),
            "{}",
            notes[0]
        );
        let drc = crate::drc::check_drc(&pcb);
        assert!(
            drc.iter()
                .any(|v| v.rule == crate::drc::DrcRuleType::Keepout),
            "the DRC must still report it"
        );
        // router copper is the DRC's business alone
        let mut ours = board();
        ours.keepouts.push(keepout_over(20.0, 10.0));
        assert!(crate::drc::input_copper_in_keepouts(&ours).is_empty());
    }

    /// A via inside two overlapping keepouts is one line, which counts the
    /// other keepout; the summary counts pieces, not lines.
    #[test]
    fn one_line_per_piece_and_a_summary_of_distinct_pieces() {
        let mut pcb = board();
        pcb.keepouts.push(keepout_over(20.0, 10.0));
        pcb.keepouts.push(keepout_over(20.5, 10.0));
        mark_input(&mut pcb);
        let mut notes = crate::drc::input_copper_in_keepouts(&pcb);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].to_string().ends_with("(and 1 more)"),
            "{}",
            notes[0]
        );
        // the same via again from a later step, plus a second piece
        notes.push(InputNote::via("trim", &pcb.vias[0], "would remove it"));
        notes.push(InputNote::trace("trim", &pcb.traces[0], "would remove it"));
        assert_eq!(
            summary(&notes).unwrap(),
            "input copper kept: 2 pieces (1 traces, 1 vias): 1 at keepout, 2 at trim"
        );
        assert_eq!(summary(&[]), None);
    }

    /// The prune keeps input copper it would have removed, and says so;
    /// the same copper from the router still goes.
    #[test]
    fn prune_keeps_input_copper_and_notes_it() {
        let mut pcb = board();
        mark_input(&mut pcb);
        let mut router_via = pcb.vias[0].clone();
        router_via.position = Vec2::new(25.0, 10.0);
        router_via.source = Some(CopperSource::Autoroute);
        pcb.vias.push(router_via);
        let (dt, dv, notes) = crate::drc::prune_dangling_copper_noting_input(&mut pcb);
        assert_eq!((dt, dv), (0, 1), "only the router's dead via goes");
        assert_eq!(pcb.vias.len(), 1);
        assert_eq!(notes.len(), 1);
        assert_eq!(
            (notes[0].step, notes[0].kind, notes[0].net.as_str()),
            ("prune", "via", "B")
        );
        assert!(
            notes[0].to_string().contains("(20.000, 10.000)"),
            "{}",
            notes[0]
        );
    }
}
