//! Where a real part's leads sit, from its package drawing.
//!
//! One entry per package: the footprint generator takes its pads from it, and
//! the export check compares a board's stored pads with it. Lengths are in mm,
//! y points up, seen from above, at KiCad's zero angle.
//!
//! The numbers are the limits of makers' package drawings, most of which cite a
//! JEDEC outline; the source is next to each entry. A package without a drawing
//! here has no entry, and [`part`] says so.

use vcad_ir::ecad::{DrillSpec, Pad, PadShape, PadType, PcbLayer};
use vcad_ir::Vec2;

/// The direction a lead points, seen from the middle of the part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Bottom,
    Right,
    Top,
}

/// Smallest and largest size a drawing allows.
type Range = [f64; 2];

/// Lead tip to lead tip (or body edge to edge), length and width of the
/// soldered foot.
#[derive(Debug, Clone, Copy)]
struct Foot {
    span: Range,
    len: Range,
    width: Range,
}

const fn foot(span: Range, len: Range, width: Range) -> Foot {
    Foot { span, len, width }
}

/// One lead with a foot on the board's surface.
#[derive(Debug, Clone)]
pub(crate) struct Lead {
    pub num: String,
    pub side: Side,
    /// Offset along the row.
    pub along: f64,
    /// Distance from the origin to the lead's outer end.
    pub tip: Range,
    pub len: Range,
    pub width: Range,
}

/// One pin that goes through the board.
#[derive(Debug, Clone)]
pub(crate) struct Pin {
    pub num: String,
    pub x: f64,
    pub y: f64,
    /// Largest size across the pin, corner to corner on a square one.
    pub across: f64,
    drill: f64,
    pad: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    GullWing,
    NoLead,
    Chip,
    Crystal,
}

/// A part as its drawing describes it.
#[derive(Debug, Clone)]
pub(crate) struct Part {
    pub leads: Vec<Lead>,
    pub pins: Vec<Pin>,
    /// Width and height of the pad under the body.
    pub exposed: Option<(f64, f64)>,
    /// The body's left, bottom, right and top edge, where it isn't centred.
    pub body: Option<(f64, f64, f64, f64)>,
    kind: Kind,
    /// How close to the axis the pads of a quad part may come before they meet
    /// the next side's.
    corner: f64,
}

/// Why there is no [`Part`] for a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    /// No package drawing has been compared for this package.
    Drawing,
    /// The name fits several packages; this is what it leaves out.
    InName(&'static str),
    /// vcad's built-in pads are of another kind than the part's.
    Unlike(&'static str),
    /// vcad numbers the pads another way than the datasheet and KiCad; this is how.
    Numbers(&'static str),
    /// The drawing doesn't say which pad is + and which is −.
    Polarity,
}

// ---------------------------------------------------------------------------
// Drawings
// ---------------------------------------------------------------------------

/// Body width, pitch and foot of the packages with leads on two sides.
const TWO_ROWS: &[(&str, f64, f64, Foot)] = &[
    // TI D0008A 4214825/C and D0014A 4220718/A, MS-012.
    (
        "SOIC",
        3.9,
        1.27,
        foot([5.80, 6.20], [0.40, 1.27], [0.31, 0.51]),
    ),
    // TI DW0016A 4220721/A, MS-013.
    (
        "SOIC",
        7.5,
        1.27,
        foot([9.97, 10.63], [0.40, 1.27], [0.31, 0.51]),
    ),
    // Winbond W25Q32JV rev G §10.2; KiCad has it as 5.23 and as 5.3.
    (
        "SOIC",
        5.23,
        1.27,
        foot([7.7, 8.1], [0.50, 0.80], [0.35, 0.48]),
    ),
    (
        "SOIC",
        5.3,
        1.27,
        foot([7.7, 8.1], [0.50, 0.80], [0.35, 0.48]),
    ),
    // TI PW0008A 4221848/A and PW0016A 4220204/B, MO-153.
    (
        "TSSOP",
        4.4,
        0.65,
        foot([6.2, 6.6], [0.45, 0.75], [0.17, 0.30]),
    ),
    // TI DGV 4073251/E.
    (
        "TSSOP",
        4.4,
        0.4,
        foot([6.2, 6.6], [0.50, 0.75], [0.13, 0.23]),
    ),
    // TI DGG0048A 4214859/B, MO-153.
    (
        "TSSOP",
        6.1,
        0.5,
        foot([7.9, 8.3], [0.50, 0.75], [0.17, 0.27]),
    ),
    // TI DGK0008A 4214862/A, MO-187.
    (
        "MSOP",
        3.0,
        0.65,
        foot([4.75, 5.05], [0.4, 0.7], [0.25, 0.38]),
    ),
    // TI DGS0010A 4221984/A, MO-187.
    (
        "MSOP",
        3.0,
        0.5,
        foot([4.75, 5.05], [0.4, 0.7], [0.17, 0.27]),
    ),
    // TI DCU0008A 4225266/A, MO-187 CA.
    (
        "MSOP",
        2.3,
        0.5,
        foot([3.0, 3.2], [0.20, 0.35], [0.17, 0.25]),
    ),
    // TI DB0014A 4220762/A, MO-150.
    (
        "SSOP",
        5.3,
        0.65,
        foot([7.4, 8.2], [0.55, 0.95], [0.22, 0.38]),
    ),
    // TI DBQ0016A 4214846/A, MO-137.
    (
        "QSOP",
        3.9,
        0.635,
        foot([5.80, 6.19], [0.41, 0.88], [0.21, 0.30]),
    ),
];

/// Foot width by pitch of LQFP and TQFP: ST DS9773 rev 5 tables 60 and 61,
/// DocID14733 rev 13 table 51, TI PM0064A 4215162/A (MS-026), PDT 4087726/A.
/// All of them measure 2.0 ± 0.2 more than the body and have 0.45–0.75 feet.
const QFP_WIDTH: &[(f64, Range)] = &[
    (0.8, [0.30, 0.45]),
    (0.65, [0.22, 0.38]),
    (0.5, [0.17, 0.27]),
    (0.4, [0.13, 0.23]),
];

/// Pitch, terminal length and width of QFN. 0.8: Renesas L12.4x4 and L16.5x5C.
/// 0.65: Microchip C04-259A and C04-257A. 0.5: C04-14021A (MO-220), ATmega328P
/// PN (MO-220), TI RGT0016C. 0.4: RP2040 fig. 167, C04-047.
const QFN: &[(f64, Range, Range)] = &[
    (0.8, [0.35, 0.70], [0.23, 0.35]),
    (0.65, [0.30, 0.65], [0.25, 0.35]),
    (0.5, [0.30, 0.50], [0.18, 0.30]),
    (0.4, [0.30, 0.50], [0.13, 0.25]),
];

/// The same for parts with terminals on two sides, where they differ. 1.27:
/// Winbond W25Q32JV rev G §10.4 and §10.5, Microchip C04-210B. 0.65: TI
/// DRV0006A 4222173/D, Microchip C04-254A.
const DFN: &[(f64, Range, Range)] = &[
    (1.27, [0.45, 0.70], [0.35, 0.48]),
    (0.65, [0.20, 0.55], [0.25, 0.35]),
];

/// Resistors and capacitors: Yageo RC_L (2015) table 1, terminal length on the
/// underside.
const CHIPS: &[(&str, Foot)] = &[
    ("0201", foot([0.57, 0.63], [0.10, 0.20], [0.27, 0.33])),
    ("0402", foot([0.95, 1.05], [0.15, 0.35], [0.45, 0.55])),
    ("0603", foot([1.50, 1.70], [0.10, 0.40], [0.70, 0.90])),
    ("0805", foot([1.90, 2.10], [0.15, 0.55], [1.15, 1.35])),
    ("1206", foot([3.00, 3.20], [0.20, 0.60], [1.50, 1.70])),
    ("1210", foot([3.00, 3.20], [0.30, 0.70], [2.45, 2.75])),
    ("2010", foot([4.90, 5.10], [0.30, 0.70], [2.35, 2.65])),
    ("2512", foot([6.25, 6.45], [0.30, 0.70], [2.95, 3.25])),
];

/// Chip LEDs: Kingbright APHHS1005SURCK rev V.18A, APT1608SURCK V.22A,
/// APT2012SURCK V.21A, APT3216SURCK V.16A. Lite-On's 0603 and 0805 have
/// terminals 0.1 longer, which is included. The 0402's terminal is given as
/// 0.4 ± 0.1; at 0.5 the two would meet, so it counts up to 0.4 here, which also
/// keeps Kingbright's own gap of 0.2 between the pads.
const LEDS: &[(&str, Foot)] = &[
    ("0402", foot([0.90, 1.10], [0.30, 0.40], [0.40, 0.60])),
    ("0603", foot([1.50, 1.70], [0.20, 0.50], [0.70, 0.90])),
    ("0805", foot([1.90, 2.10], [0.30, 0.60], [1.15, 1.35])),
    ("1206", foot([3.00, 3.40], [0.30, 0.70], [1.40, 1.80])),
];

/// Chip inductors and ferrite beads: Taiyo Yuden HK and BK series; Bourns
/// CV201210 lies within. Larger ones differ too much between makers.
const INDUCTORS: &[(&str, Foot)] = &[
    ("0201", foot([0.57, 0.63], [0.10, 0.20], [0.27, 0.33])),
    ("0402", foot([0.95, 1.05], [0.15, 0.35], [0.45, 0.55])),
    ("0603", foot([1.45, 1.75], [0.10, 0.50], [0.65, 0.95])),
    ("0805", foot([1.90, 2.30], [0.20, 0.80], [1.05, 1.45])),
];

/// Chip fuses. 0603: Littelfuse 438 (2009) and 467 (2008-02-13). 1206:
/// Littelfuse 466 (2015-05-18), Bourns SF-1206F.
const FUSES: &[(&str, Foot)] = &[
    ("0603", foot([1.39, 1.73], [0.15, 0.58], [0.69, 1.00])),
    ("1206", foot([3.00, 3.30], [0.20, 0.80], [1.40, 1.65])),
];

/// Diodes Incorporated package drawings: SOD123 and SOD323 (2017-03-16),
/// SOD123F, SOD523, SMA (2017-03-14), SMB, SMC.
const DIODES: &[(&str, Foot)] = &[
    ("SOD-123", foot([3.55, 3.85], [0.25, 0.40], [0.52, 0.62])),
    ("SOD-123F", foot([3.30, 3.70], [0.35, 0.85], [0.80, 1.05])),
    ("SOD-323", foot([2.30, 2.70], [0.20, 0.40], [0.25, 0.35])),
    ("SOD-523", foot([1.55, 1.65], [0.10, 0.30], [0.26, 0.34])),
    ("SMA", foot([4.80, 5.59], [0.76, 1.52], [1.27, 1.63])),
    ("SMB", foot([5.00, 5.59], [0.76, 1.52], [1.96, 2.21])),
    ("SMC", foot([7.75, 8.13], [0.76, 1.52], [2.75, 3.18])),
];

/// Four-pad crystals: size code, body, terminal (long × short) and the gaps
/// between terminals. Abracon ABM8, ABM10, ABM11, ABM12.
#[allow(clippy::type_complexity)]
const CRYSTALS: &[(&str, (f64, f64), (f64, f64), (f64, f64))] = &[
    ("3225", (3.2, 2.5), (0.9, 0.8), (1.2, 0.7)),
    ("2520", (2.5, 2.0), (0.7, 0.6), (0.95, 0.65)),
    ("2016", (2.0, 1.6), (0.6, 0.5), (0.7, 0.5)),
    ("1612", (1.6, 1.2), (0.5, 0.4), (0.5, 0.3)),
];

/// Radial electrolytics: can, pin pitch, wire. Nichicon UVR.
const RADIAL: &[(f64, f64, f64)] = &[
    (6.3, 2.5, 0.5),
    (8.0, 3.5, 0.6),
    (10.0, 5.0, 0.6),
    (12.5, 5.0, 0.6),
    (16.0, 7.5, 0.8),
    (18.0, 7.5, 0.8),
];

/// A DIP lead across its corners: 0.558 × 0.355 (Renesas E8.3, MS-001).
const DIP_LEAD: f64 = 0.67;
/// A 2.54 mm header's post, 0.64 ± 0.05 square (Molex SD-87898-001).
const POST_254: f64 = 0.976;
/// A 2.54 mm socket's tail, 0.41 × 0.79 (Samtec SSW).
const TAIL_254: f64 = 0.89;
/// A 1.27 mm header's post, 0.41 square (Samtec FTSH) or 0.51 round (TMS).
const POST_127: f64 = 0.58;

/// A single-row JST header with holes, and the pin counts it is made with.
struct Jst {
    /// Maker's part number around the pin count, as in `B4B-PH-K`.
    number: (&'static str, &'static str),
    way: &'static str,
    pins: fn(u32) -> bool,
    pitch: f64,
    /// The square post's corner to corner.
    post: f64,
    /// Body past the end pins, in front of the row and behind it.
    body: [f64; 3],
}

/// JST's catalogue pages, read as a distributor's copy each: PH "2.0mm pitch
/// Disconnectable Crimp style connectors" (SparkFun, file of 2009-04-29), p. 21–22,
/// and XH eXH (MIT, file of 2021-04-07), p. 1–3. The pages carry no revision. They
/// show the holes from the soldering side; here they are seen from above. The
/// versions with a locating boss (`-AM`) aren't here.
const JST: &[Jst] = &[
    Jst {
        number: ("B", "B-PH-K"),
        way: "Vertical",
        pins: |n| (2..=16).contains(&n),
        pitch: 2.0,
        post: POST_PH,
        body: [1.95, 1.7, 2.8],
    },
    Jst {
        number: ("S", "B-PH-K"),
        way: "Horizontal",
        pins: |n| (2..=16).contains(&n),
        pitch: 2.0,
        post: POST_PH,
        body: [1.95, 1.35, 6.25],
    },
    Jst {
        number: ("B", "B-XH-A"),
        way: "Vertical",
        pins: |n| (2..=16).contains(&n) || n == 20,
        pitch: 2.5,
        post: POST_XH,
        body: [2.45, 2.35, 3.4],
    },
    Jst {
        number: ("S", "B-XH-A"),
        way: "Horizontal",
        pins: |n| (2..=16).contains(&n),
        pitch: 2.5,
        post: POST_XH,
        body: [2.45, 2.3, 9.2],
    },
    Jst {
        number: ("S", "B-XH-A-1"),
        way: "Horizontal",
        pins: |n| (2..=15).contains(&n),
        pitch: 2.5,
        post: POST_XH,
        body: [2.45, 3.9, 7.6],
    },
];

/// Posts 0.50 and 0.64 square, corner to corner.
const POST_PH: f64 = 0.707;
const POST_XH: f64 = 0.905;

/// Smallest gap between a no-lead part's terminals and its own middle pad:
/// dimension K on the Microchip drawings above.
const NO_LEAD_GAP: f64 = 0.20;

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

/// A footprint name, taken apart at its underscores.
struct Name<'a> {
    head: &'a str,
    rest: Vec<&'a str>,
}

fn number(s: &str) -> Option<f64> {
    let digits = s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    (digits && !s.is_empty()).then(|| s.parse().ok())?
}

/// `3x4` or `3x4x1`, with or without `mm`.
fn size(s: &str) -> Option<(f64, f64)> {
    let mut it = s.strip_suffix("mm").unwrap_or(s).split('x');
    let (w, h) = (number(it.next()?)?, number(it.next()?)?);
    it.all(|z| number(z).is_some()).then_some((w, h))
}

impl<'a> Name<'a> {
    fn new(base: &'a str) -> Self {
        let mut it = base.split('_');
        Name {
            head: it.next().unwrap_or(base),
            rest: it.collect(),
        }
    }

    fn body(&self) -> Option<(f64, f64)> {
        let mm = self.rest.iter().filter(|t| t.ends_with("mm"));
        mm.filter_map(|t| size(t)).next()
    }

    /// The number after `key` in a part like `P0.5mm`.
    fn after(&self, key: &str) -> Option<f64> {
        let hit = |t: &&str| number(t.strip_prefix(key)?.strip_suffix("mm")?);
        self.rest.iter().find_map(hit)
    }

    fn pitch(&self) -> Option<f64> {
        self.after("P")
    }

    fn exposed(&self) -> Option<(f64, f64)> {
        let hit = |t: &&str| size(t.strip_prefix("EP")?);
        self.rest.iter().find_map(hit)
    }

    fn has(&self, word: &str) -> bool {
        self.rest.contains(&word)
    }
}

/// `SOIC-16W-1EP` → (`SOIC`, 16, wide, exposed pad). `None` with anything else
/// in the name: a maker's own version may leave out a pin.
fn counted(head: &str) -> Option<(&str, u32, bool, bool)> {
    let (head, exposed) = match head.strip_suffix("-1EP") {
        Some(h) => (h, true),
        None => (head, false),
    };
    let (head, wide) = match head.strip_suffix('W') {
        Some(h) => (h, true),
        None => (head, false),
    };
    let (kind, n) = head.rsplit_once('-')?;
    let digits = n.bytes().all(|b| b.is_ascii_digit());
    let n = digits.then(|| n.parse().ok()).flatten()?;
    Some((kind, n, wide, exposed))
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.02
}

// ---------------------------------------------------------------------------
// Parts
// ---------------------------------------------------------------------------

fn lead(num: impl ToString, side: Side, along: f64, f: Foot) -> Lead {
    Lead {
        num: num.to_string(),
        side,
        along,
        tip: f.span.map(|s| s / 2.0),
        len: f.len,
        width: f.width,
    }
}

/// Leads on the left from the top down, then on the right from the bottom up.
fn two_rows(n: u32, pitch: f64, f: Foot) -> Vec<Lead> {
    let half = n / 2;
    let end = (half as f64 - 1.0) / 2.0 * pitch;
    let left = (0..half).map(|i| lead(i + 1, Side::Left, end - i as f64 * pitch, f));
    let right = (0..half).map(|i| lead(half + i + 1, Side::Right, i as f64 * pitch - end, f));
    left.chain(right).collect()
}

/// Leads on four sides, counterclockwise from the top of the left one.
fn four_rows(n: u32, pitch: f64, sides: Foot, ends: Foot) -> Vec<Lead> {
    let per = n / 4;
    let end = (per as f64 - 1.0) / 2.0 * pitch;
    let mut leads = Vec::new();
    for (k, (side, sign, f)) in [
        (Side::Left, -1.0, sides),
        (Side::Bottom, 1.0, ends),
        (Side::Right, 1.0, sides),
        (Side::Top, -1.0, ends),
    ]
    .into_iter()
    .enumerate()
    {
        for i in 0..per {
            let along = sign * (i as f64 * pitch - end);
            leads.push(lead(k as u32 * per + i + 1, side, along, f));
        }
    }
    leads
}

fn surface(kind: Kind, leads: Vec<Lead>) -> Part {
    Part {
        leads,
        pins: Vec::new(),
        exposed: None,
        body: None,
        kind,
        corner: 0.0,
    }
}

fn through(pins: Vec<Pin>) -> Part {
    Part {
        pins,
        ..surface(Kind::GullWing, Vec::new())
    }
}

/// The part behind a footprint name. `family` is the generator's; `pins` only
/// decides between packages that share a name.
pub(crate) fn part(base: &str, family: &str, pins: u32) -> Result<Part, Missing> {
    // TI's PowerPAD version has the leads of the plain one.
    let name = Name::new(base.strip_prefix("TI_").unwrap_or(base));
    match family {
        "SOIC" | "SOP" | "TSSOP" | "HTSSOP" | "MSOP" | "VSSOP" | "SSOP" | "QSOP" => so(&name),
        "SOT-23" => sot23(&name),
        "SC-70" => sc70(&name, pins),
        "SOT-563" if name.head == "SOT-563" => {
            // Diodes SOT563.
            let f = foot([1.55, 1.70], [0.10, 0.30], [0.15, 0.30]);
            Ok(surface(Kind::GullWing, two_rows(6, 0.5, f)))
        }
        "SOT-223" => sot223(&name),
        "DPAK" => dpak(&name),
        "QFP" => qfp(&name),
        "QFN" => qfn(&name),
        "DFN" => dfn(&name),
        "Chip" => chip(&name),
        "Crystal" => crystal(&name, pins),
        "SOD" | "DO-214" => diode(&name),
        "DIP" => dip(&name),
        "PinHeader" => header(&name),
        "Electrolytic" => radial(&name),
        "JST-PH" | "JST-XH" => jst(&name),
        // Molex SD-43045-006 rev G4: these solder to the surface. The sheets of
        // 43045-xx00 (SD-43045-001) and -xx12 (SD-43045-005) weren't at hand; for
        // those SD-43045-010 rev G3 and KiCad's library agree with `microfit_dual`.
        "Micro-Fit" if matches!(micro_fit(base), Some((_, "15" | "16" | "17"))) => {
            Err(Missing::Unlike("a surface-mounted part, and gets holes"))
        }
        // Infineon and KiCad: 1–3 source, 4 gate, 5–8 drain.
        "PowerSON8" => Err(Missing::Numbers("1 gate, 2 source, 3 drain")),
        // Vishay and KiCad: 1 and 2 anode, 3 cathode.
        "TO-277A" => Err(Missing::Numbers("1 cathode, 2 anode")),
        "AMASS-LCB" => Err(Missing::Polarity),
        _ => Err(Missing::Drawing),
    }
}

/// Circuits and version of a dual-row Micro-Fit: `43045-0612` → (6, `12`).
pub(crate) fn micro_fit(base: &str) -> Option<(u32, &str)> {
    let code = base.split("43045-").nth(1)?.split('_').next()?;
    let digits = code.len() == 4 && code.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| Some((code[..2].parse().ok()?, &code[2..])))?
}

fn so(name: &Name) -> Result<Part, Missing> {
    let (kind, n, wide, ep) = counted(name.head).ok_or(Missing::Drawing)?;
    if n < 4 || n % 2 != 0 {
        return Err(Missing::Drawing);
    }
    let body = name.body().map(|b| b.0);
    // Without sizes in the name: what the name alone stands for.
    let (kind, width, pitch) = match (kind, n) {
        ("SOIC" | "SOP" | "SO", ..=16) if !wide => ("SOIC", Some(3.9), Some(1.27)),
        ("SOIC" | "SOP" | "SO", _) => ("SOIC", None, Some(1.27)),
        ("TSSOP" | "HTSSOP", ..=28) => ("TSSOP", Some(4.4), Some(0.65)),
        ("TSSOP" | "HTSSOP", _) => ("TSSOP", None, None),
        ("MSOP" | "VSSOP" | "HVSSOP", 8) => ("MSOP", Some(3.0), Some(0.65)),
        ("MSOP" | "VSSOP" | "HVSSOP", 10) => ("MSOP", Some(3.0), Some(0.5)),
        ("MSOP" | "VSSOP" | "HVSSOP", _) => ("MSOP", Some(3.0), None),
        ("SSOP", _) => ("SSOP", None, Some(0.65)),
        ("QSOP", _) => ("QSOP", Some(3.9), Some(0.635)),
        _ => return Err(Missing::Drawing),
    };
    let width = body.or(width).ok_or(Missing::InName("the body size"))?;
    let pitch = name
        .pitch()
        .or(pitch)
        .ok_or(Missing::InName("the pin pitch"))?;
    if near(width, 7.5) && n < 14 {
        return Err(Missing::Drawing);
    }
    // Narrow SSOPs are QSOPs or SOICs, small TSSOPs are MSOPs.
    let kinds: &[&str] = match kind {
        "SSOP" => &["SSOP", "QSOP", "SOIC"],
        "TSSOP" => &["TSSOP", "MSOP"],
        k => &[k],
    };
    let f = TWO_ROWS
        .iter()
        .find(|(k, w, p, _)| kinds.contains(k) && near(*w, width) && near(*p, pitch))
        .ok_or(Missing::Drawing)?
        .3;
    let exposed = name.exposed();
    // The H stands for a heat pad.
    if (ep || name.head.starts_with('H')) && exposed.is_none() {
        return Err(Missing::InName("the size of the middle pad"));
    }
    Ok(Part {
        exposed,
        ..surface(Kind::GullWing, two_rows(n, pitch, f))
    })
}

fn sot23(name: &Name) -> Result<Part, Missing> {
    let (thin, size) = match name.head.strip_prefix('T') {
        Some(rest) => (true, rest),
        None => (false, name.head),
    };
    let left = |n: u32, along: f64, f: Foot| lead(n, Side::Left, along, f);
    let leads = match size {
        // TI DBZ0003A 4214838/F, TO-236.
        "SOT-23" | "SOT-23-3" if !thin => {
            let f = foot([2.10, 2.64], [0.2, 0.6], [0.3, 0.5]);
            vec![
                left(1, 0.95, f),
                left(2, -0.95, f),
                lead(3, Side::Right, 0.0, f),
            ]
        }
        // TI DBV0005A 4214839/K and DBV0006A 4214840/G, MO-178; Diodes TSOT25
        // and TSOT26 lie within.
        "SOT-23-5" => {
            let f = foot([2.6, 3.0], [0.3, 0.6], [0.25, 0.5]);
            five(0.95, f)
        }
        "SOT-23-6" => two_rows(6, 0.95, foot([2.6, 3.0], [0.3, 0.6], [0.25, 0.5])),
        // TI DDF0008A 4222047/E.
        "SOT-23-8" => two_rows(8, 0.65, foot([2.65, 2.95], [0.3, 0.6], [0.22, 0.38])),
        _ => return Err(Missing::Drawing),
    };
    Ok(surface(Kind::GullWing, leads))
}

/// Three leads on the left, two on the right.
fn five(pitch: f64, f: Foot) -> Vec<Lead> {
    vec![
        lead(1, Side::Left, pitch, f),
        lead(2, Side::Left, 0.0, f),
        lead(3, Side::Left, -pitch, f),
        lead(4, Side::Right, -pitch, f),
        lead(5, Side::Right, pitch, f),
    ]
}

fn sc70(name: &Name, pins: u32) -> Result<Part, Missing> {
    let n = match name.head {
        "SOT-323" | "SC-70-3" => 3,
        "SOT-353" | "SC-70-5" => 5,
        "SOT-363" | "SC-70-6" => 6,
        "SC-70" => match pins {
            3 | 5 | 6 => pins,
            _ => return Err(Missing::InName("the pin count")),
        },
        _ => return Err(Missing::Drawing),
    };
    Ok(surface(
        Kind::GullWing,
        match n {
            // Diodes SOT323.
            3 => {
                let f = foot([2.0, 2.2], [0.25, 0.40], [0.25, 0.40]);
                vec![
                    lead(1, Side::Left, 0.65, f),
                    lead(2, Side::Left, -0.65, f),
                    lead(3, Side::Right, 0.0, f),
                ]
            }
            // TI DCK0005A 4214834/G and DCK0006A 4214835/D, MO-203.
            5 => five(0.65, foot([1.8, 2.4], [0.26, 0.46], [0.15, 0.33])),
            _ => two_rows(6, 0.65, foot([1.8, 2.4], [0.26, 0.46], [0.15, 0.30])),
        },
    ))
}

/// TI DCY0004A 4214843/C (TO-261), Diodes SOT223.
fn sot223(name: &Name) -> Result<Part, Missing> {
    let tab = match (name.head, &name.rest[..]) {
        ("SOT-223", []) => 4,
        ("SOT-223-3", ["TabPin2"]) => 2,
        ("SOT-223-3", []) => return Err(Missing::InName("which pin the tab is (`_TabPin2`)")),
        _ => return Err(Missing::Drawing),
    };
    let f = foot([6.7, 7.3], [0.85, 1.05], [0.60, 0.84]);
    let wide = Foot {
        width: [2.9, 3.1],
        ..f
    };
    Ok(surface(
        Kind::GullWing,
        vec![
            lead(1, Side::Left, 2.3, f),
            lead(2, Side::Left, 0.0, f),
            lead(3, Side::Left, -2.3, f),
            lead(tab, Side::Right, 0.0, wide),
        ],
    ))
}

/// TI NDP0003B 4219870/A, Diodes TO252. The origin is the middle of the body,
/// 0.83 off the middle of the leads.
fn dpak(name: &Name) -> Result<Part, Missing> {
    let middle = match (name.head, &name.rest[..]) {
        ("TO-252" | "TO-252-2" | "DPAK", []) => false,
        ("TO-252-3", ["TabPin2"]) => true,
        _ => return Err(Missing::Drawing),
    };
    let at = |mut l: Lead, by: f64| {
        l.tip = l.tip.map(|t| t + by);
        l
    };
    let f = foot([9.40, 10.42], [1.40, 1.78], [0.64, 0.88]);
    let mut leads = vec![at(lead(1, Side::Left, 2.285, f), 0.83)];
    if middle {
        leads.push(at(lead(2, Side::Left, 0.0, f), 0.83));
    }
    leads.push(at(lead(3, Side::Left, -2.285, f), 0.83));
    let slab = foot([9.40, 10.42], [5.20, 6.20], [4.96, 5.46]);
    leads.push(at(lead(2, Side::Right, 0.0, slab), -0.83));
    Ok(surface(Kind::GullWing, leads))
}

fn qfp(name: &Name) -> Result<Part, Missing> {
    let (kind, n, _, ep) = counted(name.head).ok_or(Missing::Drawing)?;
    if !matches!(kind, "LQFP" | "TQFP") || n % 4 != 0 {
        return Err(Missing::Drawing);
    }
    let (w, h) = name.body().ok_or(Missing::InName("the body size"))?;
    let pitch = name.pitch().ok_or(Missing::InName("the pin pitch"))?;
    let read = [7.0, 10.0, 14.0].iter().any(|b| near(*b, w)) && near(w, h);
    let width = QFP_WIDTH.iter().find(|(p, _)| near(*p, pitch));
    let (true, Some((_, width))) = (read, width) else {
        return Err(Missing::Drawing);
    };
    let exposed = name.exposed();
    if ep && exposed.is_none() {
        return Err(Missing::InName("the size of the middle pad"));
    }
    let f = foot([w + 1.8, w + 2.2], [0.45, 0.75], *width);
    Ok(Part {
        exposed,
        ..surface(Kind::GullWing, four_rows(n, pitch, f, f))
    })
}

/// `VQFN` → true for `QFN`: letters that only say how thin the part is.
fn is_no_lead(kind: &str, family: &str) -> bool {
    let prefix = kind.strip_suffix(family);
    prefix.is_some_and(|p| p.chars().all(|c| "VWUHTX".contains(c)))
}

/// Shorten the feet so that they keep clear of `inner`, half the size of what
/// lies between them. A maker's own numbers always do.
fn keep_clear(mut f: Foot, inner: f64) -> Foot {
    f.len[1] = f.len[1].min((f.span[0] + f.span[1]) / 4.0 - inner);
    f.len[0] = f.len[0].min(f.len[1]);
    f
}

fn qfn(name: &Name) -> Result<Part, Missing> {
    let (kind, n, ..) = counted(name.head).ok_or(Missing::Drawing)?;
    let pulled_back = name.rest.iter().any(|t| t.contains("PullBack"));
    if !is_no_lead(kind, "QFN") || n < 4 || n % 4 != 0 || pulled_back {
        return Err(Missing::Drawing);
    }
    let (w, h) = name.body().ok_or(Missing::InName("the body size"))?;
    let pitch = name.pitch().ok_or(Missing::InName("the pin pitch"))?;
    let dims = QFN.iter().find(|(p, ..)| near(*p, pitch));
    let (true, Some((_, len, width))) = (near(w, h), dims) else {
        return Err(Missing::Drawing);
    };
    let exposed = name.exposed();
    let exposed = exposed.ok_or(Missing::InName("the size of the middle pad"))?;
    let row_end = (n as f64 / 4.0 - 1.0) / 2.0 * pitch + width[1] / 2.0;
    if w / 2.0 - row_end < 0.3 {
        return Err(Missing::Drawing);
    }
    let f = keep_clear(foot([w - 0.1, w + 0.1], *len, *width), row_end + 0.05);
    let sides = keep_clear(f, exposed.0 / 2.0 + NO_LEAD_GAP);
    let ends = keep_clear(f, exposed.1 / 2.0 + NO_LEAD_GAP);
    if sides.len[1] < 0.2 || ends.len[1] < 0.2 {
        return Err(Missing::Drawing);
    }
    Ok(Part {
        exposed: Some(exposed),
        corner: row_end + 0.12,
        ..surface(Kind::NoLead, four_rows(n, pitch, sides, ends))
    })
}

/// Body and middle pad of two TI parts whose terminals end inside the body: KiCad's
/// library has them so, and the names don't say it.
const SET_BACK: &[[f64; 4]] = &[[4.0, 3.0, 2.2, 2.0], [4.0, 4.0, 2.2, 3.0]];

fn dfn(name: &Name) -> Result<Part, Missing> {
    let (kind, n, _, ep) = counted(name.head).ok_or(Missing::Drawing)?;
    // Another word (`PullBack`, `NexFET`) means another part.
    let same = |t: &&str| {
        let size_of = |key: &str| t.strip_prefix(key).is_some_and(|s| size(s).is_some());
        let pitch = t.strip_prefix('P').and_then(|p| p.strip_suffix("mm"));
        size_of("") || size_of("EP") || pitch.and_then(number).is_some() || *t == "ThermalVias"
    };
    let known = is_no_lead(kind, "DFN") || is_no_lead(kind, "SON");
    if !known || n < 4 || n % 2 != 0 || !name.rest.iter().all(same) {
        return Err(Missing::Drawing);
    }
    let (w, h) = name.body().ok_or(Missing::InName("the body size"))?;
    let pitch = name.pitch().ok_or(Missing::InName("the pin pitch"))?;
    let dims = DFN.iter().chain(QFN).find(|(p, ..)| near(*p, pitch));
    let (true, Some((_, len, width))) = (w >= 1.95, dims) else {
        return Err(Missing::Drawing);
    };
    let exposed = name.exposed();
    if ep && exposed.is_none() {
        return Err(Missing::InName("the size of the middle pad"));
    }
    let mut f = foot([w - 0.1, w + 0.1], *len, *width);
    if let Some((ep_w, _)) = exposed {
        f = keep_clear(f, ep_w / 2.0 + NO_LEAD_GAP);
    }
    // A row longer than the side it should be on: the name gives the body's sides
    // the other way round. TI's DQA0010B is a `2.5x1.0` with its rows 1.0 apart.
    let row_end = (n as f64 / 2.0 - 1.0) / 2.0 * pitch + width[1] / 2.0;
    // Bodies in odd sizes are one maker's own. KiCad's 2.0 × 2.2 from onsemi, for
    // one, has longer terminals and its middle pad off centre.
    let odd = |v: f64| !near((v * 2.0).round() / 2.0, v);
    let set_back = exposed.is_some_and(|(ew, eh)| {
        let is = |b: &[f64; 4]| near(b[0], w) && near(b[1], h) && near(b[2], ew) && near(b[3], eh);
        kind == "WSON" && SET_BACK.iter().any(is)
    });
    if f.len[1] < 0.2 || row_end > h / 2.0 || odd(w) || odd(h) || set_back {
        return Err(Missing::Drawing);
    }
    Ok(Part {
        exposed,
        ..surface(Kind::NoLead, two_rows(n, pitch, f))
    })
}

fn two_ends(kind: Kind, f: Foot) -> Part {
    surface(
        kind,
        vec![lead(1, Side::Left, 0.0, f), lead(2, Side::Right, 0.0, f)],
    )
}

fn chip(name: &Name) -> Result<Part, Missing> {
    // What the letters stand for decides whose drawing it is. A bare code is a
    // resistor or a capacitor.
    let first = name.rest.first().copied();
    let (table, code) = match name.head {
        "R" | "C" => (CHIPS, first),
        "LED" => (LEDS, first),
        "L" | "FB" => (INDUCTORS, first),
        "Fuse" => (FUSES, first),
        bare => (CHIPS, Some(bare)),
    };
    // `_1608Metric_Pad1.05x0.95mm_HandSolder` is the same part;
    // `_ReverseMount_Hole1.8x2.4mm` is not.
    let same = |t: &&str| {
        Some(*t) == code || t.ends_with("Metric") || t.starts_with("Pad") || *t == "HandSolder"
    };
    if !name.rest.iter().all(same) {
        return Err(Missing::Drawing);
    }
    let hit = table.iter().find(|(c, _)| Some(*c) == code);
    hit.map(|(_, f)| two_ends(Kind::Chip, *f))
        .ok_or(Missing::Drawing)
}

fn crystal(name: &Name, pins: u32) -> Result<Part, Missing> {
    let words = match name.rest.split_first() {
        Some((&"SMD", rest)) => rest,
        _ => &name.rest[..],
    };
    let first = words.first().copied().unwrap_or_default();
    let (code, count) = match first.split_once('-') {
        Some((c, "2Pin")) => (c, 2),
        Some((c, "4Pin")) => (c, 4),
        Some(_) => return Err(Missing::Drawing),
        None => (first, pins),
    };
    if code == "5032" && count == 2 {
        // Abracon ABM3.
        let f = foot([5.0, 5.0], [1.3, 1.3], [2.0, 2.0]);
        return Ok(two_ends(Kind::Crystal, f));
    }
    let hit = CRYSTALS.iter().find(|c| c.0 == code && count == 4);
    let (_, body, pad, gap) = hit.ok_or(Missing::Drawing)?;
    if name
        .body()
        .is_some_and(|b| !near(b.0, body.0) || !near(b.1, body.1))
    {
        return Err(Missing::Drawing);
    }
    let end = gap.0 + 2.0 * pad.0;
    let f = foot([end, end], [pad.0, pad.0], [pad.1, pad.1]);
    let y = (gap.1 + pad.1) / 2.0;
    Ok(surface(
        Kind::Crystal,
        vec![
            lead(1, Side::Left, -y, f),
            lead(2, Side::Right, -y, f),
            lead(3, Side::Right, y, f),
            lead(4, Side::Left, y, f),
        ],
    ))
}

fn diode(name: &Name) -> Result<Part, Missing> {
    let (head, rest) = match (name.head, name.rest.split_first()) {
        ("D", Some((first, rest))) => (*first, rest),
        _ => (name.head, &name.rest[..]),
    };
    let head = match head {
        "DO-214AC" => "SMA",
        "DO-214AA" => "SMB",
        "DO-214AB" => "SMC",
        h => h,
    };
    let plain = rest.iter().all(|t| t.starts_with("Hand"));
    let hit = DIODES.iter().find(|(d, _)| plain && *d == head);
    hit.map(|(_, f)| two_ends(Kind::GullWing, *f))
        .ok_or(Missing::Drawing)
}

fn dip(name: &Name) -> Result<Part, Missing> {
    let (kind, n, ..) = counted(name.head).ok_or(Missing::Drawing)?;
    if !matches!(kind, "DIP" | "PDIP" | "CERDIP") || n < 4 || n % 2 != 0 {
        return Err(Missing::Drawing);
    }
    if name.rest.iter().any(|t| t.contains("SMD")) {
        return Err(Missing::Unlike("a surface-mounted part, and gets holes"));
    }
    if name.has("SideBrazed") {
        return Err(Missing::Drawing);
    }
    let row = match name.after("W") {
        Some(w) => w,
        None if n <= 20 => 7.62,
        None => {
            return Err(Missing::InName(
                "the distance between the rows (`_W15.24mm`)",
            ))
        }
    };
    let half = n / 2;
    let end = (half as f64 - 1.0) / 2.0 * 2.54;
    let pin = |i: u32, x: f64, y: f64| Pin {
        num: (i + 1).to_string(),
        x,
        y,
        across: DIP_LEAD,
        drill: 0.8,
        pad: 1.6,
    };
    let left = (0..half).map(|i| pin(i, -row / 2.0, end - i as f64 * 2.54));
    let right = (0..half).map(|i| pin(half + i, row / 2.0, i as f64 * 2.54 - end));
    Ok(through(left.chain(right).collect()))
}

fn header(name: &Name) -> Result<Part, Missing> {
    let socket = match name.head {
        "PinHeader" => false,
        "PinSocket" => true,
        _ => return Err(Missing::Drawing),
    };
    if name.has("SMD") {
        return Err(Missing::Unlike("a surface-mounted header, and gets holes"));
    }
    let known = |t: &&str| {
        size(t).is_some() || t.starts_with('P') || matches!(*t, "Vertical" | "Horizontal")
    };
    let Some((rows, cols)) = name.rest.first().and_then(|t| size(t)) else {
        return Err(Missing::Drawing);
    };
    let (rows, cols) = (rows as u32, cols as u32);
    let pitch = name.pitch().unwrap_or(2.54);
    let (across, drill, pad) = if near(pitch, 2.54) {
        (if socket { TAIL_254 } else { POST_254 }, 1.0, 1.7)
    } else if near(pitch, 1.27) && !socket {
        (POST_127, 0.65, 1.0)
    } else {
        return Err(Missing::Drawing);
    };
    // Which row pin 1 of a two-row socket is in depends on the maker.
    let plain = name.rest.iter().all(known);
    if !plain || rows == 0 || cols == 0 || rows > if socket { 1 } else { 2 } {
        return Err(Missing::Drawing);
    }
    let mut pins = Vec::new();
    for c in 0..cols {
        for r in 0..rows {
            pins.push(Pin {
                num: (c * rows + r + 1).to_string(),
                x: (r as f64 - (rows as f64 - 1.0) / 2.0) * pitch,
                y: ((cols as f64 - 1.0) / 2.0 - c as f64) * pitch,
                across,
                drill,
                pad,
            });
        }
    }
    Ok(through(pins))
}

/// `JST_PH_B4B-PH-K_1x04_P2.00mm_Vertical`.
fn jst(name: &Name) -> Result<Part, Missing> {
    let [_, number, rest @ ..] = &name.rest[..] else {
        return Err(Missing::InName(
            "the maker's part number (`JST_PH_B4B-PH-K_1x04_P2.00mm_Vertical`)",
        ));
    };
    if number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Missing::InName(
            "the maker's part number (`JST_PH_B4B-PH-K_1x04_P2.00mm_Vertical`)",
        ));
    }
    if number.contains("-SM") {
        return Err(Missing::Unlike("a surface-mounted header, and gets holes"));
    }
    // JST writes `B4B-PH-K-S` on the lead-free one.
    let number = match number.strip_suffix("-S") {
        Some(plain) if plain.ends_with("-K") => plain,
        _ => number,
    };
    let count = |j: &Jst| -> Option<u32> {
        let n = number.strip_prefix(j.number.0)?.strip_suffix(j.number.1)?;
        n.parse().ok().filter(|n| (j.pins)(*n))
    };
    let (j, n) = (JST.iter())
        .find_map(|j| Some((j, count(j)?)))
        .ok_or(Missing::Drawing)?;
    // What else the name says must be the same part.
    let agrees = |t: &&str| {
        size(t).is_some_and(|(rows, pins)| near(rows, 1.0) && near(pins, n.into()))
            || *t == j.way
            || (t.strip_prefix('P').and_then(|p| p.strip_suffix("mm")))
                .and_then(crate::outline::number)
                .is_some_and(|p| near(p, j.pitch))
    };
    if !rest.iter().all(agrees) {
        return Err(Missing::Drawing);
    }
    let (drill, pad) = match (j.number, n) {
        // JST: 0.7 +0.1/0. The top of that, because a square post of 0.50 is 0.707
        // across. JST asks for larger holes in hard boards, FR-4 is one. A 1.4 pad
        // leaves a ring of 0.3.
        ((_, "B-PH-K"), _) => (0.8, 1.4),
        // JST: 1.0 ± 0.05 for the upright one with 2 pins, 0.9 +0.1/0 for all
        // others. The middle of both; the post is 0.905 across.
        (("B", _), 2) => (1.0, 1.6),
        _ => (0.95, 1.6),
    };
    let end = (n as f64 - 1.0) / 2.0 * j.pitch;
    let pin = |i: u32| Pin {
        num: (i + 1).to_string(),
        x: i as f64 * j.pitch - end,
        y: 0.0,
        across: j.post,
        drill,
        pad,
    };
    let [side, front, back] = j.body;
    Ok(Part {
        body: Some((-end - side, -back, end + side, front)),
        ..through((0..n).map(pin).collect())
    })
}

fn radial(name: &Name) -> Result<Part, Missing> {
    let sizes = (name.after("D"), name.after("P"));
    let (Some(can), Some(pitch)) = sizes else {
        return Err(Missing::InName("the can's diameter and the pin pitch"));
    };
    // Holes for two pitches (`_P5.00mm_P7.50mm`) are another footprint.
    let pitches = name.rest.iter().filter(|t| t.starts_with('P')).count();
    if pitches != 1 {
        return Err(Missing::Drawing);
    }
    let hit = RADIAL
        .iter()
        .find(|(d, p, _)| near(*d, can) && near(*p, pitch));
    let wire = hit.ok_or(Missing::Drawing)?.2 + 0.05;
    let pin = |num: &str, x: f64| Pin {
        num: num.into(),
        x,
        y: 0.0,
        across: wire,
        drill: if wire > 0.7 { 1.0 } else { 0.8 },
        pad: if wire > 0.7 { 2.0 } else { 1.6 },
    };
    Ok(through(vec![pin("1", -pitch / 2.0), pin("2", pitch / 2.0)]))
}

// ---------------------------------------------------------------------------
// Pads for a part
// ---------------------------------------------------------------------------

impl Part {
    /// Number of the pad under the body, one past the last lead.
    pub(crate) fn exposed_number(&self) -> String {
        (self.leads.len() + 1).to_string()
    }

    /// Pads that hold the part at every size its drawing allows.
    pub(crate) fn pads(&self) -> Vec<Pad> {
        let mut pads: Vec<Pad> = self.leads.iter().map(|l| self.land(l)).collect();
        pads.extend(self.pins.iter().map(hole));
        if let Some((w, h)) = self.exposed {
            pads.push(smd(self.exposed_number(), Vec2::new(0.0, 0.0), w, h));
        }
        pads
    }

    fn land(&self, l: &Lead) -> Pad {
        let row = self.leads.iter().filter(|o| o.side == l.side);
        let pitch = row
            .map(|o| (o.along - l.along).abs())
            .filter(|d| *d > 1e-6)
            .fold(f64::INFINITY, f64::min);
        // Room for solder between two pads of a row.
        let widest = pitch - if pitch < 0.45 { 0.15 } else { 0.20 };
        let middle = (l.tip[0] + l.tip[1]) / 2.0;
        let (toe, mut inner, side) = match self.kind {
            Kind::GullWing => (0.3, l.tip[0] - l.len[1] - 0.2, 0.1),
            Kind::NoLead => (0.3, (middle - l.len[1]).max(self.corner), 0.0),
            Kind::Chip => ((l.tip[1] * 0.45).min(0.35), middle - l.len[1], 0.05),
            Kind::Crystal => (0.3, l.tip[0] - l.len[1], 0.1),
        };
        let across = matches!(l.side, Side::Left | Side::Right);
        if let Some((w, h)) = self.exposed {
            inner = inner.max(if across { w } else { h } / 2.0 + 0.2);
        }
        let outer = l.tip[1] + toe;
        let (at, len) = ((outer + inner) / 2.0, outer - inner);
        let width = (l.width[1] + side).min(widest);
        let position = match l.side {
            Side::Left => Vec2::new(-at, l.along),
            Side::Right => Vec2::new(at, l.along),
            Side::Bottom => Vec2::new(l.along, -at),
            Side::Top => Vec2::new(l.along, at),
        };
        let (w, h) = if across { (len, width) } else { (width, len) };
        smd(l.num.clone(), position, w, h)
    }
}

/// Whole micrometres, so that a pad's size reads like a size.
fn um(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0 + 0.0
}

fn smd(number: String, at: Vec2, width: f64, height: f64) -> Pad {
    Pad {
        number,
        pad_type: PadType::SMD,
        shape: PadShape::Rect {
            width: um(width),
            height: um(height),
        },
        position: Vec2::new(um(at.x), um(at.y)),
        rotation: 0.0,
        drill: None,
        net: None,
        layers: vec![PcbLayer::FCu, PcbLayer::FPaste, PcbLayer::FMask],
    }
}

fn hole(p: &Pin) -> Pad {
    // Pin 1 is square, as on every header and DIP.
    let shape = if p.num == "1" {
        PadShape::Rect {
            width: p.pad,
            height: p.pad,
        }
    } else {
        PadShape::Circle { diameter: p.pad }
    };
    Pad {
        number: p.num.clone(),
        pad_type: PadType::THT,
        shape,
        position: Vec2::new(um(p.x), um(p.y)),
        rotation: 0.0,
        drill: Some(DrillSpec {
            diameter: p.drill,
            oval: false,
            oval_height: None,
        }),
        net: None,
        layers: vec![
            PcbLayer::FCu,
            PcbLayer::BCu,
            PcbLayer::FMask,
            PcbLayer::BMask,
        ],
    }
}
