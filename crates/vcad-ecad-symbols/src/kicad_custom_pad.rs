//! Polygon pads ([`PadShape::Custom`](vcad_ir::ecad::PadShape)) as KiCad
//! custom pads.
//!
//! A KiCad custom pad is an anchor, a small circle or rectangle at the pad's
//! position, joined with drawn shapes. The anchor is copper too, so it must lie
//! inside the polygon or it changes the pad.

use vcad_ir::Vec2;

use crate::sexpr::SExpr;

/// The anchor's share of the room around it.
const ANCHOR_SHARE: f64 = 0.5;

/// Where the anchor of a polygon pad goes, relative to the pad's position in
/// the pad's own axes, and its diameter. `None` when the polygon has no area.
///
/// `hole` is the narrow width of the pad's hole. The hole sits at the pad's
/// position, so the anchor stays there too, small enough to be drilled away.
pub(crate) fn anchor(polygon: &[Vec2], hole: Option<f64>) -> Option<(Vec2, f64)> {
    if polygon.len() < 3 {
        return None;
    }
    let origin = Vec2::new(0.0, 0.0);
    if let Some(hole) = hole {
        return Some((origin, hole * ANCHOR_SHARE));
    }
    let size = extent(polygon);
    let room = |p: Vec2| {
        if inside(p, polygon) {
            to_edge(p, polygon)
        } else {
            0.0
        }
    };
    // Keep the position where it is unless it lies outside or next to the edge.
    let (at, free) = if room(origin) > size * 0.02 {
        (origin, room(origin))
    } else {
        inner_points(polygon)
            .into_iter()
            .map(|p| (p, room(p)))
            .max_by(|a, b| a.1.total_cmp(&b.1))?
    };
    (free > 1e-5).then_some((at, 2.0 * free * ANCHOR_SHARE))
}

/// The polygon of a custom pad that is nothing but one filled polygon, its
/// anchor (`size`) lying inside it or in the `hole`. `None` for every other
/// custom pad: one polygon can't describe those exactly.
pub(crate) fn single_polygon(
    pad: &SExpr<'_>,
    size: (f64, f64),
    hole: Option<f64>,
) -> Option<Vec<Vec2>> {
    let [_, only] = pad.find("primitives")?.children()? else {
        return None;
    };
    if only.tag_name() != Some("gr_poly") {
        return None;
    }
    let text = |tag: &str| only.find(tag).and_then(|n| n.children()?.get(1)?.as_str());
    let width = only
        .find("width")
        .and_then(|n| n.children()?.get(1)?.as_f64());
    if width.unwrap_or(0.0) != 0.0 || matches!(text("fill"), Some("no" | "none")) {
        return None;
    }
    let polygon = only.find("pts")?.children()?[1..]
        .iter()
        .map(|p| {
            // An arc is not a list of corners.
            let c = p.children().filter(|_| p.tag_name() == Some("xy"))?;
            Some(Vec2::new(c.get(1)?.as_f64()?, c.get(2)?.as_f64()?))
        })
        .collect::<Option<Vec<Vec2>>>()?;
    if polygon.len() < 3 {
        return None;
    }
    let round = pad.find("options").and_then(|o| {
        let anchor = o.find("anchor")?.children()?.get(1)?.as_str()?;
        Some(anchor == "circle")
    });
    let reach = match round {
        Some(true) => size.0 / 2.0,
        _ => size.0.hypot(size.1) / 2.0,
    };
    let origin = Vec2::new(0.0, 0.0);
    let hidden = inside(origin, &polygon) && to_edge(origin, &polygon) >= reach - 1e-6;
    (hidden || hole.is_some_and(|d| d / 2.0 >= reach)).then_some(polygon)
}

fn sides(polygon: &[Vec2]) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
    let next = polygon.iter().cycle().skip(1);
    polygon.iter().zip(next).map(|(a, b)| (*a, *b))
}

fn inside(p: Vec2, polygon: &[Vec2]) -> bool {
    let crossed = |(a, b): &(Vec2, Vec2)| {
        (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x)
    };
    sides(polygon).filter(crossed).count() % 2 == 1
}

/// Distance from `p` to the nearest side.
fn to_edge(p: Vec2, polygon: &[Vec2]) -> f64 {
    sides(polygon)
        .map(|(a, b)| {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 {
                (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (p.x - a.x - t * dx).hypot(p.y - a.y - t * dy)
        })
        .fold(f64::INFINITY, f64::min)
}

fn extent(polygon: &[Vec2]) -> f64 {
    let span = |v: fn(&Vec2) -> f64| {
        let all = || polygon.iter().map(v);
        all().fold(f64::NEG_INFINITY, f64::max) - all().fold(f64::INFINITY, f64::min)
    };
    span(|v| v.x).min(span(|v| v.y))
}

/// Points inside the polygon: on lines between its corners' heights, the middle
/// of every stretch that lies inside.
fn inner_points(polygon: &[Vec2]) -> Vec<Vec2> {
    let mut heights: Vec<f64> = polygon.iter().map(|v| v.y).collect();
    heights.sort_by(f64::total_cmp);
    let mut out = Vec::new();
    for pair in heights.windows(2) {
        for part in [0.25, 0.5, 0.75] {
            let y = pair[0] + (pair[1] - pair[0]) * part;
            let mut xs: Vec<f64> = sides(polygon)
                .filter(|(a, b)| (a.y > y) != (b.y > y))
                .map(|(a, b)| a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x))
                .collect();
            xs.sort_by(f64::total_cmp);
            out.extend(
                xs.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|[left, right]| Vec2::new((left + right) / 2.0, y)),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kicad_write::write_kicad_pcb;
    use vcad_ir::ecad::{DrillSpec, Footprint, Pad, PadShape, PadType, Pcb};

    fn ring(points: &[(f64, f64)]) -> Vec<Vec2> {
        points.iter().map(|&(x, y)| Vec2::new(x, y)).collect()
    }

    /// An L; the pad's position is in the empty corner.
    fn l_shape() -> Vec<Vec2> {
        ring(&[
            (-1.0, -1.0),
            (2.0, -1.0),
            (2.0, -0.4),
            (-0.3, -0.4),
            (-0.3, 1.5),
            (-1.0, 1.5),
        ])
    }

    fn off_centre() -> Vec<Vec2> {
        ring(&[(-0.5, -0.5), (3.0, -0.5), (3.0, 0.5), (-0.5, 1.5)])
    }

    #[test]
    fn the_anchor_adds_no_copper() {
        for polygon in [
            l_shape(),
            off_centre(),
            ring(&[(5.0, 5.0), (9.0, 5.0), (9.0, 5.2)]),
        ] {
            let (at, d) = anchor(&polygon, None).unwrap();
            assert!(d > 0.0 && inside(at, &polygon), "{at:?}");
            assert!(to_edge(at, &polygon) > d / 2.0);
        }
        // A position with room around it stays.
        assert_eq!(anchor(&off_centre(), None).unwrap().0, Vec2::new(0.0, 0.0));
        // The hole can't move, so the anchor doesn't either.
        assert_eq!(
            anchor(&l_shape(), Some(0.6)),
            Some((Vec2::new(0.0, 0.0), 0.3))
        );
        assert_eq!(
            anchor(&ring(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)]), None),
            None
        );
    }

    fn board(polygon: Vec<Vec2>, part: f64, pad: f64, front: bool, hole: bool) -> Pcb {
        let mut pcb: Pcb = serde_json::from_value(serde_json::json!({
            "outline": {"vertices": [
                {"x": 0.0, "y": 0.0}, {"x": 40.0, "y": 0.0}, {"x": 40.0, "y": 30.0}, {"x": 0.0, "y": 30.0}
            ], "cutouts": [], "thickness": 1.6},
            "stackup": {"layers": []}, "footprints": [], "traces": [],
            "rules": {"defaultRules": {
                "name": "Default", "traceWidth": 0.25, "clearance": 0.2,
                "viaDiameter": 0.8, "viaDrill": 0.4
            }, "edgeClearance": 0.3, "holeToHole": 0.25, "minAnnularRing": 0.13, "minDrill": 0.2}
        }))
        .unwrap();
        let copper = if front { "FCu" } else { "BCu" };
        let mut fp: Footprint = serde_json::from_value(serde_json::json!({
            "ref": "U1", "value": "", "footprintName": "Mine:odd", "position": {"x": 20.0, "y": 12.0},
            "rotation": part, "front": front,
            "pads": [{"number": "1", "padType": "SMD", "shape": {"type": "Custom", "vertices": []},
                      "position": {"x": 3.0, "y": 1.0}, "rotation": pad, "layers": [copper]}]
        }))
        .unwrap();
        fp.pads[0].shape = PadShape::Custom { vertices: polygon };
        if hole {
            fp.pads[0].pad_type = PadType::THT;
            fp.pads[0].drill = Some(DrillSpec {
                diameter: 0.5,
                oval: false,
                oval_height: None,
            });
        }
        pcb.footprints.push(fp);
        pcb
    }

    /// The pad's corners on the board.
    fn corners(pcb: &Pcb) -> Vec<Vec2> {
        let turned = |v: Vec2, degrees: f64, about: Vec2| {
            let (s, c) = degrees.to_radians().sin_cos();
            Vec2::new(about.x + v.x * c - v.y * s, about.y + v.x * s + v.y * c)
        };
        let fp = &pcb.footprints[0];
        let pad: &Pad = &fp.pads[0];
        let PadShape::Custom { vertices } = &pad.shape else {
            panic!("{:?}", pad.shape)
        };
        let on_part = |v: &Vec2| turned(*v, pad.rotation, pad.position);
        vertices
            .iter()
            .map(|v| turned(on_part(v), fp.rotation, fp.position))
            .collect()
    }

    #[test]
    fn polygon_pads_keep_their_outline_in_the_kicad_file() {
        for polygon in [l_shape(), off_centre()] {
            for (part, pad) in [(0.0, 0.0), (30.0, 0.0), (90.0, 20.0), (0.0, -35.0)] {
                for (front, hole) in [(true, false), (false, false), (true, true)] {
                    let made = board(polygon.clone(), part, pad, front, hole);
                    let text = write_kicad_pcb(&made);
                    assert!(text.contains("smd custom") || text.contains("thru_hole custom"));
                    let read = crate::parse_kicad_pcb(&text).unwrap();
                    for (a, b) in corners(&made).iter().zip(corners(&read)) {
                        assert!(
                            (a.x - b.x).hypot(a.y - b.y) < 1e-4,
                            "{part} {pad}: {a:?} {b:?}"
                        );
                    }
                    let again = crate::parse_kicad_pcb(&write_kicad_pcb(&read)).unwrap();
                    for (a, b) in corners(&made).iter().zip(corners(&again)) {
                        assert!((a.x - b.x).hypot(a.y - b.y) < 1e-4, "again: {a:?} {b:?}");
                    }
                    if hole {
                        // The hole stays where it was.
                        let at = |p: &Pcb| p.footprints[0].pads[0].position;
                        assert_eq!(at(&made), at(&read));
                    }
                }
            }
        }
    }

    #[test]
    fn a_pad_one_polygon_cannot_describe_is_not_read_as_one() {
        let read_with = |anchor: &str, shapes: &str, hole: Option<f64>| {
            let text = format!(
                "(pad \"1\" smd custom (at 0 0) (size 1 1) (layers \"F.Cu\") \
                 (options (clearance outline) (anchor {anchor})) (primitives {shapes}))"
            );
            let (_, node) = crate::sexpr::parse_sexpr(&text).unwrap();
            single_polygon(&node, (1.0, 1.0), hole)
        };
        let read = |anchor: &str, shapes: &str| read_with(anchor, shapes, None);
        let poly = |half: f64, rest: &str| {
            format!("(gr_poly (pts (xy -{half} -{half}) (xy {half} -{half}) (xy {half} {half}) (xy -{half} {half})) {rest})")
        };
        assert_eq!(
            read("circle", &poly(0.5, "(width 0) (fill yes)"))
                .unwrap()
                .len(),
            4
        );
        assert!(read("rect", &poly(2.0, "(width 0) (fill yes)")).is_some());
        for (what, anchor, shapes) in [
            (
                "anchor sticks out",
                "circle",
                poly(0.4, "(width 0) (fill yes)"),
            ),
            ("wide line", "circle", poly(2.0, "(width 0.2) (fill yes)")),
            ("not filled", "circle", poly(2.0, "(width 0) (fill no)")),
            ("two shapes", "circle", poly(2.0, "(width 0)").repeat(2)),
        ] {
            assert!(read(anchor, &shapes).is_none(), "{what}");
        }
        // An anchor outside the polygon is no copper if the hole takes it away.
        let aside = "(gr_poly (pts (xy 1 1) (xy 3 1) (xy 3 2)) (width 0) (fill yes))";
        assert!(read("circle", aside).is_none());
        assert!(read_with("circle", aside, Some(0.9)).is_none());
        assert!(read_with("circle", aside, Some(1.0)).is_some());
        let arc =
            "(gr_poly (pts (xy -2 -2) (arc (start 2 -2) (mid 3 0) (end 2 2)) (xy -2 2)) (width 0))";
        assert!(read("circle", arc).is_none());
    }
}
