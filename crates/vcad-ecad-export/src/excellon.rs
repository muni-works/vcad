//! Excellon drill file writer.
//!
//! Generates an Excellon NC drill file (`.drl`) from PCB data. Holes are
//! collected from through-hole pads (THT/NPTH) and vias, grouped by drill
//! diameter, and assigned sequential tool numbers.
//!
//! A slot is written as `X…Y…G85X…Y…`: the middle of the tool at both ends.
//! KiCad 10.0.9 writes slots this way unless told otherwise, and JLCPCB asks for
//! it over the routed form (`G00`/`G01`).

use std::collections::BTreeMap;
use std::io::Write;

use vcad_ir::ecad::*;
use vcad_ir::Vec2;

/// Errors that can occur during Excellon generation.
#[derive(Debug, thiserror::Error)]
pub enum ExcellonError {
    /// An I/O error occurred while writing.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The PCB contains no drill holes.
    #[error("no drill holes found in PCB")]
    NoDrills,
    /// The board isn't ready for fabrication.
    #[error(transparent)]
    NotForFab(#[from] vcad_ir::ecad::NotForFab),
    /// A pad's hole can't be drilled as stored.
    #[error("{part} pad {pad:?}: {why}. The drill file would be missing that hole")]
    Hole {
        /// Designator of the part.
        part: String,
        /// Pad number.
        pad: String,
        /// What is wrong with the hole.
        why: &'static str,
    },
}

/// A via layer span, normalized so the shallower (more front-ward) copper
/// layer comes first. `(FCu, BCu)` is a through-hole.
pub type DrillSpan = (PcbLayer, PcbLayer);

/// The through-hole span: front copper to back copper.
pub const THROUGH_SPAN: DrillSpan = (PcbLayer::FCu, PcbLayer::BCu);

/// Order a via's endpoints outer-first so spans compare and name consistently.
fn normalize_span(start: PcbLayer, end: PcbLayer) -> DrillSpan {
    let a = start.copper_position().unwrap_or(0);
    let b = end.copper_position().unwrap_or(u8::MAX);
    if a <= b {
        (start, end)
    } else {
        (end, start)
    }
}

/// Excellon filename for a drill span, following the KiCad convention:
/// `drill.drl` for through-holes, `drill-In1_Cu-In2_Cu.drl` for a buried span.
fn span_filename(span: DrillSpan) -> String {
    if span == THROUGH_SPAN {
        return "drill.drl".into();
    }
    format!("drill-{}-{}.drl", layer_token(span.0), layer_token(span.1))
}

fn layer_token(layer: PcbLayer) -> String {
    match layer {
        PcbLayer::FCu => "F_Cu".into(),
        PcbLayer::BCu => "B_Cu".into(),
        l => match l.inner_index() {
            Some(n) => format!("In{n}_Cu"),
            None => panic!("drill span endpoint on non-copper layer {l:?}"),
        },
    }
}

/// Every drill span present on the board, through-hole first, then blind and
/// buried spans in stack order. The through span is always included — pad
/// drills live there, and consumers expect a `drill.drl` to exist.
fn spans(pcb: &Pcb) -> Vec<DrillSpan> {
    let mut set: std::collections::BTreeSet<(u8, u8)> = Default::default();
    for via in &pcb.vias {
        let (a, b) = normalize_span(via.start_layer, via.end_layer);
        set.insert((
            a.copper_position().unwrap_or(0),
            b.copper_position().unwrap_or(u8::MAX),
        ));
    }
    set.remove(&(0, u8::MAX));

    // Through-hole first, then blind/buried spans in stack order. The through
    // file is always emitted, even on an all-SMD board: consumers expect a
    // `drill.drl` to exist, and an empty one is an honest answer.
    std::iter::once(THROUGH_SPAN)
        .chain(set.into_iter().map(|(a, b)| (layer_at(a), layer_at(b))))
        .collect()
}

/// Inverse of [`PcbLayer::copper_position`]. `u8::MAX` is `BCu`; any other
/// position must be a real inner layer — an out-of-range position is a bug,
/// not something to fold silently onto the back copper.
fn layer_at(position: u8) -> PcbLayer {
    match position {
        0 => PcbLayer::FCu,
        u8::MAX => PcbLayer::BCu,
        n => PcbLayer::inner(n as usize)
            .unwrap_or_else(|| panic!("copper position {n} is not a layer")),
    }
}

/// A single drill hit: a round hole, or a slot from `start` to `end`. Both are
/// the middle of the tool.
#[derive(Debug, Clone)]
struct DrillHit {
    start: Vec2,
    end: Option<Vec2>,
}

/// Tools are told apart to 0.0001 mm.
fn tool_key(diameter: f64) -> i64 {
    (diameter * 10_000.0).round() as i64
}

/// A pad's hole on the board and the tool that makes it. `None` for a pad
/// without a hole.
fn pad_hit(fp: &Footprint, pad: &Pad) -> Result<Option<(i64, DrillHit)>, ExcellonError> {
    let fault = |why| ExcellonError::Hole {
        part: fp.reference.clone(),
        pad: pad.number.clone(),
        why,
    };
    // A through-hole pad always has one: `Pcb::check_fab` has seen to it.
    let Some(drill) = &pad.drill else {
        return Ok(None);
    };
    // One size on an oval hole means a round one, as in KiCad.
    let (w, h) = match drill.oval_height {
        Some(h) if drill.oval => (drill.diameter, h),
        _ => (drill.diameter, drill.diameter),
    };
    let real = |v: f64| v.is_finite() && tool_key(v) > 0;
    if !real(w) || !real(h) {
        return Err(fault("its hole has no usable size"));
    }
    let (sin, cos) = fp.rotation.to_radians().sin_cos();
    let middle = Vec2::new(
        fp.position.x + (pad.position.x * cos - pad.position.y * sin),
        fp.position.y + (pad.position.x * sin + pad.position.y * cos),
    );
    let round = tool_key(w) == tool_key(h);
    let turn = if round {
        0.0
    } else {
        fp.rotation + pad.rotation
    };
    if !(middle.x.is_finite() && middle.y.is_finite() && turn.is_finite()) {
        return Err(fault("its hole has no usable place"));
    }
    if round {
        let hit = DrillHit {
            start: middle,
            end: None,
        };
        return Ok(Some((tool_key(w), hit)));
    }
    // The tool is as wide as the slot and moves along its long side.
    let half = (w - h).abs() / 2.0;
    let (sin, cos) = turn.to_radians().sin_cos();
    let (dx, dy) = if w > h {
        (half * cos, half * sin)
    } else {
        (-half * sin, half * cos)
    };
    let hit = DrillHit {
        start: Vec2::new(middle.x - dx, middle.y - dy),
        end: Some(Vec2::new(middle.x + dx, middle.y + dy)),
    };
    Ok(Some((tool_key(w.min(h)), hit)))
}

/// Collect all drill holes from the PCB grouped by diameter.
///
/// Returns a `BTreeMap` so tools are ordered by ascending diameter. The key is
/// the diameter in mm rounded to 4 decimal places (encoded as an integer in
/// units of 0.0001 mm for exact comparison).
fn collect_holes(
    pcb: &Pcb,
    span: DrillSpan,
) -> Result<BTreeMap<i64, Vec<DrillHit>>, ExcellonError> {
    let mut holes: BTreeMap<i64, Vec<DrillHit>> = BTreeMap::new();

    // Holes from footprint pads. Pad drills are always through-holes, so they
    // only belong in the through-hole file.
    for fp in &pcb.footprints {
        if span != THROUGH_SPAN {
            break;
        }
        for pad in &fp.pads {
            if let Some((key, hit)) = pad_hit(fp, pad)? {
                holes.entry(key).or_default().push(hit);
            }
        }
    }

    // Holes from vias that belong to this span. A blind or buried via is
    // drilled in a separate operation from the through-holes (and from other
    // spans), which is how a fab prices and sequences the job — merging them
    // into one file silently asks for a through-hole where the board needs a
    // blind one.
    for via in &pcb.vias {
        if normalize_span(via.start_layer, via.end_layer) != span {
            continue;
        }
        holes
            .entry(tool_key(via.drill))
            .or_default()
            .push(DrillHit {
                start: via.position,
                end: None,
            });
    }

    Ok(holes)
}

/// Generate Excellon drill file content.
///
/// Writes the complete Excellon file (header with tool definitions, drill hit
/// coordinates, and footer) to `writer`. Coordinates are in metric (mm) with
/// 4 decimal places.
/// Writes the **through-hole** drill file (pad drills plus full-stack vias).
/// Blind and buried vias live in their own per-span files — use
/// [`generate_drill_files`] to get the complete set.
pub fn write_excellon<W: Write>(writer: &mut W, pcb: &Pcb) -> Result<(), ExcellonError> {
    write_excellon_span(writer, pcb, THROUGH_SPAN)
}

/// Generate every Excellon drill file the board needs, as
/// `(filename, content)` pairs — one per distinct via span, plus the
/// through-hole file. Spans are emitted through-hole first.
pub fn generate_drill_files(pcb: &Pcb) -> Result<Vec<(String, String)>, ExcellonError> {
    pcb.check_fab()?;
    let mut out = Vec::new();
    for span in spans(pcb) {
        let mut buf = Vec::new();
        write_excellon_span(&mut buf, pcb, span)?;
        out.push((
            span_filename(span),
            String::from_utf8_lossy(&buf).into_owned(),
        ));
    }
    Ok(out)
}

/// Generate the Excellon file for one drill span.
pub fn write_excellon_span<W: Write>(
    writer: &mut W,
    pcb: &Pcb,
    span: DrillSpan,
) -> Result<(), ExcellonError> {
    pcb.check_fab()?;
    let holes = collect_holes(pcb, span)?;

    // Header.
    writeln!(writer, "M48")?;
    writeln!(writer, ";Generated by vcad-ecad-export")?;
    writeln!(
        writer,
        ";TYPE=PLATED ;SPAN={},{}",
        layer_token(span.0),
        layer_token(span.1)
    )?;
    writeln!(writer, ";FORMAT={{-:-/ absolute / metric / decimal}}")?;
    writeln!(writer, "FMAT,2")?;
    writeln!(writer, "METRIC,TZ")?;

    // Tool definitions.
    let tools: Vec<(u32, f64, &Vec<DrillHit>)> = holes
        .iter()
        .enumerate()
        .map(|(i, (key, hits))| {
            let tool_num = (i + 1) as u32;
            let diameter = *key as f64 / 10_000.0;
            (tool_num, diameter, hits)
        })
        .collect();

    for &(tool_num, diameter, _) in &tools {
        writeln!(writer, "T{tool_num:02}C{diameter:.4}")?;
    }

    writeln!(writer, "%")?;

    // Drill body.
    writeln!(writer, "G90")?;
    writeln!(writer, "G05")?;

    for &(tool_num, _, hits) in &tools {
        writeln!(writer, "T{tool_num:02}")?;
        for hit in hits {
            write!(writer, "X{:.4}Y{:.4}", hit.start.x, hit.start.y)?;
            match hit.end {
                None => writeln!(writer)?,
                // G05 goes back to plain drilling, as KiCad does after a slot.
                Some(end) => writeln!(writer, "G85X{:.4}Y{:.4}\nG05", end.x, end.y)?,
            }
        }
    }

    // Footer.
    writeln!(writer, "T0")?;
    writeln!(writer, "M30")?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::board_frame::flip_board_y;

    fn test_pcb() -> Pcb {
        Pcb {
            outline: BoardOutline {
                vertices: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(50.0, 0.0),
                    Vec2::new(50.0, 40.0),
                    Vec2::new(0.0, 40.0),
                ],
                cutouts: vec![],
                thickness: 1.6,
            },
            stackup: LayerStackup {
                layers: vec![StackupLayer {
                    role: None,
                    role_inferred: false,
                    layer: PcbLayer::FCu,
                    copper_thickness: Some(0.035),
                    dielectric_thickness: None,
                    dielectric_er: None,
                    material: None,
                }],
            },
            nets: vec![Net {
                id: "1".into(),
                name: "VCC".into(),
            }],
            rules: DesignRules {
                allow_stacked_microvias: false,
                inferred_floors: Vec::new(),
                rule_areas: Vec::new(),
                min_microvia_drill: 0.1,
                min_microvia_diameter: 0.2,
                default_rules: NetClassRules {
                    neck_width: None,
                    neck_length: None,
                    name: "Default".into(),
                    trace_width: 0.25,
                    clearance: 0.2,
                    via_diameter: 0.8,
                    via_drill: 0.4,
                    diff_pair_gap: None,
                    diff_pair_width: None,
                    target_impedance: None,
                    target_diff_impedance: None,
                },
                class_rules: vec![],
                net_class_assignments: Default::default(),
                edge_clearance: 0.5,
                hole_to_hole: 0.5,
                min_annular_ring: 0.15,
                min_drill: 0.2,
            },
            footprints: vec![Footprint {
                reference: "J1".into(),
                value: "Conn_01x03".into(),
                footprint_name: "Connector:PinHeader_1x03_P2.54mm".into(),
                position: Vec2::new(10.0, 20.0),
                rotation: 0.0,
                front: true,
                pads: vec![
                    Pad {
                        number: "1".into(),
                        pad_type: PadType::THT,
                        shape: PadShape::Circle { diameter: 1.7 },
                        position: Vec2::new(0.0, 0.0),
                        rotation: 0.0,
                        drill: Some(DrillSpec {
                            diameter: 1.0,
                            oval: false,
                            oval_height: None,
                        }),
                        net: Some("1".into()),
                        layers: vec![PcbLayer::FCu, PcbLayer::BCu],
                    },
                    Pad {
                        number: "2".into(),
                        pad_type: PadType::THT,
                        shape: PadShape::Circle { diameter: 1.7 },
                        position: Vec2::new(2.54, 0.0),
                        rotation: 0.0,
                        drill: Some(DrillSpec {
                            diameter: 1.0,
                            oval: false,
                            oval_height: None,
                        }),
                        net: None,
                        layers: vec![PcbLayer::FCu, PcbLayer::BCu],
                    },
                    Pad {
                        number: "3".into(),
                        pad_type: PadType::THT,
                        shape: PadShape::Circle { diameter: 1.7 },
                        position: Vec2::new(5.08, 0.0),
                        rotation: 0.0,
                        drill: Some(DrillSpec {
                            diameter: 1.0,
                            oval: false,
                            oval_height: None,
                        }),
                        net: None,
                        layers: vec![PcbLayer::FCu, PcbLayer::BCu],
                    },
                ],
                graphics: vec![],
                model_3d: None,
                properties: Default::default(),
            }],
            traces: vec![],
            trace_arcs: vec![],
            vias: vec![Via {
                via_type: None,
                position: Vec2::new(30.0, 20.0),
                diameter: 0.8,
                drill: 0.3,
                start_layer: PcbLayer::FCu,
                end_layer: PcbLayer::BCu,
                net: "1".into(),
                source: None,
            }],
            zones: vec![],
            keepouts: vec![],
            net_ties: vec![],
        }
    }

    #[test]
    fn excellon_header() {
        let pcb = test_pcb();
        let mut buf = Vec::new();
        write_excellon(&mut buf, &pcb).unwrap();
        let output = String::from_utf8(buf).unwrap();

        assert!(output.starts_with("M48\n"), "missing M48 header");
        assert!(output.contains("METRIC"), "missing METRIC declaration");
    }

    #[test]
    fn excellon_tool_definitions() {
        let pcb = test_pcb();
        let mut buf = Vec::new();
        write_excellon(&mut buf, &pcb).unwrap();
        let output = String::from_utf8(buf).unwrap();

        // Two tool sizes: 0.3 mm (via) and 1.0 mm (THT pads).
        assert!(output.contains("T01C0.3000"), "missing 0.3mm tool");
        assert!(output.contains("T02C1.0000"), "missing 1.0mm tool");
    }

    #[test]
    fn excellon_coordinates() {
        let pcb = test_pcb();
        let mut buf = Vec::new();
        write_excellon(&mut buf, &pcb).unwrap();
        let output = String::from_utf8(buf).unwrap();

        // Via at (30, 20).
        assert!(
            output.contains("X30.0000Y20.0000"),
            "missing via coordinate"
        );
        // First THT pad at (10, 20).
        assert!(
            output.contains("X10.0000Y20.0000"),
            "missing pad 1 coordinate"
        );
    }

    #[test]
    fn excellon_footer() {
        let pcb = test_pcb();
        let mut buf = Vec::new();
        write_excellon(&mut buf, &pcb).unwrap();
        let output = String::from_utf8(buf).unwrap();

        assert!(output.contains("T0\n"), "missing T0 (tool deselect)");
        assert!(output.contains("M30\n"), "missing M30 end command");
    }

    #[test]
    fn excellon_groups_holes_by_diameter() {
        let pcb = test_pcb();
        let holes = collect_holes(&pcb, THROUGH_SPAN).unwrap();

        // Two distinct diameters: 0.3 mm (via) and 1.0 mm (THT).
        assert_eq!(holes.len(), 2);

        let key_03 = (0.3_f64 * 10_000.0).round() as i64;
        let key_10 = (1.0_f64 * 10_000.0).round() as i64;

        assert_eq!(holes[&key_03].len(), 1, "expected 1 via hole");
        assert_eq!(holes[&key_10].len(), 3, "expected 3 THT pad holes");
    }

    /// A board with one through via and two blind/buried vias on distinct
    /// spans. Drills for different spans are separate fab operations, priced
    /// and sequenced separately — collapsing them into one file asks for a
    /// through-hole where the board needs a blind one.
    fn mixed_span_pcb() -> Pcb {
        let mut pcb = test_pcb();
        pcb.vias.push(Via {
            via_type: None,
            position: Vec2::new(31.0, 21.0),
            diameter: 0.4,
            drill: 0.2,
            // Deliberately reversed: normalization must order it In1→In2.
            start_layer: PcbLayer::In2Cu,
            end_layer: PcbLayer::In1Cu,
            net: "1".into(),
            source: None,
        });
        pcb.vias.push(Via {
            via_type: None,
            position: Vec2::new(32.0, 22.0),
            diameter: 0.4,
            drill: 0.2,
            start_layer: PcbLayer::FCu,
            end_layer: PcbLayer::In1Cu,
            net: "1".into(),
            source: None,
        });
        pcb
    }

    #[test]
    fn drill_files_are_split_by_span() {
        let files = generate_drill_files(&mixed_span_pcb()).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();

        assert_eq!(
            names,
            vec![
                "drill.drl",
                "drill-F_Cu-In1_Cu.drl",
                "drill-In1_Cu-In2_Cu.drl",
            ],
            "expected one drill file per span, through-hole first"
        );

        let by_name = |want: &str| -> &str { &files.iter().find(|(n, _)| n == want).unwrap().1 };

        // Each span's hole belongs to exactly one file.
        let through = by_name("drill.drl");
        assert!(through.contains("X30.0000Y20.0000"), "through via missing");
        assert!(
            !through.contains("X31.0000Y21.0000") && !through.contains("X32.0000Y22.0000"),
            "buried/blind via drilled as a through-hole"
        );

        let buried = by_name("drill-In1_Cu-In2_Cu.drl");
        assert!(buried.contains("X31.0000Y21.0000"), "buried via missing");
        assert!(
            !buried.contains("X30.0000Y20.0000") && !buried.contains("X32.0000Y22.0000"),
            "buried span file carries holes from another span"
        );

        let blind = by_name("drill-F_Cu-In1_Cu.drl");
        assert!(blind.contains("X32.0000Y22.0000"), "blind via missing");
        assert!(
            !blind.contains("X30.0000Y20.0000") && !blind.contains("X31.0000Y21.0000"),
            "blind span file carries holes from another span"
        );

        // Pad drills are through-holes and belong only in the through file.
        assert!(through.contains("X10.0000Y20.0000"), "THT pad missing");
        assert!(
            !buried.contains("X10.0000Y20.0000") && !blind.contains("X10.0000Y20.0000"),
            "pad drill duplicated into a blind/buried span file"
        );

        // Every file is a well-formed Excellon program.
        for (name, content) in &files {
            assert!(content.starts_with("M48\n"), "{name}: missing M48 header");
            assert!(content.contains("M30\n"), "{name}: missing M30 footer");
        }
    }

    /// `write_excellon` keeps its through-hole-only contract, so callers that
    /// only want the through file don't silently pick up blind vias.
    #[test]
    fn write_excellon_emits_only_through_holes() {
        let mut buf = Vec::new();
        write_excellon(&mut buf, &mixed_span_pcb()).unwrap();
        let output = String::from_utf8(buf).unwrap();

        assert!(output.contains("X30.0000Y20.0000"));
        assert!(!output.contains("X31.0000Y21.0000"));
        assert!(!output.contains("X32.0000Y22.0000"));
    }

    /// What a board without slots has always got, letter for letter.
    #[test]
    fn round_holes_are_written_as_before() {
        let mut buf = Vec::new();
        write_excellon(&mut buf, &test_pcb()).unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "M48\n;Generated by vcad-ecad-export\n;TYPE=PLATED ;SPAN=F_Cu,B_Cu\n\
             ;FORMAT={-:-/ absolute / metric / decimal}\nFMAT,2\nMETRIC,TZ\n\
             T01C0.3000\nT02C1.0000\n%\nG90\nG05\nT01\nX30.0000Y20.0000\nT02\n\
             X10.0000Y20.0000\nX12.5400Y20.0000\nX15.0800Y20.0000\nT0\nM30\n"
        );
    }

    /// Two plated slots, one of them with a turn of its own, an unplated slot, a
    /// round hole and an "oval" one with equal sides. y up.
    fn slotted(reference: &str, at: (f64, f64), rotation: f64, front: bool) -> Footprint {
        let pad = |number: &str, x: f64, y: f64, rotation: f64, w: f64, h: Option<f64>| Pad {
            number: number.into(),
            pad_type: if number.is_empty() {
                PadType::NPTH
            } else {
                PadType::THT
            },
            shape: PadShape::Oval {
                width: w + 0.4,
                height: h.unwrap_or(w) + 0.4,
            },
            position: Vec2::new(x, y),
            rotation,
            drill: Some(DrillSpec {
                diameter: w,
                oval: h.is_some(),
                oval_height: h,
            }),
            net: None,
            layers: vec![PcbLayer::FCu, PcbLayer::BCu],
        };
        Footprint {
            reference: reference.into(),
            value: String::new(),
            footprint_name: "slots".into(),
            position: Vec2::new(at.0, at.1),
            rotation,
            front,
            pads: vec![
                pad("1", -3.0, -1.0, 0.0, 0.6, Some(1.7)),
                pad("2", 0.0, -2.0, 35.0, 1.8, Some(0.6)),
                pad("", 3.0, 1.0, 0.0, 1.6, Some(0.8)),
                pad("3", 3.0, -3.0, 0.0, 0.9, None),
                pad("4", -3.0, -4.0, 0.0, 0.9, Some(0.9)),
            ],
            graphics: vec![],
            model_3d: None,
            properties: Default::default(),
        }
    }

    fn slotted_board() -> Pcb {
        let mut pcb = test_pcb();
        pcb.vias.clear();
        pcb.footprints = vec![
            slotted("J1", (20.0, -20.0), 0.0, true),
            slotted("J2", (40.0, -20.0), 90.0, true),
            slotted("J3", (20.0, -40.0), 25.0, true),
            slotted("J4", (40.0, -40.0), 25.0, false),
        ];
        pcb
    }

    /// Tool diameter and both ends of every hit; the ends of a round hole are
    /// the same.
    type Hit = (f64, [f64; 2], [f64; 2]);

    fn hits(text: &str) -> Vec<Hit> {
        let xy = |s: &str| {
            let (x, y) = s.strip_prefix('X').unwrap().split_once('Y').unwrap();
            [x.parse().unwrap(), y.parse().unwrap()]
        };
        let mut tools: BTreeMap<u32, f64> = BTreeMap::new();
        let (mut tool, mut hits) = (0.0, Vec::new());
        for line in text.lines() {
            if let Some(t) = line.strip_prefix('T').filter(|t| *t != "0") {
                match t.split_once('C') {
                    Some((n, d)) => {
                        tools.insert(n.parse().unwrap(), d.parse().unwrap());
                    }
                    None => tool = tools[&t.parse().unwrap()],
                }
            } else if line.starts_with('X') {
                let (a, b) = line.split_once("G85").unwrap_or((line, line));
                hits.push((tool, xy(a), xy(b)));
            }
        }
        hits
    }

    fn drill(pcb: &Pcb) -> String {
        let mut buf = Vec::new();
        write_excellon(&mut buf, pcb).unwrap();
        String::from_utf8(buf).unwrap()
    }

    /// The drill file KiCad 10.0.9 writes for this board (`kicad-cli pcb export
    /// drill`, no options), without its header comments.
    const KICAD: &str = "T1C0.600\nT2C0.900\nT3C0.800\n%\nG90\nG05\nT2\nX17.0Y-24.0\n\
        X18.972Y-44.893\nX23.0Y-23.0\nX23.987Y-41.451\nX38.972Y-44.893\nX43.0Y-17.0\n\
        X43.987Y-41.451\nX44.0Y-23.0\nT1\nX17.0Y-20.45G85X17.0Y-21.55\nG05\n\
        X17.471Y-41.676G85X17.936Y-42.673\nG05\nX19.509Y-22.344G85X20.491Y-21.656\nG05\n\
        X20.545Y-42.332G85X21.145Y-41.293\nG05\nX37.471Y-41.676G85X37.936Y-42.673\nG05\n\
        X40.545Y-42.332G85X41.145Y-41.293\nG05\nX40.45Y-23.0G85X41.55Y-23.0\nG05\n\
        X42.344Y-20.491G85X41.656Y-19.509\nG05\nT3\nX21.934Y-37.995G85X22.659Y-37.657\nG05\n\
        X22.6Y-19.0G85X23.4Y-19.0\nG05\nX39.0Y-17.4G85X39.0Y-16.6\nG05\n\
        X41.934Y-37.995G85X42.659Y-37.657\nG05\nM30\n";

    fn same_hits(a: &[Hit], b: &[Hit]) {
        let near = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.0011;
        let same = |p: &Hit, q: &Hit| {
            (p.0 - q.0).abs() < 1e-9
                && (near(p.1, q.1) && near(p.2, q.2) || near(p.1, q.2) && near(p.2, q.1))
        };
        assert_eq!(a.len(), b.len());
        for hit in a {
            assert_eq!(b.iter().filter(|o| same(hit, o)).count(), 1, "{hit:?}");
        }
    }

    #[test]
    fn slots_are_where_kicad_drills_them() {
        let (ours, kicad) = (hits(&drill(&slotted_board())), hits(KICAD));
        assert_eq!(ours.len(), 20);
        same_hits(&ours, &kicad);
    }

    /// The same board with y down gives the mirror image, and turned back it
    /// gives the same file again.
    #[test]
    fn slots_turn_with_the_board() {
        let mut pcb = slotted_board();
        flip_board_y(&mut pcb, 0.0);
        let mirrored: Vec<Hit> = hits(KICAD)
            .into_iter()
            .map(|(d, a, b)| (d, [a[0], -a[1]], [b[0], -b[1]]))
            .collect();
        same_hits(&hits(&drill(&pcb)), &mirrored);
        flip_board_y(&mut pcb, 0.0);
        same_hits(&hits(&drill(&pcb)), &hits(KICAD));
    }

    #[test]
    fn a_hole_that_cannot_be_drilled_stops_the_file() {
        type Break = fn(&mut Pad);
        let cases: [(Break, &str); 3] = [
            (
                |p| p.drill.as_mut().unwrap().oval_height = Some(0.0),
                "usable size",
            ),
            (
                |p| p.drill.as_mut().unwrap().diameter = f64::NAN,
                "usable size",
            ),
            (|p| p.rotation = f64::NAN, "usable place"),
        ];
        for (spoil, says) in cases {
            for pad in [0, 2] {
                let mut pcb = slotted_board();
                spoil(&mut pcb.footprints[1].pads[pad]);
                let why = generate_drill_files(&pcb).unwrap_err().to_string();
                assert!(why.starts_with("J2 pad") && why.contains(says), "{why}");
            }
        }
        for pad in [0, 2] {
            let mut pcb = slotted_board();
            pcb.footprints[1].pads[pad].drill = None;
            let why = generate_drill_files(&pcb).unwrap_err().to_string();
            assert!(why.contains("missing on this board: J2 "), "{why}");
            assert!(why.contains("import the original KiCad file again"));
        }
        // A surface pad has no hole to miss.
        let mut pcb = slotted_board();
        let pad = &mut pcb.footprints[1].pads[0];
        (pad.pad_type, pad.drill) = (PadType::SMD, None);
        assert_eq!(hits(&drill(&pcb)).len(), 19);
    }
}
