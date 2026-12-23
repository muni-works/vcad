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
use vcad_ir::Vec2;

/// What a [`FootprintFault`] says about the pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FaultKind {
    /// They don't fit the part.
    Wrong,
    /// Nobody has compared them with the part's drawing yet: they may be right.
    Unchecked,
    /// The part fits, with less copper under a lead than usual.
    Note,
    /// The pads agree with the drawing of a sister part; this part's own drawing
    /// wasn't at hand.
    Sister,
}

/// What there is to say about a part's pads. Parts that share a footprint and a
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
    /// Wrong, not checked yet, a note, or checked against a sister part.
    pub kind: FaultKind,
    /// `true` when the board must not be exported, `false` for a note.
    pub blocks: bool,
}

// The four limits below are vcad's own numbers, picked so that parts known to
// solder well pass and shifted, mirrored or missing pads don't. They come from no
// standard.

/// Least part of a foot's length and width that must lie on its pad.
const COVER_LEN: f64 = 0.6;
const COVER_WIDTH: f64 = 0.75;
/// At this or less the part still solders, but the pad is worth a note.
const COVER_NOTE: f64 = 0.85;
/// Least gap between a lead and another pin's pad, mm.
const GAP: f64 = 0.1;

/// Check the footprints of a board stored with `y`.
///
/// Built-in pads are compared with the part's drawing, except on a part marked as
/// on the back whose copper is still on the front. Of pads that were typed in only
/// the gaps between them are looked at: nothing is said about whether the part
/// fits. Pads from a library are not looked at.
pub fn footprint_faults(pcb: &Pcb, y: BoardY) -> Vec<FootprintFault> {
    let mut faults: Vec<(FootprintFault, Vec<&str>)> = Vec::new();
    for fp in &pcb.footprints {
        let found = match fp.properties.get("padSource").map(String::as_str) {
            Some("generated") => {
                pads_from_above(fp, y).and_then(|pads| check(&fp.footprint_name, &pads))
            }
            Some("inline") => tight_gap(&fp.pads).map(|why| (why, FaultKind::Wrong)),
            _ => None,
        };
        let Some((why, kind)) = found else {
            continue;
        };
        let message = match kind {
            FaultKind::Wrong => format!("wrong pads: {why}"),
            FaultKind::Unchecked => format!("not checked yet: {why}"),
            FaultKind::Note | FaultKind::Sister => why,
        };
        let same = (faults.iter_mut())
            .find(|(f, _)| f.footprint == fp.footprint_name && f.message == message);
        match same {
            Some((_, refs)) => refs.push(&fp.reference),
            None => faults.push((
                FootprintFault {
                    ref_: String::new(),
                    footprint: fp.footprint_name.clone(),
                    message,
                    kind,
                    blocks: matches!(kind, FaultKind::Wrong | FaultKind::Unchecked),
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

/// What there is to say about one part with built-in pads.
fn check(name: &str, pads: &[Pad]) -> Option<(String, FaultKind)> {
    let base = name.rsplit(':').next().unwrap_or(name);
    // A pad named "EP" is the one under the body.
    let count = pads.len() as u32;
    let Some((template, _, family)) = built_in(base, count) else {
        return Some((
            format!(
                "vcad doesn't know this footprint, and its pads are only placeholders. Use a \
                 footprint vcad knows (list_footprints shows them), or {OWN_PADS}."
            ),
            FaultKind::Unchecked,
        ));
    };
    let part = match outline::part(base, family, count) {
        Ok(part) => part,
        Err(_) if from_maker(base, family) => {
            if !same_pads(&template.pads, pads) {
                return Some((
                    "its pads differ from the maker's land pattern, as on boards made with an \
                     older vcad. Place the part again with place_components."
                        .into(),
                    FaultKind::Wrong,
                ));
            }
            // See `outline::part` for the sheets.
            return (family == "Micro-Fit").then(|| {
                (
                    "checked against a sister part, not against this part's own drawing. Compare \
                     its pads with Molex's drawing before ordering."
                        .into(),
                    FaultKind::Sister,
                )
            });
        }
        Err(why) => {
            let (mut text, kind) = no_part(why);
            if family == "USB-C" {
                text += " Or use the one USB-C receptacle vcad has a drawing for, GCT's USB4105: \
                         USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal.";
            }
            return Some((text, kind));
        }
    };
    match fit(&part, pads) {
        Fit::Good => None,
        Fit::Poor(cover) => Some((
            format!(
                "the part fits and can be soldered. At the least favourable size its package \
                 drawing allows, only {:.0} % of a lead's foot is on its pad.",
                cover * 100.0
            ),
            FaultKind::Note,
        )),
        Fit::Bad(why) => Some((
            format!(
                "{} Boards made with an older vcad can have such pads: place the part again \
                 with place_components, or {OWN_PADS}.",
                describe(&part, pads, &why)
            ),
            FaultKind::Wrong,
        )),
    }
}

fn no_part(why: Missing) -> (String, FaultKind) {
    let kind = match why {
        Missing::Unlike(_) | Missing::Numbers(_) => FaultKind::Wrong,
        Missing::Drawing | Missing::InName(_) | Missing::Polarity => FaultKind::Unchecked,
    };
    let text = match why {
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
        Missing::Numbers(how) => format!(
            "its built-in pads are numbered {how}, not as in the datasheet and in KiCad. A pin can \
             end up on another pin's pad. Take the pads with their numbers from the part's \
             datasheet and {OWN_PADS}."
        ),
        Missing::Polarity => format!(
            "the maker's drawing doesn't say which pad is + and which is −, so vcad can't either. \
             Look at the marks on the part and {OWN_PADS}."
        ),
    };
    (text, kind)
}

/// Two typed-in pads of different pins that are closer than [`GAP`]. Pads joined
/// by their net may touch.
fn tight_gap(pads: &[Pad]) -> Option<String> {
    let copper: Vec<(&Pad, Outline)> = (pads.iter())
        .filter(|p| p.pad_type == PadType::THT || p.layers.iter().any(|l| l.is_copper()))
        .filter(|p| p.pad_type != PadType::NPTH)
        .map(|p| (p, Outline::new(p)))
        .collect();
    let mut least: Option<(f64, &str, &str)> = None;
    for (i, (a, shape_a)) in copper.iter().enumerate() {
        for (b, shape_b) in &copper[..i] {
            let joined = a.number == b.number || (a.net.is_some() && a.net == b.net);
            let through = a.pad_type == PadType::THT || b.pad_type == PadType::THT;
            let same_side =
                through || (a.layers.iter()).any(|l| l.is_copper() && b.layers.contains(l));
            if joined || !same_side {
                continue;
            }
            let gap = shape_a.gap(shape_b);
            if gap < GAP - 1e-6 && least.is_none_or(|(g, ..)| gap < g) {
                least = Some((gap, &b.number, &a.number));
            }
        }
    }
    let (gap, a, b) = least?;
    let how = if gap <= 1e-6 {
        "touch".to_string()
    } else {
        format!("are only {gap:.3} mm apart")
    };
    Some(format!(
        "pads {a} and {b} {how}. vcad wants at least {GAP} mm between the pads of two pins (its own \
         limit, not a standard's). Correct the part's `pads` in update_schematic and run \
         place_components again."
    ))
}

/// A pad's true outline: everything within `round` of a point, a line or a
/// polygon.
struct Outline {
    points: Vec<Vec2>,
    round: f64,
}

impl Outline {
    fn new(p: &Pad) -> Self {
        let corners = |w: f64, h: f64| {
            let (x, y) = (w.max(0.0) / 2.0, h.max(0.0) / 2.0);
            vec![
                Vec2::new(-x, -y),
                Vec2::new(x, -y),
                Vec2::new(x, y),
                Vec2::new(-x, y),
            ]
        };
        let (mut points, round) = match &p.shape {
            PadShape::Circle { diameter } => (vec![Vec2::new(0.0, 0.0)], diameter / 2.0),
            PadShape::Rect { width, height } => (corners(*width, *height), 0.0),
            PadShape::Oval { width, height } => {
                let r = width.min(*height) / 2.0;
                (corners(width - 2.0 * r, height - 2.0 * r), r)
            }
            PadShape::RoundRect {
                width,
                height,
                corner_ratio,
            } => {
                let r = width.min(*height) * corner_ratio.clamp(0.0, 0.5);
                (corners(width - 2.0 * r, height - 2.0 * r), r)
            }
            PadShape::Custom { vertices } => (vertices.clone(), 0.0),
        };
        let (sin, cos) = p.rotation.to_radians().sin_cos();
        for v in &mut points {
            *v = Vec2::new(
                p.position.x + v.x * cos - v.y * sin,
                p.position.y + v.x * sin + v.y * cos,
            );
        }
        Outline { points, round }
    }

    fn sides(&self) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
        let n = self.points.len();
        (0..n).map(move |i| (self.points[i], self.points[(i + 1) % n]))
    }

    fn contains(&self, p: Vec2) -> bool {
        let crossed = self.sides().filter(|(a, b)| {
            (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x)
        });
        crossed.count() % 2 == 1
    }

    /// Distance between two outlines, 0 where they touch or overlap.
    fn gap(&self, other: &Outline) -> f64 {
        let inside = |a: &Outline, b: &Outline| b.points.first().is_some_and(|p| a.contains(*p));
        if inside(self, other) || inside(other, self) {
            return 0.0;
        }
        let pairs = self
            .sides()
            .flat_map(|a| other.sides().map(move |b| side_gap(a, b)));
        (pairs.fold(f64::INFINITY, f64::min) - self.round - other.round).max(0.0)
    }
}

/// Distance between two straight lines from end to end.
fn side_gap(a: (Vec2, Vec2), b: (Vec2, Vec2)) -> f64 {
    let turn = |p: Vec2, q: Vec2, r: Vec2| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    let split = |l: (Vec2, Vec2), m: (Vec2, Vec2)| turn(l.0, l.1, m.0) * turn(l.0, l.1, m.1) < 0.0;
    if split(a, b) && split(b, a) {
        return 0.0;
    }
    let to = |p: Vec2, l: (Vec2, Vec2)| {
        let (dx, dy) = (l.1.x - l.0.x, l.1.y - l.0.y);
        let long = dx * dx + dy * dy;
        let t = if long > 0.0 {
            (((p.x - l.0.x) * dx + (p.y - l.0.y) * dy) / long).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (p.x - l.0.x - t * dx).hypot(p.y - l.0.y - t * dy)
    };
    to(a.0, b).min(to(a.1, b)).min(to(b.0, a)).min(to(b.1, a))
}

/// Built-in footprints copied from the maker's own land pattern; the document
/// is named on each function in [`crate::footprint`]. Versions that KiCad's
/// library shows to be different parts are left out.
fn from_maker(base: &str, family: &str) -> bool {
    match family {
        // Nichicon's own pads are 0.1 mm further in than the ones here.
        "CP_Elec" => base != "CP_Elec_6.3x5.4_Nichicon",
        "SMD-Inductor" | "LGA-IMU" | "TI-DGX" | "USB4105" => true,
        "TOLL" => !["HSOF-8-2", "HSOF-8-3"].iter().any(|v| base.contains(v)),
        // 43045-xx00…02 lie flat, 43045-xx12…14 stand up; both have holes. The
        // other versions have clips, lugs or surface-mounted leads.
        "Micro-Fit" => outline::micro_fit(base).is_some_and(|(pins, version)| {
            let way = match version {
                "00" | "01" | "02" => "Horizontal",
                "12" | "13" | "14" => "Vertical",
                _ => return false,
            };
            let other = ["Horizontal", "Vertical"]
                .iter()
                .any(|w| *w != way && base.contains(w));
            let size = format!("_2x{:02}_", pins / 2);
            !other && !base.contains("-1MP") && base.contains(&size)
        }),
        _ => false,
    }
}

fn same_pads(a: &[Pad], b: &[Pad]) -> bool {
    let copper: Vec<&Pad> = a.iter().filter(|p| p.pad_type != PadType::NPTH).collect();
    let near = |p: f64, q: f64| (p - q).abs() < 0.02;
    let slot = |p: &Pad| p.drill.as_ref().and_then(|d| d.oval_height).unwrap_or(0.0);
    copper.len() == b.len()
        && copper.iter().all(|a| {
            let p = Land::new(a);
            b.iter().any(|b| {
                let q = Land::new(b);
                near(slot(a), slot(b))
                    && p.num == q.num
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
    if part.exposed.is_some() && !lands.iter().any(is_middle) {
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
    // On the limit counts too, whichever way it is rounded.
    if least < COVER_NOTE + 1e-6 {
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
        ("LED_0402_1005Metric", 2),
        ("WSON-6-1EP_2x2mm_P0.65mm_EP1x1.6mm_ThermalVias", 7),
        ("JST_PH_B4B-PH-K_1x04_P2.00mm_Vertical", 4),
        ("JST_PH_S2B-PH-K-S_1x02_P2.00mm_Horizontal", 2),
        ("JST_XH_B2B-XH-A_1x02_P2.50mm_Vertical", 2),
        ("JST_XH_B20B-XH-A_1x20_P2.50mm_Vertical", 20),
        ("JST_XH_S5B-XH-A_1x05_P2.50mm_Horizontal", 5),
        ("JST_XH_S5B-XH-A-1_1x05_P2.50mm_Horizontal", 5),
        (
            "USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal",
            17,
        ),
        ("CP_Radial_D10.0mm_P5.00mm", 2),
        ("LED_0603_1608Metric", 2),
        ("LED_0805_2012Metric", 2),
        ("LED_1206_3216Metric", 2),
        ("L_0402_1005Metric", 2),
        ("L_0603_1608Metric", 2),
        ("L_0805_2012Metric", 2),
        ("FB_0603_1608Metric", 2),
        ("Fuse_0603_1608Metric", 2),
        ("Fuse_1206_3216Metric", 2),
        ("LED_0603_1608Metric_Pad1.05x0.95mm_HandSolder", 2),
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

    /// Those of them with a note, and how much of a foot is on its pad at worst.
    /// The WSON's pads end 0.2 before its middle pad, where KiCad's end too. TI's
    /// smallest body with the longest terminal reaches 0.05 of 0.30 further in.
    /// Taiyo Yuden's 0603 varies by 0.3 in length and has terminals up to 0.5: 0.075
    /// of that can lie off the pad. KiCad's pad is 0.05 shorter still.
    const NOTED: &[(&str, &str)] = &[
        ("WSON-6-1EP_2x2mm_P0.65mm_EP1x1.6mm_ThermalVias", "83 %"),
        ("L_0603_1608Metric", "85 %"),
        ("FB_0603_1608Metric", "85 %"),
    ];

    /// Nothing to say, or the one expected note.
    fn passes(name: &str, found: &[FootprintFault]) {
        let note = NOTED.iter().find(|(n, _)| *n == name);
        assert_eq!(found.len(), usize::from(note.is_some()), "{found:?}");
        for (f, (_, share)) in found.iter().zip(note) {
            assert_eq!(f.kind, FaultKind::Note, "{name}");
            assert!(!f.blocks && f.message.contains(share), "{}", f.message);
        }
    }

    #[test]
    fn todays_footprints_pass() {
        for (name, pins) in COMMON {
            passes(name, &faults(name, pads(name, *pins)));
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
            if symmetric {
                passes(name, &found);
            } else {
                assert_eq!(found.len(), 1, "{name}: {found:?}");
                assert!(found[0].blocks, "{name}");
            }
        }
    }

    #[test]
    fn a_board_with_y_down_is_read_with_y_down() {
        for (name, pins) in COMMON {
            let mut stored = pads(name, *pins);
            flip_footprint_y(&mut stored, &mut []);
            let pcb = board(&[("U1", name, stored)]);
            passes(name, &footprint_faults(&pcb, BoardY::Down));
        }
    }

    #[test]
    fn micro_fit_passes_with_a_word_about_its_sister_part() {
        for name in [
            "Molex_Micro-Fit_3.0_43045-0600_2x03_P3.00mm_Horizontal",
            "Molex_Micro-Fit_3.0_43045-0612_2x03_P3.00mm_Vertical",
        ] {
            let found = faults(name, pads(name, 6));
            assert_eq!(found.len(), 1, "{name}");
            assert_eq!(found[0].kind, FaultKind::Sister);
            assert!(!found[0].blocks);
            assert!(found[0].message.contains("checked against a sister part"));
            let json = serde_json::to_value(&found[0]).unwrap();
            assert_eq!(json["kind"], "sister");
            let mut mirrored = pads(name, 6);
            flip_footprint_y(&mut mirrored, &mut []);
            assert_eq!(faults(name, mirrored)[0].kind, FaultKind::Wrong);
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
        assert!(found[0]
            .message
            .contains("wrong pads: its pads are mirrored"));
        assert_eq!(found[0].kind, FaultKind::Wrong);
    }

    /// Typed-in pads: only the gap between two pins is judged, along the pads'
    /// real outlines.
    #[test]
    fn typed_in_pads_must_keep_apart() {
        let pad = |number: &str, x: f64, y: f64, rotation: f64, shape: PadShape| Pad {
            number: number.into(),
            pad_type: PadType::SMD,
            shape,
            position: Vec2::new(x, y),
            rotation,
            drill: None,
            net: None,
            layers: vec![PcbLayer::FCu],
        };
        let rect = |w: f64, h: f64| PadShape::Rect {
            width: w,
            height: h,
        };
        let judge = |pads: Vec<Pad>| {
            let mut pcb = board(&[("U1", "Own", pads)]);
            let from = &mut pcb.footprints[0].properties;
            from.insert("padSource".into(), "inline".into());
            footprint_faults(&pcb, BoardY::Up)
        };
        let two = |gap: f64| {
            let b = pad("2", 1.0 + gap, 0.0, 0.0, rect(1.0, 1.0));
            vec![pad("1", 0.0, 0.0, 0.0, rect(1.0, 1.0)), b]
        };
        assert_eq!(judge(two(0.1)), []);
        let found = judge(two(0.06));
        assert_eq!(found.len(), 1);
        assert!(found[0].blocks && found[0].kind == FaultKind::Wrong);
        assert!(found[0]
            .message
            .contains("wrong pads: pads 1 and 2 are only 0.060 mm apart"));
        assert!(judge(two(-0.5))[0].message.contains("pads 1 and 2 touch"));

        // The same number, the same net or the other side: no gap needed.
        let mut same = two(0.0);
        same[1].number = "1".into();
        assert_eq!(judge(same), []);
        let mut joined = two(0.0);
        joined.iter_mut().for_each(|p| p.net = Some("GND".into()));
        assert_eq!(judge(joined), []);
        let mut apart = two(0.0);
        apart[1].layers = vec![PcbLayer::BCu];
        assert_eq!(judge(apart.clone()), []);
        apart[1].pad_type = PadType::THT;
        assert_eq!(judge(apart).len(), 1);

        // Boxes around these would touch; the pads themselves don't.
        let circles = |d: f64| {
            let c = |n: &str, at: f64| pad(n, at, at, 0.0, PadShape::Circle { diameter: 1.0 });
            vec![c("1", 0.0), c("2", d)]
        };
        assert_eq!(judge(circles(0.8)), []);
        assert_eq!(judge(circles(0.75)).len(), 1);
        let turned = |x: f64| {
            vec![
                pad("1", 0.0, 0.0, 45.0, rect(3.0, 0.3)),
                pad("2", x, 0.0, 45.0, rect(3.0, 0.3)),
            ]
        };
        assert_eq!(judge(turned(0.6)), []);
        assert_eq!(judge(turned(0.5)).len(), 1);
        // All of its copper is right of its position.
        let wedge = PadShape::Custom {
            vertices: vec![
                Vec2::new(0.0, -0.5),
                Vec2::new(4.0, -0.5),
                Vec2::new(4.0, 0.5),
                Vec2::new(0.0, 0.5),
            ],
        };
        let beside = |x: f64| {
            vec![
                pad("1", 0.0, 0.0, 0.0, wedge.clone()),
                pad("2", x, 0.0, 0.0, rect(1.0, 1.0)),
            ]
        };
        assert_eq!(judge(beside(-1.0)), []);
        assert!(judge(beside(2.0))[0].message.contains("touch"));
    }

    #[test]
    fn a_slot_made_round_is_a_fault() {
        let name = "USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal";
        let mut round = pads(name, 17);
        for p in round.iter_mut().filter(|p| p.number == "SH") {
            p.drill.as_mut().unwrap().oval_height = None;
        }
        assert!(faults(name, round)[0].blocks);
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
            ("LED_0201_0603Metric", 2, "package drawing"),
            (
                "LED_1206_3216Metric_ReverseMount_Hole1.8x2.4mm",
                2,
                "drawing",
            ),
            ("L_1206_3216Metric", 2, "package drawing"),
            ("Fuse_0805_2012Metric", 2, "package drawing"),
            ("D_0603_1608Metric", 2, "package drawing"),
            (
                "WDFN-8-1EP_2x2.2mm_P0.5mm_EP0.80x0.54",
                9,
                "package drawing",
            ),
            ("USON-10_2.5x1.0mm_P0.5mm", 10, "package drawing"),
            ("WSON-12-1EP_3x2mm_P0.5mm_EP1x2.65", 13, "package drawing"),
            ("WSON-10-1EP_4x3mm_P0.5mm_EP2.2x2mm", 11, "package drawing"),
            ("VSON-8_3.3x3.3mm_P0.65mm_NexFET", 8, "package drawing"),
            ("CP_Radial_D10.0mm_P5.00mm_P7.50mm", 2, "package drawing"),
            ("CP_Elec_6.3x5.4_Nichicon", 2, "package drawing"),
            ("USB-C", 24, "GCT_USB4105-xx-A_16P"),
            ("USB_C_Receptacle_HRO_TYPE-C-31-M-12", 16, "GCT's USB4105"),
            ("JST_PH_4", 4, "maker's part number"),
            ("JST_XH_4", 4, "maker's part number"),
            (
                "JST_PH_S2B-PH-SM4-TB_1x02-1MP_P2.00mm_Horizontal",
                2,
                "surface-mounted",
            ),
            (
                "JST_PH_B4B-PH-K_1x05_P2.00mm_Vertical",
                5,
                "package drawing",
            ),
            (
                "JST_XH_B4B-XH-AM_1x04_P2.50mm_Vertical",
                4,
                "package drawing",
            ),
            (
                "JST_XH_S16B-XH-A-1_1x16_P2.50mm_Horizontal",
                16,
                "package drawing",
            ),
            (
                "Infineon_PG-TDSON-8",
                3,
                "numbered 1 gate, 2 source, 3 drain",
            ),
            (
                "Infineon_PG-TSDSON-8",
                3,
                "numbered 1 gate, 2 source, 3 drain",
            ),
            ("TO-277A", 2, "numbered 1 cathode, 2 anode"),
            ("AMASS_LCB30PB-M", 2, "which pad is +"),
            (
                "Molex_Micro-Fit_3.0_43045-0615_2x03_P3.00mm_Vertical",
                6,
                "surface-mounted",
            ),
            (
                "Molex_Micro-Fit_3.0_43045-0612_2x03_P3.00mm_Horizontal",
                6,
                "package drawing",
            ),
            (
                "Molex_Micro-Fit_3.0_43045-0612_2x02_P3.00mm_Vertical",
                4,
                "package drawing",
            ),
        ] {
            let found = faults(name, pads(name, pins));
            assert_eq!(found.len(), 1, "{name}");
            assert!(found[0].blocks, "{name}");
            let (kind, start) = match says {
                "surface-mounted" => (FaultKind::Wrong, "wrong pads: "),
                _ if says.starts_with("numbered") => (FaultKind::Wrong, "wrong pads: "),
                _ => (FaultKind::Unchecked, "not checked yet: "),
            };
            assert_eq!(found[0].kind, kind, "{name}");
            let after = found[0].message.split_once("): ").unwrap().1;
            assert!(after.starts_with(start), "{}", found[0].message);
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
        assert_eq!(found[0].kind, FaultKind::Note);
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
        assert_eq!(json["kind"], "unchecked");
        for f in &mut pcb.footprints {
            f.properties.insert("padSource".into(), "inline".into());
        }
        assert_eq!(footprint_faults(&pcb, BoardY::Up), []);
    }
}
