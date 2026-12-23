//! Turning board data between y up and y down.
//!
//! vcad's kernel is right-handed with z up, so a board seen from the front has
//! x to the right and y up. KiCad's y points down. Both describe the same
//! board: only the numbers change, never a side, a layer or an order of pads.

use crate::ecad::{BoardOutline, Footprint, FootprintGraphic, Pad, PadShape, Pcb};
use crate::Vec2;

/// Which way a stored board's y points, seen from the front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardY {
    /// Away from the reader, as in vcad's kernel, Gerber files and boards made
    /// with the MCP server.
    Up,
    /// Towards the reader, as in KiCad and boards imported from it.
    Down,
}

/// Turn a whole board from y down to y up, or back: every `y` becomes
/// `about - y`. Applying it twice with the same `about` changes nothing.
///
/// KiCad's own fabrication files use `about = 0`. The sum of the outline's
/// lowest and highest y keeps the board where it is on the sheet.
///
/// Closed outlines are listed the other way round, so they keep their winding.
/// A part's KiCad library source (`properties["kicad_mod"]`) is text and stays
/// y down; only the KiCad writer reads it.
pub fn flip_board_y(pcb: &mut Pcb, about: f64) {
    let y = |p: &mut Vec2| p.y = about - p.y;
    let ring = |points: &mut Vec<Vec2>| {
        points.iter_mut().for_each(y);
        points.reverse();
    };

    // Every field is named: a new one with coordinates must not be forgotten.
    let Pcb {
        outline:
            BoardOutline {
                vertices,
                cutouts,
                thickness: _,
            },
        stackup: _,
        nets: _,
        rules,
        footprints,
        traces,
        trace_arcs,
        vias,
        zones,
        keepouts,
        net_ties,
    } = pcb;

    ring(vertices);
    cutouts.iter_mut().for_each(ring);
    for area in &mut rules.rule_areas {
        ring(&mut area.outline);
    }
    for fp in footprints {
        flip_part(fp, about);
    }
    for trace in traces {
        y(&mut trace.start);
        y(&mut trace.end);
    }
    for arc in trace_arcs {
        y(&mut arc.center);
        // Arcs run from start to end with growing angles.
        (arc.start_angle, arc.end_angle) = (0.0 - arc.end_angle, 0.0 - arc.start_angle);
    }
    for via in vias {
        y(&mut via.position);
    }
    for zone in zones {
        ring(&mut zone.outline);
        zone.holes.iter_mut().for_each(ring);
    }
    for keepout in keepouts {
        ring(&mut keepout.outline);
    }
    for tie in net_ties {
        if let Some(position) = &mut tie.position {
            y(position);
        }
    }
}

/// Refuse to write a KiCad file that would be wrong: from a board made with
/// vcad's MCP server, or from one that lost a hole ([`Pcb::check_holes`]).
///
/// The MCP server's boards have y up, and everything that writes a `.kicad_pcb` without
/// turning the board first would mirror them. `stored` is the board as it was
/// read from the file: its `record` is not part of [`Pcb`].
pub fn refuse_for_kicad(pcb: &Pcb, stored: Option<&serde_json::Value>) -> Result<(), String> {
    let recorded = stored
        .and_then(|board| board.pointer("/record/y"))
        .is_some_and(|y| y == "up");
    let placed = (pcb.footprints.iter()).any(|f| f.properties.contains_key("padSource"));
    if !recorded && !placed {
        return pcb.check_holes().map_err(|e| e.to_string());
    }
    Err(
        "this board was made with vcad's MCP server and is stored with y up, but KiCad's y \
         points down: the KiCad file would show it mirrored. Nothing was written. Export it with \
         the MCP server instead (export_kicad), which turns the board"
            .into(),
    )
}

fn flip_part(fp: &mut Footprint, about: f64) {
    fp.position.y = about - fp.position.y;
    fp.rotation = 0.0 - fp.rotation;
    flip_footprint_y(&mut fp.pads, &mut fp.graphics);
    // Where the designator goes, "x y" in the part's own coordinates.
    if let Some(at) = fp.properties.get_mut("ref_at") {
        let mut it = at.split_whitespace().map(str::parse::<f64>);
        if let (Some(Ok(x)), Some(Ok(y))) = (it.next(), it.next()) {
            *at = format!("{x} {}", 0.0 - y);
        }
    }
}

/// Turn a footprint's own contents from y down to y up, or back. Applying it
/// twice changes nothing.
///
/// Angles of pads and arcs turn from +x towards +y, so they change sign with
/// y. A text's angle is counter-clockwise as seen from the front either way,
/// as KiCad stores it, and stays.
///
/// The part's position and rotation on the board, and its properties, are not
/// touched.
pub fn flip_footprint_y(pads: &mut [Pad], graphics: &mut [FootprintGraphic]) {
    // `0.0 - v`, not `-v`: zero must not become `-0`.
    fn y(p: &mut Vec2) {
        p.y = 0.0 - p.y;
    }

    for pad in pads {
        y(&mut pad.position);
        pad.rotation = 0.0 - pad.rotation;
        // Every shape is listed: a new one that isn't its own mirror image must
        // not be forgotten here.
        match &mut pad.shape {
            PadShape::Custom { vertices } => vertices.iter_mut().for_each(y),
            PadShape::Circle { .. }
            | PadShape::Rect { .. }
            | PadShape::Oval { .. }
            | PadShape::RoundRect { .. } => {}
        }
    }
    for graphic in graphics {
        match graphic {
            FootprintGraphic::Line { start, end, .. }
            | FootprintGraphic::Rect { start, end, .. } => {
                y(start);
                y(end);
            }
            FootprintGraphic::Circle { center, .. } => y(center),
            FootprintGraphic::Arc {
                center,
                start_angle,
                end_angle,
                ..
            } => {
                y(center);
                // Arcs run from start to end with growing angles.
                (*start_angle, *end_angle) = (0.0 - *end_angle, 0.0 - *start_angle);
            }
            FootprintGraphic::Polygon { vertices, .. } => vertices.iter_mut().for_each(y),
            FootprintGraphic::Text { position, .. } => y(position),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecad::{PadType, PcbLayer};

    const LAYER: PcbLayer = PcbLayer::FSilkS;

    fn pad(shape: PadShape, position: Vec2, rotation: f64) -> Pad {
        Pad {
            number: "1".into(),
            pad_type: PadType::SMD,
            shape,
            position,
            rotation,
            drill: None,
            net: None,
            layers: vec![PcbLayer::FCu],
        }
    }

    fn v(x: f64, y: f64) -> Vec2 {
        Vec2::new(x, y)
    }

    fn turned(p: Vec2, deg: f64) -> Vec2 {
        let (s, c) = deg.to_radians().sin_cos();
        v(p.x * c - p.y * s, p.x * s + p.y * c)
    }

    /// Nothing here is its own mirror image.
    fn part() -> (Vec<Pad>, Vec<FootprintGraphic>) {
        let pads = vec![
            pad(
                PadShape::Rect {
                    width: 2.0,
                    height: 0.5,
                },
                v(1.0, 2.0),
                30.0,
            ),
            pad(
                PadShape::Custom {
                    vertices: vec![v(0.0, 0.0), v(2.0, 0.0), v(0.0, 1.0)],
                },
                v(-3.0, 0.5),
                45.0,
            ),
        ];
        let graphics = vec![
            FootprintGraphic::Line {
                start: v(1.0, 2.0),
                end: v(3.0, -4.0),
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Rect {
                start: v(-1.0, 1.0),
                end: v(2.0, 5.0),
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Circle {
                center: v(-2.0, 3.0),
                radius: 0.2,
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Arc {
                center: v(1.0, 2.0),
                radius: 2.0,
                start_angle: 10.0,
                end_angle: 100.0,
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Polygon {
                vertices: vec![v(0.0, 1.0), v(1.0, 1.0), v(0.0, 3.0)],
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Text {
                text: "1".into(),
                position: v(0.5, -2.0),
                rotation: 90.0,
                height: 1.0,
                width: 0.15,
                layer: LAYER,
            },
        ];
        (pads, graphics)
    }

    /// Points that fix each shape, in order.
    fn points(pads: &[Pad], graphics: &[FootprintGraphic]) -> Vec<Vec2> {
        let mut out = Vec::new();
        for pad in pads {
            let local = match &pad.shape {
                PadShape::Rect { width, height } => {
                    // Opposite corners aren't enough to see a turned pad: the
                    // long axis is.
                    vec![v(width / 2.0, 0.0), v(-width / 2.0, 0.0), v(*height, 0.0)]
                }
                PadShape::Custom { vertices } => vertices.clone(),
                other => unreachable!("{other:?}"),
            };
            out.extend(local.iter().map(|p| {
                let p = turned(*p, pad.rotation);
                v(pad.position.x + p.x, pad.position.y + p.y)
            }));
        }
        for g in graphics {
            match g {
                FootprintGraphic::Line { start, end, .. }
                | FootprintGraphic::Rect { start, end, .. } => out.extend([*start, *end]),
                FootprintGraphic::Circle { center, .. } => out.push(*center),
                FootprintGraphic::Arc {
                    center,
                    radius,
                    start_angle,
                    end_angle,
                    ..
                } => {
                    assert!(end_angle > start_angle);
                    // The middle tells the arc from its complement. The ends
                    // swap, so they are listed lower x first.
                    let at = |deg: f64| {
                        let p = turned(v(*radius, 0.0), deg);
                        v(center.x + p.x, center.y + p.y)
                    };
                    let mut ends = [at(*start_angle), at(*end_angle)];
                    ends.sort_by(|a, b| a.x.total_cmp(&b.x));
                    out.extend(ends);
                    out.push(at((start_angle + end_angle) / 2.0));
                }
                FootprintGraphic::Polygon { vertices, .. } => out.extend(vertices),
                FootprintGraphic::Text { position, .. } => out.push(*position),
            }
        }
        out
    }

    #[test]
    fn every_shape_lands_on_its_mirror_image() {
        let (mut pads, mut graphics) = part();
        let before = points(&pads, &graphics);
        flip_footprint_y(&mut pads, &mut graphics);
        let after = points(&pads, &graphics);
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            assert!(
                (a.x - b.x).abs() < 1e-9 && (a.y + b.y).abs() < 1e-9,
                "{a:?} became {b:?}"
            );
        }
    }

    #[test]
    fn twice_is_the_original() {
        let (mut pads, mut graphics) = part();
        flip_footprint_y(&mut pads, &mut graphics);
        assert_ne!((&pads, &graphics), (&part().0, &part().1));
        flip_footprint_y(&mut pads, &mut graphics);
        assert_eq!((pads, graphics), part());
    }

    /// One of everything that has coordinates, none of it symmetrical.
    fn board() -> Pcb {
        serde_json::from_value(serde_json::json!({
            "outline": {
                "vertices": [{"x":0.0,"y":0.0},{"x":40.0,"y":0.0},{"x":40.0,"y":20.0},{"x":5.0,"y":30.0}],
                "cutouts": [[{"x":10.0,"y":5.0},{"x":12.0,"y":5.0},{"x":12.0,"y":9.0}]],
                "thickness": 1.6
            },
            "stackup": {"layers": []},
            "rules": {
                "defaultRules": {"name":"Default","traceWidth":0.25,"clearance":0.2,"viaDiameter":0.8,"viaDrill":0.4},
                "edgeClearance":0.3,"holeToHole":0.25,"minAnnularRing":0.13,"minDrill":0.2,
                "ruleAreas": [{"name":"a","outline":[{"x":1.0,"y":2.0},{"x":4.0,"y":2.0},{"x":4.0,"y":7.0}],"minTraceWidth":0.1}]
            },
            "footprints": [{
                "ref":"U1","value":"","footprintName":"","position":{"x":20.0,"y":8.0},"rotation":30.0,
                "pads":[{"number":"1","padType":"SMD","shape":{"type":"Rect","width":2.0,"height":0.5},
                         "position":{"x":3.0,"y":1.0},"rotation":15.0,"layers":["FCu"]}],
                "properties":{"ref_at":"1.5 -2","padSource":"generated"}
            }],
            "traces": [{"start":{"x":1.0,"y":2.0},"end":{"x":3.0,"y":7.0},"width":0.2,"layer":"FCu","net":"A"}],
            "traceArcs": [{"center":{"x":5.0,"y":6.0},"radius":2.0,"startAngle":10.0,"endAngle":80.0,"width":0.2,"layer":"FCu","net":"A"}],
            "vias": [{"position":{"x":9.0,"y":4.0},"diameter":0.8,"drill":0.4,"startLayer":"FCu","endLayer":"BCu","net":"A"}],
            "zones": [{
                "outline":[{"x":0.0,"y":1.0},{"x":9.0,"y":1.0},{"x":9.0,"y":8.0}],
                "holes":[[{"x":6.0,"y":2.0},{"x":7.0,"y":2.0},{"x":7.0,"y":3.0}]],
                "net":"A","layer":"FCu","clearance":0.2
            }],
            "keepouts": [{"outline":[{"x":2.0,"y":3.0},{"x":4.0,"y":3.0},{"x":4.0,"y":5.0}],"layers":["FCu"]}],
            "netTies": [{"nets":["A","B"],"position":{"x":8.0,"y":3.0},"radius":1.0}]
        }))
        .unwrap()
    }

    /// Every board point, as it lies on the board; rings start anywhere.
    fn board_points(pcb: &Pcb) -> Vec<(f64, f64)> {
        let mut out: Vec<Vec2> = pcb.outline.vertices.clone();
        out.extend(pcb.outline.cutouts.iter().flatten());
        out.extend(pcb.rules.rule_areas.iter().flat_map(|a| &a.outline));
        for fp in &pcb.footprints {
            for pad in &fp.pads {
                let at = turned(pad.position, fp.rotation);
                let axis = turned(v(1.0, 0.0), fp.rotation + pad.rotation);
                let centre = v(fp.position.x + at.x, fp.position.y + at.y);
                out.extend([centre, v(centre.x + axis.x, centre.y + axis.y)]);
            }
        }
        out.extend(pcb.traces.iter().flat_map(|t| [t.start, t.end]));
        for a in &pcb.trace_arcs {
            for deg in [
                a.start_angle,
                (a.start_angle + a.end_angle) / 2.0,
                a.end_angle,
            ] {
                let p = turned(v(a.radius, 0.0), deg);
                out.push(v(a.center.x + p.x, a.center.y + p.y));
            }
        }
        out.extend(pcb.vias.iter().map(|v| v.position));
        for z in &pcb.zones {
            out.extend(z.outline.iter().chain(z.holes.iter().flatten()));
        }
        out.extend(pcb.keepouts.iter().flat_map(|k| &k.outline));
        out.extend(pcb.net_ties.iter().filter_map(|t| t.position));
        let mut out: Vec<_> = out.iter().map(|p| (p.x, p.y)).collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
        out
    }

    fn winding(ring: &[Vec2]) -> f64 {
        (0..ring.len())
            .map(|i| {
                let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
                p.x * q.y - q.x * p.y
            })
            .sum()
    }

    #[test]
    fn a_whole_board_lands_on_its_mirror_image() {
        for about in [0.0, 30.0] {
            let before = board();
            let mut after = before.clone();
            flip_board_y(&mut after, about);
            let mut expected: Vec<_> = (board_points(&before).iter())
                .map(|(x, y)| (*x, about - y))
                .collect();
            expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let got = board_points(&after);
            assert_eq!(expected.len(), got.len());
            // Equal x values can sort differently after rounding, so each point
            // is looked up instead of compared in order.
            for e in &expected {
                assert!(
                    (got.iter()).any(|g| (g.0 - e.0).abs() < 1e-9 && (g.1 - e.1).abs() < 1e-9),
                    "nothing at {e:?}"
                );
            }
            assert!(winding(&after.outline.vertices) * winding(&before.outline.vertices) > 0.0);
            assert!(winding(&after.zones[0].outline) * winding(&before.zones[0].outline) > 0.0);
            assert_eq!(after.footprints[0].properties["ref_at"], "1.5 2");

            flip_board_y(&mut after, about);
            assert_eq!(after, before);
        }
    }

    #[test]
    fn only_boards_from_the_mcp_server_are_refused_for_kicad() {
        let mut pcb = board();
        let refused = refuse_for_kicad(&pcb, None).unwrap_err();
        assert!(refused.contains("export_kicad"), "{refused}");

        pcb.footprints[0].properties.remove("padSource");
        assert_eq!(refuse_for_kicad(&pcb, None), Ok(()));
        let record = |y: &str| serde_json::json!({ "record": { "origin": "vcad", "y": y } });
        assert!(refuse_for_kicad(&pcb, Some(&record("up"))).is_err());
        assert_eq!(refuse_for_kicad(&pcb, Some(&record("down"))), Ok(()));
        let mut lost = pcb.clone();
        lost.footprints[0].pads[0].pad_type = crate::ecad::PadType::THT;
        let refused = refuse_for_kicad(&lost, None).unwrap_err();
        assert!(refused.contains("U1 pad 1"), "{refused}");
        assert_eq!(refuse_for_kicad(&pcb, Some(&serde_json::json!({}))), Ok(()));
    }

    #[test]
    fn text_keeps_its_angle_and_zero_its_sign() {
        let (mut pads, mut graphics) = part();
        pads[0].position.y = 0.0;
        pads[0].rotation = 0.0;
        flip_footprint_y(&mut pads, &mut graphics);
        assert!(pads[0].position.y.is_sign_positive());
        assert!(pads[0].rotation.is_sign_positive());
        assert!(matches!(
            graphics.last(),
            Some(FootprintGraphic::Text { rotation, .. }) if *rotation == 90.0
        ));
    }
}
