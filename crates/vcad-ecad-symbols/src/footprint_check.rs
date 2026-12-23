//! Would the real parts fit the built-in footprints on a board?
//!
//! Checked before a board leaves vcad. Boards keep the pads they were made
//! with, and some older built-in footprints had pads in the wrong place, turned
//! or mirrored. Each part is compared with its package drawing
//! ([`crate::outline`]): where its leads sit at every size the drawing allows,
//! and what the stored pads do there. Pads that only have another size than
//! usual are a note, not a fault.

use crate::footprint::built_in;
use crate::outline::{self, Missing, Part, Side};
use serde::{Deserialize, Serialize};
use vcad_ir::board_frame::{flip_footprint_y, BoardY};
use vcad_ir::ecad::{Footprint, Pad, PadShape, PadType, Pcb, PcbLayer};

/// What is wrong with a built-in footprint. Parts that share a footprint and a
/// fault are one entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootprintFault {
    /// Designators, separated by commas.
    #[serde(rename = "ref")]
    pub ref_: String,
    /// Footprint name as stored on the board.
    pub footprint: String,
    /// The part, what is wrong and what to do about it, in full sentences.
    pub message: String,
    /// `true` when the board must not be exported, `false` for a note.
    pub blocks: bool,
}

/// Least part of a foot's length and width that must lie on its pad.
const COVER_LEN: f64 = 0.6;
const COVER_WIDTH: f64 = 0.75;
/// Below this the part still solders, but the pad is worth a note.
const COVER_NOTE: f64 = 0.85;
/// Least gap between a lead and another pin's pad, mm.
const GAP: f64 = 0.1;

/// Check the built-in footprints of a board stored with `y`.
///
/// Parts whose pads were typed in or came from a library are not looked at, and
/// neither is a part marked as on the back whose copper is still on the front.
pub fn footprint_faults(pcb: &Pcb, y: BoardY) -> Vec<FootprintFault> {
    let mut faults: Vec<(FootprintFault, Vec<&str>)> = Vec::new();
    for fp in &pcb.footprints {
        let built = fp.properties.get("padSource").map(String::as_str) == Some("generated");
        if !built {
            continue;
        }
        let Some(pads) = pads_from_above(fp, y) else {
            continue;
        };
        let Some((message, blocks)) = check(&fp.footprint_name, &pads) else {
            continue;
        };
        let same = faults.iter_mut().find(|(f, _)| {
            f.blocks == blocks && f.footprint == fp.footprint_name && f.message == message
        });
        match same {
            Some((_, refs)) => refs.push(&fp.reference),
            None => faults.push((
                FootprintFault {
                    ref_: String::new(),
                    footprint: fp.footprint_name.clone(),
                    message,
                    blocks,
                },
                vec![&fp.reference],
            )),
        }
    }
    let finish = |(mut f, refs): (FootprintFault, Vec<&str>)| {
        f.ref_ = refs.join(", ");
        let who = match refs.len() {
            0..=6 => f.ref_.clone(),
            n => format!("{} and {} more", refs[..5].join(", "), n - 5),
        };
        f.message = format!("{who} ({}): {}", f.footprint, f.message);
        f
    };
    faults.into_iter().map(finish).collect()
}

/// A part's copper pads with y up, as if it were on the front. `None` when its
/// side is stored two ways.
fn pads_from_above(fp: &Footprint, y: BoardY) -> Option<Vec<Pad>> {
    let mut pads: Vec<Pad> = fp
        .pads
        .iter()
        .filter(|p| p.pad_type != PadType::NPTH)
        .cloned()
        .collect();
    if y == BoardY::Down {
        flip_footprint_y(&mut pads, &mut []);
    }
    if !fp.front {
        let surface = pads.iter().filter(|p| p.pad_type == PadType::SMD);
        if surface.clone().any(|p| p.layers.contains(&PcbLayer::FCu)) {
            return None;
        }
        flip_footprint_y(&mut pads, &mut []);
    }
    Some(pads)
}

const OWN_PADS: &str = "give its pads yourself, as `pads` on the part in create_schematic or \
                        update_schematic, and run place_components again";

/// What is wrong with one part, and whether it stops the export.
fn check(name: &str, pads: &[Pad]) -> Option<(String, bool)> {
    let base = name.rsplit(':').next().unwrap_or(name);
    // A pad named "EP" is the one under the body.
    let count = pads.len() as u32;
    let Some((template, _, family)) = built_in(base, count) else {
        return Some((
            format!(
                "vcad doesn't know this footprint, and its pads are only placeholders. Use a \
                 footprint vcad knows (list_footprints shows them), or {OWN_PADS}."
            ),
            true,
        ));
    };
    let part = match outline::part(base, family, count) {
        Ok(part) => part,
        Err(_) if from_maker(base, family) => {
            return (!same_pads(&template.pads, pads)).then(|| {
                (
                    "its pads differ from the maker's land pattern, as on boards made with an \
                     older vcad. Place the part again with place_components."
                        .into(),
                    true,
                )
            });
        }
        Err(why) => return Some((no_part(why), true)),
    };
    match fit(&part, pads) {
        Fit::Good => None,
        Fit::Poor(cover) => Some((
            format!(
                "its pads differ from the package drawing. The part still fits and can be \
                 soldered, but as little as {:.0} % of a lead's foot is on its pad.",
                cover * 100.0
            ),
            false,
        )),
        Fit::Bad(why) => Some((
            format!(
                "{} Boards made with an older vcad can have such pads: place the part again \
                 with place_components, or {OWN_PADS}.",
                describe(&part, pads, &why)
            ),
            true,
        )),
    }
}

fn no_part(why: Missing) -> String {
    match why {
        Missing::Drawing => format!(
            "its built-in pads haven't been checked against a package drawing, so vcad can't say \
             that the part fits. Take them from the part's datasheet and {OWN_PADS}."
        ),
        Missing::InName(what) => format!(
            "the name leaves out {what}, so vcad can't tell which part it is. Use the full KiCad \
             name, or {OWN_PADS}."
        ),
        Missing::Unlike(what) => format!(
            "this is {what} in the built-in footprint. Take the pads from the part's datasheet \
             and {OWN_PADS}."
        ),
    }
}

/// Built-in footprints copied from the maker's own land pattern; the document
/// is named on each function in [`crate::footprint`]. Versions that KiCad's
/// library shows to be different parts are left out.
fn from_maker(base: &str, family: &str) -> bool {
    match family {
        "CP_Elec" | "SMD-Inductor" | "LGA-IMU" | "TI-DGX" | "PowerSON8" | "AMASS-LCB" => true,
        "TOLL" => !["HSOF-8-2", "HSOF-8-3"].iter().any(|v| base.contains(v)),
        "TO-277A" => !base.contains("TO-277B"),
        "Micro-Fit" => base.contains("43045") && !base.contains("-1MP") && !base.contains("SMD"),
        _ => false,
    }
}

fn same_pads(a: &[Pad], b: &[Pad]) -> bool {
    let copper: Vec<&Pad> = a.iter().filter(|p| p.pad_type != PadType::NPTH).collect();
    let near = |p: f64, q: f64| (p - q).abs() < 0.02;
    copper.len() == b.len()
        && copper.iter().all(|p| {
            let p = Land::new(p);
            b.iter().map(Land::new).any(|q| {
                p.num == q.num
                    && near(p.x, q.x)
                    && near(p.y, q.y)
                    && near(p.w, q.w)
                    && near(p.h, q.h)
                    && near(p.hole.unwrap_or(0.0), q.hole.unwrap_or(0.0))
            })
        })
}

/// A pad's outline as a box.
#[derive(Clone, Copy)]
struct Land<'a> {
    num: &'a str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    hole: Option<f64>,
}

impl<'a> Land<'a> {
    fn new(p: &'a Pad) -> Self {
        let (w, h) = match &p.shape {
            PadShape::Circle { diameter } => (*diameter, *diameter),
            PadShape::Rect { width, height }
            | PadShape::Oval { width, height }
            | PadShape::RoundRect { width, height, .. } => (*width, *height),
            PadShape::Custom { vertices } => vertices.iter().fold((0.0, 0.0), |(w, h), v| {
                (f64::max(w, 2.0 * v.x.abs()), f64::max(h, 2.0 * v.y.abs()))
            }),
        };
        let (sin, cos) = p.rotation.to_radians().sin_cos();
        Land {
            num: &p.number,
            x: p.position.x,
            y: p.position.y,
            w: (w * cos).abs() + (h * sin).abs(),
            h: (w * sin).abs() + (h * cos).abs(),
            hole: p.drill.as_ref().map(|d| match d.oval_height {
                Some(other) => d.diameter.min(other),
                None => d.diameter,
            }),
        }
    }

    /// A quarter turn counterclockwise.
    fn turned(self) -> Self {
        Land {
            x: 0.0 - self.y,
            y: self.x,
            w: self.h,
            h: self.w,
            ..self
        }
    }

    fn mirrored(self) -> Self {
        Land {
            y: 0.0 - self.y,
            ..self
        }
    }
}

enum Fit {
    Good,
    /// Fits, with this much of a foot on its pad in the worst case.
    Poor(f64),
    Bad(String),
}

fn fit(part: &Part, pads: &[Pad]) -> Fit {
    fit_lands(part, &pads.iter().map(Land::new).collect::<Vec<_>>())
}

fn bad(why: impl Into<String>) -> Fit {
    Fit::Bad(why.into())
}

fn fit_lands(part: &Part, lands: &[Land]) -> Fit {
    let middle = part.exposed_number();
    let is_middle = |l: &Land| part.exposed.is_some() && (l.num == middle || l.num == "EP");
    let leads = part.leads.iter().map(|l| &l.num);
    let nums: Vec<&String> = leads.chain(part.pins.iter().map(|p| &p.num)).collect();

    if let Some(n) = nums.iter().find(|n| !lands.iter().any(|l| l.num == **n)) {
        return bad(format!("there is no pad for pin {n}."));
    }
    let known = |l: &&Land| is_middle(l) || nums.iter().any(|n| *n == l.num);
    if let Some(l) = lands.iter().find(|l| !known(l)) {
        return bad(format!("pad {} belongs to no pin of the part.", l.num));
    }
    if part.exposed.is_some() && !lands.iter().any(|l| is_middle(l)) {
        return bad("the pad under the body is missing.");
    }
    for (i, a) in lands.iter().enumerate() {
        let touches = |b: &&Land| {
            a.num != b.num
                && (a.x - b.x).abs() < (a.w + b.w) / 2.0 - 1e-6
                && (a.y - b.y).abs() < (a.h + b.h) / 2.0 - 1e-6
        };
        if let Some(b) = lands[..i].iter().find(touches) {
            return bad(format!("pads {} and {} touch.", b.num, a.num));
        }
    }
    if part.pins.is_empty() {
        fit_feet(part, lands)
    } else {
        fit_pins(part, lands)
    }
}

/// A foot as a box: x range, y range.
fn foot_box(side: Side, along: f64, tip: f64, len: f64, width: f64) -> [f64; 4] {
    let across = [along - width / 2.0, along + width / 2.0];
    let out = match side {
        Side::Right | Side::Top => [tip - len, tip],
        Side::Left | Side::Bottom => [-tip, len - tip],
    };
    match side {
        Side::Left | Side::Right => [out[0], out[1], across[0], across[1]],
        Side::Bottom | Side::Top => [across[0], across[1], out[0], out[1]],
    }
}

fn fit_feet(part: &Part, lands: &[Land]) -> Fit {
    let mut least = 1.0_f64;
    for l in &part.leads {
        let mine = || lands.iter().filter(|p| p.num == l.num);
        if mine().any(|p| p.hole.is_some()) {
            return bad(format!(
                "pad {} is a hole, but the part has a flat lead there.",
                l.num
            ));
        }
        for tip in l.tip {
            for len in l.len {
                let b = foot_box(l.side, l.along, tip, len, l.width[1]);
                let share = |p: &Land| {
                    let x = b[1].min(p.x + p.w / 2.0) - b[0].max(p.x - p.w / 2.0);
                    let y = b[3].min(p.y + p.h / 2.0) - b[2].max(p.y - p.h / 2.0);
                    let (x, y) = (x.max(0.0) / (b[1] - b[0]), y.max(0.0) / (b[3] - b[2]));
                    match l.side {
                        Side::Left | Side::Right => (x, y),
                        Side::Bottom | Side::Top => (y, x),
                    }
                };
                let (long, wide) = mine()
                    .map(share)
                    .max_by(|a, b| a.0.min(a.1).total_cmp(&b.0.min(b.1)))
                    .unwrap_or_default();
                if long.min(wide) <= 0.0 {
                    return bad(format!("lead {} misses its pad.", l.num));
                }
                if long < COVER_LEN || wide < COVER_WIDTH {
                    return bad(format!("lead {} is only partly on its pad.", l.num));
                }
                least = least.min(long).min(wide);
                for p in lands.iter().filter(|p| p.num != l.num) {
                    let x = (b[0] - p.x).max(p.x - b[1]) - p.w / 2.0;
                    let y = (b[2] - p.y).max(p.y - b[3]) - p.h / 2.0;
                    if x.max(0.0).hypot(y.max(0.0)) < GAP {
                        return bad(format!("lead {} touches pad {} or nearly.", l.num, p.num));
                    }
                }
            }
        }
    }
    if least < COVER_NOTE {
        Fit::Poor(least)
    } else {
        Fit::Good
    }
}

fn fit_pins(part: &Part, lands: &[Land]) -> Fit {
    let mut pairs = Vec::new();
    for pin in &part.pins {
        for l in lands.iter().filter(|l| l.num == pin.num) {
            let Some(hole) = l.hole else {
                return bad(format!("pad {} has no hole.", l.num));
            };
            if hole < pin.across {
                return bad(format!(
                    "the hole of pad {} is {hole:.2} mm, and the pin measures up to {:.2} mm.",
                    l.num, pin.across
                ));
            }
            pairs.push((pin, l));
        }
    }
    // Where the origin is doesn't matter to a part that is put in by hand.
    let n = pairs.len() as f64;
    let mean = |f: &dyn Fn(&(&outline::Pin, &Land)) -> f64| pairs.iter().map(f).sum::<f64>() / n;
    let (px, py) = (mean(&|p| p.0.x), mean(&|p| p.0.y));
    let (lx, ly) = (mean(&|p| p.1.x), mean(&|p| p.1.y));
    // Nor does half a turn, as long as every pin finds its own hole.
    let lines_up = |sign: f64| {
        pairs.iter().all(|(p, l)| {
            let (dx, dy) = (l.x - lx - sign * (p.x - px), l.y - ly - sign * (p.y - py));
            dx.hypot(dy) < 0.05
        })
    };
    if lines_up(1.0) || lines_up(-1.0) {
        Fit::Good
    } else {
        bad("the pins and the holes are in different places.")
    }
}

/// `why`, or the turn or mirroring that explains it.
fn describe(part: &Part, pads: &[Pad], why: &str) -> String {
    let fits = |l: &[Land]| !matches!(fit_lands(part, l), Fit::Bad(_));
    let as_is: Vec<Land> = pads.iter().map(Land::new).collect();
    let mirrored: Vec<Land> = as_is.iter().map(|l| l.mirrored()).collect();
    for (mut lands, mirror) in [(as_is, false), (mirrored, true)] {
        for quarter in 0..4 {
            if fits(&lands) {
                return if mirror {
                    "its pads are mirrored: the pins would land on each other's pads.".into()
                } else {
                    format!(
                        "its pads are turned by {}° against KiCad's, so an assembler's machine \
                         would place the part turned.",
                        (4 - quarter) * 90
                    )
                };
            }
            lands.iter_mut().for_each(|l| *l = l.turned());
        }
    }
    why.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::footprint::resolve_footprint;
    use vcad_ir::Vec2;

    fn board(parts: &[(&str, &str, Vec<Pad>)]) -> Pcb {
        let mut pcb: Pcb = serde_json::from_value(serde_json::json!({
            "outline": {"vertices": [], "cutouts": [], "thickness": 1.6},
            "stackup": {"layers": []}, "footprints": [], "traces": [],
            "rules": {"defaultRules": {
                "name": "Default", "traceWidth": 0.25, "clearance": 0.2,
                "viaDiameter": 0.8, "viaDrill": 0.4
            }, "edgeClearance": 0.3, "holeToHole": 0.25, "minAnnularRing": 0.13, "minDrill": 0.2}
        }))
        .expect("a small board");
        for (reference, name, pads) in parts {
            pcb.footprints.push(Footprint {
                reference: reference.to_string(),
                value: String::new(),
                footprint_name: name.to_string(),
                position: Vec2::new(10.0, 20.0),
                rotation: 0.0,
                front: true,
                pads: pads.clone(),
                graphics: Vec::new(),
                model_3d: None,
                properties: [("padSource".to_string(), "generated".to_string())].into(),
            });
        }
        pcb
    }

    fn pads(name: &str, pins: u32) -> Vec<Pad> {
        resolve_footprint(name, pins).template.expect(name).pads
    }

    fn faults(name: &str, pads: Vec<Pad>) -> Vec<FootprintFault> {
        footprint_faults(&board(&[("U1", name, pads)]), BoardY::Up)
    }

    /// The names people use most, as vcad makes them today.
    const COMMON: &[(&str, u32)] = &[
        ("R_0402_1005Metric", 2),
        ("C_0603_1608Metric", 2),
        ("R_0805_2012Metric", 2),
        ("C_1206_3216Metric", 2),
        ("LED_0603_1608Metric", 2),
        ("R_2512_6332Metric", 2),
        ("0402", 2),
        ("D_SOD-123", 2),
        ("D_SOD-323", 2),
        ("D_SMA", 2),
        ("D_SMB", 2),
        ("SOT-23", 3),
        ("SOT-23-5", 5),
        ("SOT-23-6", 6),
        ("SOT-323_SC-70", 3),
        ("SOT-363_SC-70-6", 6),
        ("SOT-223-3_TabPin2", 4),
        ("TO-252-2", 3),
        ("SOIC-8_3.9x4.9mm_P1.27mm", 8),
        ("SOIC-14_3.9x8.7mm_P1.27mm", 14),
        ("SOIC-16_3.9x9.9mm_P1.27mm", 16),
        ("SOIC-16W_7.5x10.3mm_P1.27mm", 16),
        ("TSSOP-8_4.4x3mm_P0.65mm", 8),
        ("TSSOP-16_4.4x5mm_P0.65mm", 16),
        ("TSSOP-20_4.4x6.5mm_P0.65mm", 20),
        ("MSOP-8_3x3mm_P0.65mm", 8),
        ("MSOP-10_3x3mm_P0.5mm", 10),
        ("HTSSOP-16-1EP_4.4x5mm_P0.65mm_EP3x3mm", 17),
        ("QFN-16-1EP_3x3mm_P0.5mm_EP1.7x1.7mm", 17),
        ("QFN-20-1EP_4x4mm_P0.5mm_EP2.5x2.5mm", 21),
        ("QFN-24-1EP_4x4mm_P0.5mm_EP2.7x2.7mm", 25),
        ("QFN-32-1EP_5x5mm_P0.5mm_EP3.1x3.1mm", 33),
        ("QFN-48-1EP_7x7mm_P0.5mm_EP5.6x5.6mm", 49),
        ("QFN-56-1EP_7x7mm_P0.4mm_EP3.2x3.2mm", 57),
        ("DFN-8-1EP_3x3mm_P0.65mm_EP1.7x2.05mm", 9),
        ("LQFP-32_7x7mm_P0.8mm", 32),
        ("LQFP-48_7x7mm_P0.5mm", 48),
        ("LQFP-64_10x10mm_P0.5mm", 64),
        ("LQFP-100_14x14mm_P0.5mm", 100),
        ("DIP-8_W7.62mm", 8),
        ("DIP-28_W15.24mm", 28),
        ("PinHeader_1x04_P2.54mm_Vertical", 4),
        ("PinHeader_2x05_P2.54mm_Vertical", 10),
        ("PinHeader_2x05_P1.27mm_Vertical", 10),
        ("PinSocket_1x08_P2.54mm_Vertical", 8),
        ("Crystal_SMD_3225-4Pin_3.2x2.5mm", 4),
        ("Crystal_SMD_2016-4Pin_2.0x1.6mm", 4),
        ("Crystal_SMD_5032-2Pin_5.0x3.2mm", 2),
        ("CP_Radial_D10.0mm_P5.00mm", 2),
        ("CP_Elec_10x10.5", 2),
    ];

    #[test]
    fn todays_footprints_pass() {
        for (name, pins) in COMMON {
            assert_eq!(faults(name, pads(name, *pins)), [], "{name}");
        }
    }

    /// A mirror image is caught in every one of them, unless it is the same.
    #[test]
    fn mirrored_footprints_are_faults() {
        for (name, pins) in COMMON {
            let mut wrong = pads(name, *pins);
            flip_footprint_y(&mut wrong, &mut []);
            let found = faults(name, wrong);
            // Two ends, or one straight row of holes.
            let symmetric = *pins == 2 || name.contains("_1x");
            assert_eq!(found.len(), usize::from(!symmetric), "{name}: {found:?}");
            assert!(found.iter().all(|f| f.blocks), "{name}");
        }
    }

    #[test]
    fn a_board_with_y_down_is_read_with_y_down() {
        for (name, pins) in COMMON {
            let mut stored = pads(name, *pins);
            flip_footprint_y(&mut stored, &mut []);
            let pcb = board(&[("U1", name, stored)]);
            assert_eq!(footprint_faults(&pcb, BoardY::Down), [], "{name}");
        }
    }

    #[test]
    fn a_part_on_the_back_is_read_from_its_own_side() {
        let name = "SOT-23-5";
        let mut pcb = board(&[("U1", name, pads(name, 5))]);
        pcb.footprints[0].front = false;
        // Its copper is still on the front: not for this check.
        assert_eq!(footprint_faults(&pcb, BoardY::Up), []);
        for p in &mut pcb.footprints[0].pads {
            p.layers = vec![PcbLayer::BCu];
        }
        assert_eq!(footprint_faults(&pcb, BoardY::Up).len(), 1);
        flip_footprint_y(&mut pcb.footprints[0].pads, &mut []);
        assert_eq!(footprint_faults(&pcb, BoardY::Up), []);
    }

    /// The 2x5 header of an older vcad had its columns the wrong way up; the
    /// SOIC-8 beside it was right.
    #[test]
    fn an_old_board_names_only_the_header() {
        let header = "PinHeader_2x05_P2.54mm_Vertical";
        let mut old = pads(header, 10);
        flip_footprint_y(&mut old, &mut []);
        let soic = "SOIC-8_3.9x4.9mm_P1.27mm";
        let mut narrow = pads(soic, 8);
        for p in &mut narrow {
            p.position.x = 2.425 * p.position.x.signum();
            p.shape = PadShape::Rect {
                width: 1.55,
                height: 0.6,
            };
        }
        let pcb = board(&[("U1", soic, narrow), ("J1", header, old)]);
        let found = footprint_faults(&pcb, BoardY::Up);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].ref_, "J1");
        assert!(found[0].blocks);
        assert!(found[0].message.starts_with("J1 (PinHeader_2x05"));
        assert!(found[0].message.contains("mirrored"));
    }

    #[test]
    fn a_quarter_turn_is_named() {
        let mut old = pads("SOT-23", 3);
        for p in &mut old {
            p.position = Vec2::new(-p.position.y, p.position.x);
            if let PadShape::Rect { width, height } = &mut p.shape {
                std::mem::swap(width, height);
            }
        }
        let found = faults("SOT-23", old);
        assert!(found[0].blocks);
        assert!(found[0].message.contains("turned by 90°"), "{found:?}");
    }

    #[test]
    fn what_cannot_be_checked_stops() {
        for (name, pins, says) in [
            ("TO-220-3_Vertical", 3, "package drawing"),
            ("QFN-32_5x5mm_P0.5mm", 32, "middle pad"),
            ("LQFP-48", 48, "body size"),
            ("SOIC-20", 20, "body size"),
            ("DIP-28", 28, "between the rows"),
            (
                "PinHeader_1x04_P2.54mm_Vertical_SMD_Pin1Left",
                4,
                "surface-mounted",
            ),
            ("SOIC-8-N7_3.9x4.9mm_P1.27mm", 8, "package drawing"),
            ("Something_Odd", 7, "placeholders"),
        ] {
            let found = faults(name, pads(name, pins));
            assert_eq!(found.len(), 1, "{name}");
            assert!(found[0].blocks, "{name}");
            assert!(found[0].message.contains(says), "{}", found[0].message);
            assert!(found[0].message.contains("place_components"));
        }
    }

    #[test]
    fn a_smaller_pad_is_a_note_and_a_missing_one_a_fault() {
        let name = "R_0805_2012Metric";
        let mut small = pads(name, 2);
        for p in &mut small {
            p.position.x = 1.15 * p.position.x.signum();
            p.shape = PadShape::Rect {
                width: 1.1,
                height: 1.05,
            };
        }
        let found = faults(name, small.clone());
        assert_eq!(found.len(), 1);
        assert!(!found[0].blocks, "{found:?}");
        small.pop();
        assert!(faults(name, small)[0].blocks);
    }

    #[test]
    fn the_middle_pad_may_still_be_called_ep() {
        let name = "QFN-16-1EP_3x3mm_P0.5mm_EP1.7x1.7mm";
        let mut old = pads(name, 17);
        old.last_mut().unwrap().number = "EP".into();
        assert_eq!(faults(name, old.clone()), []);
        old.last_mut().unwrap().number = "18".into();
        assert!(faults(name, old)[0].message.contains("pad 18"));
    }

    #[test]
    fn only_built_in_pads_are_judged_and_parts_are_grouped() {
        let odd = pads("Something_Odd", 7);
        let parts: Vec<_> = ["U1", "U2", "U3"]
            .map(|r| (r, "Something_Odd", odd.clone()))
            .into();
        let mut pcb = board(&parts);
        let found = footprint_faults(&pcb, BoardY::Up);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].ref_, "U1, U2, U3");
        let json = serde_json::to_value(&found[0]).unwrap();
        assert_eq!(json["ref"], "U1, U2, U3");
        for f in &mut pcb.footprints {
            f.properties.insert("padSource".into(), "inline".into());
        }
        assert_eq!(footprint_faults(&pcb, BoardY::Up), []);
    }
}
