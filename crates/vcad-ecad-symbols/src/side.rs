//! Moving a placed part, including to the other side of the board.
//!
//! A part's side is stored twice: as [`Footprint::front`] and in the layers of
//! its pads and drawings. Setting only the flag leaves the copper where it was,
//! so everything that changes a part's side goes through [`place_part`].

use crate::kicad_board::{flip_side, footprint_keepouts};
use serde::{Deserialize, Serialize};
use vcad_ir::ecad::{Footprint, FootprintGraphic, PadType, Pcb, PcbLayer};
use vcad_ir::Vec2;

/// What [`place_part`] did about the part's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SideChange {
    /// The part was already on that side, pads included.
    None,
    /// The part moved to the other side.
    Flipped,
    /// The part's flag and pads disagreed (boards saved before the pads moved
    /// with the flag); now both are on the side asked for.
    Repaired,
}

/// Where to put a part. `None` keeps what it has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Move {
    /// Position (mm).
    pub position: Option<Vec2>,
    /// Rotation (degrees).
    pub rotation: Option<f64>,
    /// `true` for the front, `false` for the back.
    pub front: Option<bool>,
}

/// The side a part's copper and drawings are on, `true` for the front. Surface
/// pads decide; a part without any, or with some on both sides (an edge
/// connector), goes by its drawings. `None` when neither tells.
pub fn drawn_side(fp: &Footprint) -> Option<bool> {
    let one_side = |layers: &mut dyn Iterator<Item = PcbLayer>| {
        let (mut front, mut back) = (false, false);
        for l in layers {
            front |= is_front(l);
            back |= is_front(l.flipped(2));
        }
        (front != back).then_some(front)
    };
    let smd = |p: &&vcad_ir::ecad::Pad| p.pad_type == PadType::SMD;
    let mut pads = fp
        .pads
        .iter()
        .filter(smd)
        .flat_map(|p| p.layers.iter().copied());
    let mut drawings = fp.graphics.iter().map(layer_of);
    one_side(&mut pads).or_else(|| one_side(&mut drawings))
}

fn is_front(l: PcbLayer) -> bool {
    use PcbLayer::*;
    matches!(l, FCu | FSilkS | FMask | FPaste | FFab | FCrtYd)
}

fn layer_of(g: &FootprintGraphic) -> PcbLayer {
    match g {
        FootprintGraphic::Line { layer, .. }
        | FootprintGraphic::Polygon { layer, .. }
        | FootprintGraphic::Circle { layer, .. }
        | FootprintGraphic::Text { layer, .. }
        | FootprintGraphic::Arc { layer, .. }
        | FootprintGraphic::Rect { layer, .. } => *layer,
    }
}

/// Move a part: position, rotation and side. On a change of side the part is
/// mirrored and changes layers as KiCad does it, position and rotation stay.
/// Moving it back gives the original part. Keepouts that come from the part's
/// library footprint move along.
///
/// A part whose flag and copper disagree is put right by asking for its side
/// again; without `front` it is left as it is.
pub fn place_part(pcb: &mut Pcb, reference: &str, to: Move) -> Result<SideChange, String> {
    let copper = pcb.copper_stack();
    let fp = pcb
        .footprints
        .iter_mut()
        .find(|f| f.reference == reference)
        .ok_or_else(|| format!("no footprint '{reference}' on the board"))?;
    let source = fp.properties.get("kicad_mod").cloned();
    let old = source
        .as_deref()
        .map(|s| footprint_keepouts(s, fp, &copper));

    if let Some(p) = to.position {
        fp.position = p;
    }
    if let Some(r) = to.rotation {
        fp.rotation = r;
    }
    let mut change = SideChange::None;
    if let Some(front) = to.front {
        let drawn = drawn_side(fp).unwrap_or(fp.front);
        change = match (fp.front == drawn, drawn == front) {
            (true, true) => SideChange::None,
            (true, false) => SideChange::Flipped,
            (false, _) => SideChange::Repaired,
        };
        if drawn != front {
            flip_side(fp, copper.len());
        }
        fp.front = front;
    }

    if let (Some(source), Some(old)) = (source, old) {
        let new = footprint_keepouts(&source, fp, &copper);
        for k in old {
            if let Some(i) = pcb.keepouts.iter().position(|p| *p == k) {
                pcb.keepouts.remove(i);
            } else {
                return Ok(change); // the board doesn't have this part's keepouts
            }
        }
        pcb.keepouts.extend(new);
    }
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::footprint::resolve_footprint;
    use std::collections::HashMap;
    use vcad_ir::ecad::{Pad, PadShape};

    fn board(fp: Footprint) -> Pcb {
        let mut pcb: Pcb = serde_json::from_str(
            r#"{"outline":{"vertices":[],"thickness":1.6},"stackup":{"layers":[]},
                "rules":{"defaultRules":{"name":"Default","traceWidth":0.25,"clearance":0.2,
                "viaDiameter":0.6,"viaDrill":0.3},"edgeClearance":0.3,"holeToHole":0.25,
                "minAnnularRing":0.13,"minDrill":0.3}}"#,
        )
        .expect("minimal board");
        pcb.footprints = vec![fp];
        pcb
    }

    fn part(pads: Vec<Pad>, graphics: Vec<FootprintGraphic>) -> Footprint {
        Footprint {
            reference: "U1".into(),
            value: String::new(),
            footprint_name: "Made:Up".into(),
            position: Vec2::new(15.0, 10.0),
            rotation: 45.0,
            front: true,
            pads,
            graphics,
            model_3d: None,
            properties: HashMap::from([("ref_layer".into(), "F.SilkS".into())]),
        }
    }

    fn lopsided() -> Footprint {
        let pad = |n: &str, x: f64, y: f64, rotation: f64| Pad {
            number: n.into(),
            pad_type: PadType::SMD,
            shape: PadShape::Rect {
                width: 1.0,
                height: 0.6,
            },
            position: Vec2::new(x, y),
            rotation,
            drill: None,
            net: Some("n1".into()),
            layers: vec![PcbLayer::FCu, PcbLayer::FMask, PcbLayer::FPaste],
        };
        // Drawings from a generated part: silkscreen, courtyard and pin 1 mark.
        let t = resolve_footprint("Package_SO:SOIC-8_3.9x4.9mm_P1.27mm", 8);
        part(
            vec![pad("1", -2.0, 1.5, 0.0), pad("2", 2.5, 0.5, 30.0)],
            t.template.expect("SOIC-8").graphics,
        )
    }

    fn side(front: bool) -> Move {
        Move {
            front: Some(front),
            ..Move::default()
        }
    }

    #[test]
    fn bottom_moves_everything_and_top_gives_the_original_back() {
        let original = board(lopsided());
        let mut pcb = original.clone();
        assert_eq!(
            place_part(&mut pcb, "U1", side(false)),
            Ok(SideChange::Flipped)
        );
        let fp = &pcb.footprints[0];
        assert!(!fp.front);
        assert_eq!(fp.pads[0].position, Vec2::new(-2.0, -1.5));
        assert_eq!(fp.pads[1].rotation, -30.0);
        let back = [PcbLayer::BCu, PcbLayer::BMask, PcbLayer::BPaste];
        assert!(fp.pads.iter().all(|p| p.layers == back));
        assert!(!fp.graphics.is_empty());
        assert!(fp.graphics.iter().all(|g| !is_front(layer_of(g))));
        assert_eq!(fp.properties["ref_layer"], "B.SilkS");
        assert_eq!((fp.position, fp.rotation), (Vec2::new(15.0, 10.0), 45.0));

        // Asking again changes nothing.
        let once = pcb.clone();
        assert_eq!(
            place_part(&mut pcb, "U1", side(false)),
            Ok(SideChange::None)
        );
        assert_eq!(pcb, once);

        assert_eq!(
            place_part(&mut pcb, "U1", side(true)),
            Ok(SideChange::Flipped)
        );
        assert_eq!(pcb, original);
    }

    #[test]
    fn inner_layers_mirror_through_the_stack_and_come_back() {
        let mut pcb = board(lopsided());
        pcb.stackup.layers = serde_json::from_str(
            r#"[{"layer":"FCu"},{"layer":"In1Cu"},{"layer":"In2Cu"},{"layer":"BCu"}]"#,
        )
        .expect("four layers");
        pcb.footprints[0].pads[0].layers = vec![PcbLayer::FCu, PcbLayer::In1Cu];
        let original = pcb.clone();
        place_part(&mut pcb, "U1", side(false)).expect("flip");
        assert_eq!(
            pcb.footprints[0].pads[0].layers,
            vec![PcbLayer::BCu, PcbLayer::In2Cu]
        );
        place_part(&mut pcb, "U1", side(true)).expect("back");
        assert_eq!(pcb, original);
    }

    /// Boards saved when the side was only a flag.
    #[test]
    fn asking_for_the_side_again_repairs_an_old_part() {
        let mut right = board(lopsided());
        place_part(&mut right, "U1", side(false)).expect("flip");
        let mut old = board(lopsided());
        old.footprints[0].front = false;

        // Moving it without naming a side doesn't touch the copper.
        let mut moved = old.clone();
        let to = Move {
            rotation: Some(90.0),
            ..Move::default()
        };
        assert_eq!(place_part(&mut moved, "U1", to), Ok(SideChange::None));
        assert_eq!(moved.footprints[0].pads, old.footprints[0].pads);

        let mut bottom = old.clone();
        assert_eq!(
            place_part(&mut bottom, "U1", side(false)),
            Ok(SideChange::Repaired)
        );
        assert_eq!(bottom, right);

        assert_eq!(
            place_part(&mut old, "U1", side(true)),
            Ok(SideChange::Repaired)
        );
        assert_eq!(old, board(lopsided()));
    }

    /// Through-hole pads are on both sides, so the drawings tell.
    #[test]
    fn a_through_hole_part_goes_by_its_drawings() {
        let mut fp = lopsided();
        for p in &mut fp.pads {
            p.pad_type = PadType::THT;
            p.layers = vec![PcbLayer::FCu, PcbLayer::BCu];
        }
        assert_eq!(drawn_side(&fp), Some(true));
        fp.front = false;
        let mut pcb = board(fp.clone());
        assert_eq!(
            place_part(&mut pcb, "U1", side(false)),
            Ok(SideChange::Repaired)
        );
        assert_eq!(pcb.footprints[0].pads[0].position.y, -1.5);
        fp.graphics.clear();
        assert_eq!(drawn_side(&fp), None);
    }

    #[test]
    fn a_parts_own_keepouts_follow_it() {
        let src = r#"(footprint "K" (zone (layers "F.Cu") (keepout (tracks not_allowed)
            (vias not_allowed) (copperpour allowed)) (polygon (pts (xy 1 1) (xy 2 1) (xy 2 3)))))"#;
        let mut fp = lopsided();
        fp.properties.insert("kicad_mod".into(), src.into());
        let copper = [PcbLayer::FCu, PcbLayer::BCu];
        let mut pcb = board(fp);
        let own = footprint_keepouts(src, &pcb.footprints[0], &copper);
        assert_eq!(own.len(), 1);
        let mut other = own[0].clone();
        other.outline[0].x += 5.0;
        pcb.keepouts = vec![own[0].clone(), other.clone()];
        let original = pcb.clone();

        place_part(&mut pcb, "U1", side(false)).expect("flip");
        assert_eq!(pcb.keepouts.len(), 2);
        assert_eq!(pcb.keepouts[0], other);
        assert_eq!(pcb.keepouts[1].layers, vec![PcbLayer::BCu]);
        place_part(&mut pcb, "U1", side(true)).expect("back");
        assert_eq!(pcb.footprints, original.footprints);
        assert!(original.keepouts.iter().all(|k| pcb.keepouts.contains(k)));
    }

    #[test]
    fn an_unknown_part_is_an_error() {
        assert!(place_part(&mut board(lopsided()), "U9", side(false)).is_err());
    }
}
