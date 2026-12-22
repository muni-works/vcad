//! KiCad rule areas (`(zone … (keepout …))`) to and from [`Keepout`].
//!
//! KiCad draws a rule area as an outline, optionally with arcs, followed by
//! one `polygon` per hole. An IR keepout has a single outline, so arcs become
//! short straight pieces and each hole is joined to the outline by a cut of no
//! width: the result covers exactly the area KiCad's does.

use vcad_ir::ecad::{Footprint, Keepout, Pcb, PcbLayer};
use vcad_ir::Vec2;

use crate::sexpr::SExpr;

/// How far a straight piece may stray from the arc it stands for (mm), the
/// same as KiCad's own.
const ARC_ERROR: f64 = 0.005;

/// Read one rule area. `layers` are its layers, already resolved against the
/// board; `part` is the reference of the footprint it sits in, if any.
/// What the IR cannot hold is pushed to `warnings`, never dropped in silence.
pub(crate) fn read_keepout(
    node: &SExpr<'_>,
    layers: Vec<PcbLayer>,
    part: Option<&str>,
    warnings: &mut Vec<String>,
) -> Option<Keepout> {
    let rules = node.find("keepout")?;
    let label = label(node, part);

    let mut k = Keepout {
        outline: Vec::new(),
        layers,
        no_tracks: false,
        no_vias: false,
        no_pour: false,
        no_components: false,
        part: part.filter(|p| !p.is_empty()).map(str::to_string),
    };
    for rule in rules.children()?.iter().skip(1) {
        let forbids = str_at(rule, 1) == Some("not_allowed");
        match rule.tag_name() {
            Some("tracks") => k.no_tracks = forbids,
            Some("vias") => k.no_vias = forbids,
            Some("copperpour") => k.no_pour = forbids,
            Some("footprints") => k.no_components = forbids,
            Some("pads") if forbids => warnings.push(format!(
                "{label} also forbids pads; vcad has no such rule, so that part is not imported"
            )),
            Some("pads") => {}
            other => warnings.push(format!(
                "{label} has a rule vcad does not know ({}); not imported",
                other.unwrap_or("?")
            )),
        }
    }
    if !(k.no_tracks || k.no_vias || k.no_pour || k.no_components) {
        warnings.push(format!(
            "{label} forbids nothing vcad can check; not imported"
        ));
        return None;
    }
    if k.layers.is_empty() {
        warnings.push(format!("{label} is on no layer vcad has; not imported"));
        return None;
    }

    let mut rings = node
        .find_all("polygon")
        .into_iter()
        .filter_map(|p| p.find("pts"))
        .map(read_points);
    k.outline = rings.next().unwrap_or_default();
    if k.outline.len() < 3 {
        warnings.push(format!("{label} has no usable outline; not imported"));
        return None;
    }
    for hole in rings {
        match cut_hole(&k.outline, &hole) {
            Some(joined) => k.outline = joined,
            None => warnings.push(format!(
                "a hole in {label} could not be read; the keepout covers it too"
            )),
        }
    }
    Some(k)
}

/// How a warning names a rule area.
fn label(node: &SExpr<'_>, part: Option<&str>) -> String {
    let name = node
        .find("name")
        .and_then(|n| str_at(n, 1))
        .filter(|n| !n.is_empty());
    let mut s = match name {
        Some(n) => format!("keepout '{n}'"),
        None => "a keepout".to_string(),
    };
    if let Some(p) = part {
        s.push_str(&format!(" of {p}"));
    }
    s
}

fn str_at<'a>(node: &'a SExpr<'_>, i: usize) -> Option<&'a str> {
    node.children()?.get(i)?.as_str()
}

/// A `(pts …)` ring: `xy` points and `arc`s, arcs flattened. Repeated points
/// (an arc starts where the point before it ends) are written once.
fn read_points(pts: &SExpr<'_>) -> Vec<Vec2> {
    let at = |node: &SExpr<'_>| {
        let c = node.children()?;
        Some(Vec2::new(c.get(1)?.as_f64()?, c.get(2)?.as_f64()?))
    };
    let mut out: Vec<Vec2> = Vec::new();
    for item in pts.children().unwrap_or(&[]).iter().skip(1) {
        match item.tag_name() {
            Some("xy") => out.extend(at(item)),
            Some("arc") => {
                let end = |tag| item.find(tag).and_then(at);
                if let (Some(a), Some(m), Some(b)) = (end("start"), end("mid"), end("end")) {
                    out.extend(flatten_arc(a, m, b));
                }
            }
            _ => {}
        }
    }
    out.dedup_by(|a, b| dist(*a, *b) < 1e-6);
    if out.len() > 1 && dist(out[0], out[out.len() - 1]) < 1e-6 {
        out.pop();
    }
    out
}

/// Points along the arc from `a` through `m` to `b`, both ends included.
fn flatten_arc(a: Vec2, m: Vec2, b: Vec2) -> Vec<Vec2> {
    let Some((c, r)) = crate::kicad_pcb::circle_through(a, m, b) else {
        return vec![a, b];
    };
    let angle = |p: Vec2| (p.y - c.y).atan2(p.x - c.x);
    let tau = std::f64::consts::TAU;
    let start = angle(a);
    let to_mid = (angle(m) - start).rem_euclid(tau);
    let to_end = (angle(b) - start).rem_euclid(tau);
    let sweep = if to_mid <= to_end {
        to_end
    } else {
        to_end - tau
    };
    let step = 2.0 * (1.0 - (ARC_ERROR / r).min(1.0)).acos();
    let n = (sweep.abs() / step).ceil().clamp(2.0, 720.0) as usize;
    let mut out = vec![a];
    out.extend((1..n).map(|i| {
        let t = start + sweep * i as f64 / n as f64;
        Vec2::new(c.x + r * t.cos(), c.y + r * t.sin())
    }));
    out.push(b);
    out
}

fn dist(a: Vec2, b: Vec2) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn signed_area(ring: &[Vec2]) -> f64 {
    (0..ring.len())
        .map(|i| {
            let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
            p.x * q.y - q.x * p.y
        })
        .sum::<f64>()
        / 2.0
}

/// Whether `p`-`q` properly crosses an edge of `ring`; sharing an end does not
/// count.
fn crosses(p: Vec2, q: Vec2, ring: &[Vec2]) -> bool {
    let side = |a: Vec2, b: Vec2, c: Vec2| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    (0..ring.len()).any(|i| {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        side(p, q, a) * side(p, q, b) < 0.0 && side(a, b, p) * side(a, b, q) < 0.0
    })
}

/// `outer` with `hole` taken out: the two rings joined by the shortest cut that
/// crosses neither, walked there and back. The hole runs against the outline,
/// so both ways of filling a polygon leave it empty.
fn cut_hole(outer: &[Vec2], hole: &[Vec2]) -> Option<Vec<Vec2>> {
    if hole.len() < 3 {
        return None;
    }
    let mut hole = hole.to_vec();
    if (signed_area(&hole) > 0.0) == (signed_area(outer) > 0.0) {
        hole.reverse();
    }
    let mut cuts: Vec<(usize, usize)> = (0..outer.len())
        .flat_map(|i| (0..hole.len()).map(move |j| (i, j)))
        .collect();
    cuts.sort_by(|a, b| dist(outer[a.0], hole[a.1]).total_cmp(&dist(outer[b.0], hole[b.1])));
    let (i, j) = cuts
        .into_iter()
        .find(|&(i, j)| !crosses(outer[i], hole[j], outer) && !crosses(outer[i], hole[j], &hole))?;
    let mut out = outer[..=i].to_vec();
    out.extend_from_slice(&hole[j..]);
    out.extend_from_slice(&hole[..=j]);
    out.extend_from_slice(&outer[i..]);
    Some(out)
}

/// The keepouts the writer has to write itself, each with the footprint it goes
/// into (`None`: the board). A part placed from the KiCad library is written
/// with its library source, keepouts included; those are left out here so that
/// none is written twice.
pub(crate) fn keepouts_to_write<'a>(
    pcb: &'a Pcb,
    copper: &[PcbLayer],
) -> Vec<(Option<usize>, &'a Keepout)> {
    let of_part = |fp: &Footprint| {
        let src = fp.properties.get("kicad_mod")?;
        let (_, root) = crate::sexpr::parse_sexpr(src).ok()?;
        // the writer uses only a `(footprint …)` source
        (root.tag_name() == Some("footprint"))
            .then(|| crate::kicad_board::footprint_keepouts(src, fp, copper))
    };
    let mut in_parts: Vec<Keepout> = pcb
        .footprints
        .iter()
        .filter_map(of_part)
        .flatten()
        .collect();
    let near = |a: &[Vec2], b: &[Vec2]| {
        a.len() == b.len() && a.iter().zip(b).all(|(p, q)| dist(*p, *q) < 1e-3)
    };
    pcb.keepouts
        .iter()
        .filter(|k| {
            let twin = in_parts.iter().position(|w| {
                near(&w.outline, &k.outline)
                    && w.layers == k.layers
                    && (w.no_tracks, w.no_vias, w.no_pour, w.no_components)
                        == (k.no_tracks, k.no_vias, k.no_pour, k.no_components)
            });
            twin.map(|i| in_parts.swap_remove(i)).is_none()
        })
        .map(|k| (pcb.keepout_owner(k), k))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kicad_pcb::parse_kicad_pcb_with_warnings;
    use crate::kicad_write::write_kicad_pcb;

    /// A 4-layer board holding `body`.
    fn board(body: &str) -> String {
        format!(
            r#"(kicad_pcb (version 20241229) (generator test) (general (thickness 1.6))
  (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal)
    (25 "Edge.Cuts" user))
  (net 0 "") (net 1 "GND")
  (gr_line (start 0 0) (end 100 0) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 100 0) (end 100 100) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 100 100) (end 0 100) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 0 100) (end 0 0) (layer "Edge.Cuts") (width 0.05))
  {body})"#
        )
    }

    fn area(layers: &str, rules: &str, polygons: &str) -> String {
        format!(
            r#"(zone (net 0) (net_name "") (layers {layers}) (name "AREA") (hatch edge 0.5)
  (keepout {rules}) (fill (thermal_gap 0.5)) {polygons})"#
        )
    }

    const SQUARE: &str = "(polygon (pts (xy 10 10) (xy 30 10) (xy 30 30) (xy 10 30)))";
    const TRACKS: &str = "(tracks not_allowed) (vias allowed) (pads allowed) (copperpour allowed) \
                          (footprints allowed)";

    /// The board and what the import says about its keepouts.
    fn import(body: &str) -> (Pcb, Vec<String>) {
        let (pcb, mut warnings) = parse_kicad_pcb_with_warnings(&board(body)).unwrap();
        warnings.retain(|w| w.contains("keepout"));
        (pcb, warnings)
    }

    fn inside(p: (f64, f64), ring: &[Vec2]) -> bool {
        let mut odd = false;
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            if (a.y > p.1) != (b.y > p.1) && p.0 < (b.x - a.x) * (p.1 - a.y) / (b.y - a.y) + a.x {
                odd = !odd;
            }
        }
        odd
    }

    #[test]
    fn each_rule_imports_on_its_own() {
        for (rule, want) in [
            ("tracks", (true, false, false, false)),
            ("vias", (false, true, false, false)),
            ("copperpour", (false, false, true, false)),
            ("footprints", (false, false, false, true)),
        ] {
            let (pcb, warnings) =
                import(&area(r#""F.Cu""#, &format!("({rule} not_allowed)"), SQUARE));
            assert_eq!(warnings.len(), 1, "only the name: {warnings:?}");
            assert_eq!(pcb.keepouts.len(), 1, "{rule}");
            let k = &pcb.keepouts[0];
            assert_eq!(
                (k.no_tracks, k.no_vias, k.no_pour, k.no_components),
                want,
                "{rule}"
            );
            assert_eq!(k.outline.len(), 4);
        }
    }

    #[test]
    fn a_keepout_on_every_layer_is_one_keepout_and_no_pour() {
        let (pcb, _) = import(&area(r#""*.Cu""#, TRACKS, SQUARE));
        assert!(pcb.zones.is_empty());
        assert_eq!(pcb.keepouts.len(), 1);
        assert_eq!(
            pcb.keepouts[0].layers,
            [
                PcbLayer::FCu,
                PcbLayer::In1Cu,
                PcbLayer::In2Cu,
                PcbLayer::BCu
            ]
        );
    }

    #[test]
    fn a_second_polygon_is_a_hole() {
        let hole = "(polygon (pts (xy 15 15) (xy 25 15) (xy 25 25) (xy 15 25)))";
        let (pcb, warnings) = import(&area(r#""F.Cu""#, TRACKS, &format!("{SQUARE} {hole}")));
        assert_eq!(warnings.len(), 1, "only the name: {warnings:?}");
        let ring = &pcb.keepouts[0].outline;
        assert!(!inside((20.1, 19.7), ring), "the hole is open");
        for p in [(12.1, 20.3), (27.9, 20.3), (20.3, 12.1), (20.3, 27.9)] {
            assert!(inside(p, ring), "{p:?} is still kept out");
        }
        assert!((signed_area(ring).abs() - 300.0).abs() < 1e-9);
    }

    #[test]
    fn an_arc_in_the_outline_keeps_its_bulge() {
        let poly = "(polygon (pts (xy 70 20) (arc (start 70 20) (mid 75 15) (end 80 20)) \
                    (xy 80 25) (xy 70 25)))";
        let (pcb, _) = import(&area(r#""F.Cu""#, TRACKS, poly));
        let ring = &pcb.keepouts[0].outline;
        assert!(inside((75.0, 15.1), ring));
        assert!(!inside((71.0, 15.5), ring));
        let want = 50.0 + std::f64::consts::PI * 25.0 / 2.0;
        assert!((signed_area(ring).abs() - want).abs() < 0.1);
    }

    #[test]
    fn a_keepout_inside_a_part_is_already_in_board_coordinates() {
        let fp = format!(
            r#"(footprint "T" (layer "F.Cu") (at 60 60 90) (property "Reference" "U1") {})"#,
            area(r#""F.Cu""#, TRACKS, SQUARE)
        );
        let (pcb, _) = import(&fp);
        assert_eq!(pcb.keepouts.len(), 1);
        assert_eq!(pcb.keepouts[0].outline[0], Vec2::new(10.0, 10.0));
    }

    #[test]
    fn what_cannot_be_kept_is_said() {
        let none = "(tracks allowed) (vias allowed)";
        for (rules, polygons, kept, says) in [
            ("(tracks not_allowed) (pads not_allowed)", SQUARE, 1, "pads"),
            ("(pads not_allowed)", SQUARE, 0, "forbids nothing"),
            (none, SQUARE, 0, "forbids nothing"),
            (
                "(tracks not_allowed) (lasers not_allowed)",
                SQUARE,
                1,
                "lasers",
            ),
            (TRACKS, "", 0, "no usable outline"),
        ] {
            let (pcb, warnings) = import(&area(r#""F.Cu""#, rules, polygons));
            assert_eq!(pcb.keepouts.len(), kept, "{rules}");
            assert!(
                warnings
                    .iter()
                    .any(|w| w.contains(says) && w.contains("AREA")),
                "{says}: {warnings:?}"
            );
        }
        let (pcb, warnings) = import(&area(r#""User.1""#, TRACKS, SQUARE));
        assert!(pcb.keepouts.is_empty());
        assert!(
            warnings.iter().any(|w| w.contains("on no layer")),
            "{warnings:?}"
        );
    }

    #[test]
    fn keepouts_survive_export_and_import() {
        let hole = "(polygon (pts (xy 15 15) (xy 25 15) (xy 25 25) (xy 15 25)))";
        let (pcb, _) = import(&format!(
            "{}\n{}",
            area(r#""F.Cu" "In2.Cu""#, TRACKS, &format!("{SQUARE} {hole}")),
            area(
                r#""B.Cu""#,
                "(tracks allowed) (vias not_allowed) (copperpour not_allowed) \
                 (footprints not_allowed)",
                SQUARE
            )
        ));
        assert_eq!(pcb.keepouts.len(), 2);
        let (again, warnings) = parse_kicad_pcb_with_warnings(&write_kicad_pcb(&pcb)).unwrap();
        assert_eq!(again.keepouts, pcb.keepouts);
        assert!(again.zones.is_empty());
        assert!(
            !warnings.iter().any(|w| w.contains("keepout")),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_library_parts_keepout_is_written_once() {
        let (mut pcb, _) =
            import(r#"(footprint "T" (layer "F.Cu") (at 40 50 90) (property "Reference" "U1"))"#);
        let src = format!(
            r#"(footprint "T" (layer "F.Cu") {})"#,
            area(r#""F.Cu""#, TRACKS, SQUARE)
        );
        let copper: Vec<PcbLayer> = pcb.stackup.layers.iter().map(|l| l.layer).collect();
        pcb.footprints[0]
            .properties
            .insert("kicad_mod".into(), src.clone());
        pcb.keepouts = crate::kicad_board::footprint_keepouts(&src, &pcb.footprints[0], &copper);
        assert_eq!(pcb.keepouts.len(), 1);
        let count = |pcb: &Pcb| write_kicad_pcb(pcb).matches("(keepout").count();
        assert_eq!(count(&pcb), 1);
        // one more of the board's own, on another layer, is written as well
        let mut own = pcb.keepouts[0].clone();
        own.layers = vec![PcbLayer::BCu];
        pcb.keepouts.push(own);
        assert_eq!(count(&pcb), 2);
    }
}
