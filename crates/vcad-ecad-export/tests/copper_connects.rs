//! Follows the copper in the finished Gerber and drill files from pad to pad and
//! compares it with the nets of the board. DRC judges the board; this judges the
//! files, so copper that only the export adds or loses shows here. It runs over
//! made-up boards and over every example board in the repository.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use vcad_ecad_export::excellon::generate_drill_files;
use vcad_ecad_export::gerber::write_gerber_layer;
use vcad_ecad_pcb::drc::{check_drc, net_copper_islands, DrcRuleType};
use vcad_ir::ecad::{Pcb, PcbLayer};
use vcad_ir::Vec2;

mod reader;
use reader::{near, read, Shape};

/// Cells per millimetre.
const FINE: f64 = 40.0;

/// How far the drawing grid is moved, in cells. Every board is judged at all of
/// these, half a cell apart. The odd start keeps the grid points off the edges
/// of the copper, which mostly lie on round numbers: there rounding would decide.
const SHIFTS: [(f64, f64); 4] = [(0.13, 0.13), (0.63, 0.13), (0.13, 0.63), (0.63, 0.63)];

/// A joint that fits into a circle of this radius (mm) is too thin to judge.
const THIN: f64 = 0.03;

/// The board's area in cells.
struct Grid {
    from: Vec2,
    w: usize,
    h: usize,
}

impl Grid {
    fn new(pcb: &Pcb, shift: (f64, f64)) -> Self {
        let edge = &pcb.outline.vertices;
        let low = |f: fn(&Vec2) -> f64| edge.iter().map(f).fold(f64::INFINITY, f64::min) - 1.0;
        let high = |f: fn(&Vec2) -> f64| edge.iter().map(f).fold(f64::NEG_INFINITY, f64::max) + 1.0;
        let from = Vec2::new(low(|v| v.x) - shift.0 / FINE, low(|v| v.y) - shift.1 / FINE);
        let cells = |len: f64| (len * FINE).ceil() as usize;
        Self {
            from,
            w: cells(high(|v| v.x) - from.x),
            h: cells(high(|v| v.y) - from.y),
        }
    }

    fn column(&self, x: f64) -> usize {
        (((x - self.from.x) * FINE) as usize).min(self.w - 1)
    }

    fn row(&self, y: f64) -> usize {
        (((y - self.from.y) * FINE) as usize).min(self.h - 1)
    }

    fn at(&self, p: Vec2) -> usize {
        self.row(p.y) * self.w + self.column(p.x)
    }

    fn x(&self, column: usize) -> f64 {
        self.from.x + (column as f64 + 0.5) / FINE
    }

    fn y(&self, row: usize) -> f64 {
        self.from.y + (row as f64 + 0.5) / FINE
    }

    fn paint(&self, out: &mut [bool], dark: bool, shape: &Shape) {
        match shape {
            Shape::Contour(ring) => {
                let ys = || ring.iter().map(|p| p.y);
                let low = ys().fold(f64::INFINITY, f64::min);
                let high = ys().fold(f64::NEG_INFINITY, f64::max);
                for j in self.row(low)..=self.row(high) {
                    let y = self.y(j);
                    let mut cuts: Vec<f64> = (0..ring.len())
                        .map(|i| (ring[i], ring[(i + 1) % ring.len()]))
                        .filter(|(a, b)| (a.y > y) != (b.y > y))
                        .map(|(a, b)| a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x))
                        .collect();
                    cuts.sort_by(f64::total_cmp);
                    for pair in cuts.as_chunks::<2>().0 {
                        for i in self.column(pair[0])..=self.column(pair[1]) {
                            if self.x(i) > pair[0] && self.x(i) < pair[1] {
                                out[j * self.w + i] = dark;
                            }
                        }
                    }
                }
            }
            Shape::Stroke(a, b, r) => {
                for j in self.row(a.y.min(b.y) - r)..=self.row(a.y.max(b.y) + r) {
                    for i in self.column(a.x.min(b.x) - r)..=self.column(a.x.max(b.x) + r) {
                        if near(*a, *b, Vec2::new(self.x(i), self.y(j)), *r) {
                            out[j * self.w + i] = dark;
                        }
                    }
                }
            }
        }
    }

    /// Number the separate pieces of copper from `next` on; 0 is no copper.
    fn pieces(&self, copper: &[bool], next: &mut usize) -> Vec<usize> {
        let mut out = vec![0; copper.len()];
        for start in 0..copper.len() {
            if !copper[start] || out[start] != 0 {
                continue;
            }
            *next += 1;
            out[start] = *next;
            let mut open = vec![start];
            while let Some(k) = open.pop() {
                let (i, j) = (k % self.w, k / self.w);
                let mut step = |ok: bool, to: usize| {
                    if ok && copper[to] && out[to] == 0 {
                        out[to] = *next;
                        open.push(to);
                    }
                };
                step(i > 0, k.wrapping_sub(1));
                step(i + 1 < self.w, k + 1);
                step(j > 0, k.wrapping_sub(self.w));
                step(j + 1 < self.h, k + self.w);
            }
        }
        out
    }
}

fn find(root: &[usize], mut k: usize) -> usize {
    while root[k] != k {
        k = root[k];
    }
    k
}

/// What the files connect: the pieces of copper each net's pads and vias stand
/// on, joined through the drilled holes. A pad without a net counts as a net of
/// its own. `dots` (centre, radius, copper or not) are drawn over the files first;
/// what stands on a dot without copper is left out.
fn pieces_of_nets(
    pcb: &Pcb,
    shift: (f64, f64),
    dots: &[(Vec2, f64, bool)],
) -> BTreeMap<String, BTreeSet<usize>> {
    let grid = Grid::new(pcb, shift);
    let mut next = 0;
    let layers: Vec<(PcbLayer, Vec<usize>)> = pcb
        .copper_stack()
        .into_iter()
        .map(|layer| {
            let mut text = Vec::new();
            write_gerber_layer(&mut text, pcb, layer).unwrap();
            let mut copper = vec![false; grid.w * grid.h];
            for (dark, shape) in read(&String::from_utf8(text).unwrap()) {
                grid.paint(&mut copper, dark, &shape);
            }
            for (at, r, dark) in dots {
                grid.paint(&mut copper, *dark, &Shape::Stroke(*at, *at, *r));
            }
            (layer, grid.pieces(&copper, &mut next))
        })
        .collect();

    let mut root: Vec<usize> = (0..=next).collect();
    let depth = |l: PcbLayer| l.copper_position().unwrap();
    for (_, text) in generate_drill_files(pcb).unwrap() {
        let span = text.lines().find_map(|l| l.split_once("SPAN=")).unwrap().1;
        let named = |name: &str| {
            let name = name.replace('_', "");
            serde_json::from_value::<PcbLayer>(json!(name)).unwrap()
        };
        let (top, bottom) = span.split_once(',').unwrap();
        let through = depth(named(top))..=depth(named(bottom));
        for hit in text.lines().filter_map(|l| l.strip_prefix('X')) {
            let (x, y) = hit.split_once('Y').unwrap();
            let at = grid.at(Vec2::new(x.parse().unwrap(), y.parse().unwrap()));
            let touched: Vec<usize> = layers
                .iter()
                .filter(|(l, map)| through.contains(&depth(*l)) && map[at] != 0)
                .map(|(_, map)| map[at])
                .collect();
            for pair in touched.windows(2) {
                let (a, b) = (find(&root, pair[0]), find(&root, pair[1]));
                root[a] = b;
            }
        }
    }

    let mut out: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    let mut stand = |net: &str, layer: PcbLayer, p: Vec2| {
        let Some((_, map)) = layers.iter().find(|(l, _)| *l == layer) else {
            return;
        };
        if dots
            .iter()
            .any(|(at, r, dark)| !dark && (p - *at).length() <= *r)
        {
            return;
        }
        let piece = map[grid.at(p)];
        assert_ne!(piece, 0, "no copper for {net} at {p:?} on {layer:?}");
        out.entry(net.into())
            .or_default()
            .insert(find(&root, piece));
    };
    for part in &pcb.footprints {
        let (sin, cos) = part.rotation.to_radians().sin_cos();
        for pad in &part.pads {
            let (x, y) = (pad.position.x, pad.position.y);
            let p = Vec2::new(
                part.position.x + x * cos - y * sin,
                part.position.y + x * sin + y * cos,
            );
            let alone = format!("pad {}.{} without a net", part.reference, pad.number);
            for layer in pad.layers.iter().filter(|l| l.is_copper()) {
                stand(pad.net.as_deref().unwrap_or(&alone), *layer, p);
            }
        }
    }
    for via in &pcb.vias {
        stand(&via.net, via.start_layer, via.position);
        stand(&via.net, via.end_layer, via.position);
    }
    out
}

/// Pairs of nets that stand on the same piece of copper.
fn joined(nets: &BTreeMap<String, BTreeSet<usize>>) -> BTreeSet<String> {
    let mut owner: BTreeMap<usize, &str> = BTreeMap::new();
    let mut out = BTreeSet::new();
    for (net, pieces) in nets {
        for piece in pieces {
            if let Some(other) = owner.insert(*piece, net) {
                out.insert(format!("{other}+{net}"));
            }
        }
    }
    out
}

/// Where the files may differ from the nets.
#[derive(Default)]
struct Expected<'a> {
    /// Nets that meet on purpose, and where: centre and radius. They may join
    /// there and nowhere else.
    meet: &'a [(&'a [&'a str], (f64, f64), f64)],
    /// Joints too thin to judge, by net and place: whether they show depends on
    /// where the grid falls, so they count neither as whole nor as broken.
    thin: &'a [(&'a str, (f64, f64))],
}

/// The files join no two nets, and each net is in as many pieces as DRC finds
/// on the board, wherever the grid falls.
fn assert_files_match(pcb: &Pcb, name: &str, expected: &Expected) {
    let thin: Vec<Vec2> = expected
        .thin
        .iter()
        .map(|(_, (x, y))| Vec2::new(*x, *y))
        .collect();
    let bridges: Vec<_> = thin.iter().map(|at| (*at, 0.05, true)).collect();
    for shift in SHIFTS {
        assert_match_at(pcb, name, expected.meet, shift, &bridges);
        let whole = pieces_of_nets(pcb, shift, &bridges);
        for ((net, _), at) in expected.thin.iter().zip(&thin) {
            let without = pieces_of_nets(pcb, shift, &[(*at, THIN, false)]);
            assert!(
                without[*net].len() > whole[*net].len(),
                "{name}: the joint of {net} at {at:?} can be judged now"
            );
        }
    }
}

fn assert_match_at(
    pcb: &Pcb,
    name: &str,
    meet: &[(&[&str], (f64, f64), f64)],
    shift: (f64, f64),
    bridges: &[(Vec2, f64, bool)],
) {
    let nets = pieces_of_nets(pcb, shift, bridges);
    if meet.is_empty() {
        assert_eq!(
            joined(&nets),
            BTreeSet::new(),
            "{name}: nets the files join"
        );
    } else {
        // They do meet, and with the copper of that place gone nothing does.
        for pair in joined(&nets) {
            let known = meet
                .iter()
                .any(|(meet, ..)| pair.split('+').all(|n| meet.contains(&n)));
            assert!(known, "{name}: the files join {pair}");
        }
        for (meet, ..) in meet {
            let common = meet
                .iter()
                .map(|n| nets[*n].clone())
                .reduce(|a, b| &a & &b)
                .unwrap();
            assert!(!common.is_empty(), "{name}: {meet:?} don't meet");
        }
        let places: Vec<(Vec2, f64, bool)> = meet
            .iter()
            .map(|(_, (x, y), r)| (Vec2::new(*x, *y), *r, false))
            .collect();
        let apart = pieces_of_nets(pcb, shift, &places);
        assert_eq!(joined(&apart), BTreeSet::new(), "{name}: joined elsewhere");
    }

    let mut wrong = Vec::new();
    for (net, pieces) in nets
        .iter()
        .filter(|(n, _)| pcb.nets.iter().any(|m| m.id == **n))
    {
        // Copper without a pad or via isn't counted: it can't be followed.
        let on_board = net_copper_islands(pcb, net)
            .iter()
            .filter(|i| !i.pads.is_empty() || !i.vias.is_empty())
            .count();
        if pieces.len() != on_board {
            wrong.push(format!("{net}: {} pieces, DRC {on_board}", pieces.len()));
        }
    }
    assert!(wrong.is_empty(), "{name}, grid at {shift:?}: {wrong:?}");
}

/// A made-up board: DRC finds no short and nothing too close, and the files
/// leave exactly the nets in `open` open.
fn assert_made_up(pcb: &Pcb, open: &[&str], name: &str) {
    let wrong: Vec<String> = check_drc(pcb)
        .into_iter()
        .filter(|v| matches!(v.rule, DrcRuleType::Clearance | DrcRuleType::Short))
        .map(|v| v.message)
        .collect();
    assert!(wrong.is_empty(), "{name}: {wrong:?}");
    assert_files_match(pcb, name, &Expected::default());
    let split: Vec<String> = pieces_of_nets(pcb, SHIFTS[0], &[])
        .into_iter()
        .filter(|(_, pieces)| pieces.len() > 1)
        .map(|(net, _)| net)
        .collect();
    assert_eq!(split, open, "{name}: open nets");
}

/// Every `.vcad` file below `dir`.
fn documents(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "node_modules") {
                documents(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "vcad") {
            out.push(path);
        }
    }
}

/// Every board in the examples, the Mac app's samples and the docs. A new one is
/// picked up by itself.
#[test]
fn every_example_board() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["examples", "apple/VcadApp/Samples", "docs"] {
        documents(&repo.join(dir), &mut files);
    }
    files.sort();
    // The wye's star point: the three phases end in the neutral.
    let star: &[(&[&str], (f64, f64), f64)] =
        &[(&["PHA", "PHB", "PHC", "WIND_N"], (46.691, 27.715), 2.95)];
    let mut seen = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let Ok(doc) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let nodes = doc["nodes"].as_object().into_iter().flatten();
        for board in nodes.filter_map(|(_, n)| n["op"].get("board")) {
            let pcb: Pcb = serde_json::from_value(board.clone()).unwrap();
            let name = file.file_name().unwrap().to_str().unwrap();
            let expected = match name {
                "stator-v3.vcad" | "pcb-stator.vcad" => Expected {
                    meet: star,
                    ..Expected::default()
                },
                // The track covers its pad on R4 by 0.004 mm only.
                "ice-viz.vcad" | "fpga-board.vcad" => Expected {
                    thin: &[("USB_DN_J", (8.1, 27.05))],
                    ..Expected::default()
                },
                _ => Expected::default(),
            };
            assert_files_match(&pcb, name, &expected);
            seen += 1;
        }
    }
    assert!(seen >= 6, "only {seen} example boards found");
}

fn board(parts: Vec<Value>, tracks: Vec<Value>, vias: Vec<Value>, zones: Vec<Value>) -> Pcb {
    let nets: Vec<Value> = ["GND", "PWR", "A", "B", "C"]
        .iter()
        .map(|n| json!({"id": n, "name": n}))
        .collect();
    serde_json::from_value(json!({
        "outline": {"vertices": area(0.0, 24.0), "thickness": 1.6},
        "stackup": {"layers": [{"layer": "FCu"}, {"layer": "In1Cu"}, {"layer": "BCu"}]},
        "nets": nets,
        "rules": {
            "defaultRules": {"name": "Default", "traceWidth": 0.2, "clearance": 0.2,
                             "viaDiameter": 0.8, "viaDrill": 0.4},
            "edgeClearance": 0.3, "holeToHole": 0.3, "minAnnularRing": 0.15, "minDrill": 0.2
        },
        "footprints": parts, "traces": tracks, "vias": vias, "zones": zones
    }))
    .unwrap()
}

fn area(from: f64, to: f64) -> Value {
    json!([{"x":from,"y":from},{"x":to,"y":from},{"x":to,"y":to},{"x":from,"y":to}])
}

fn zone(net: &str, layer: &str) -> Value {
    json!({"outline": area(0.5, 23.5), "net": net, "layer": layer, "clearance": 0.2})
}

fn part(name: &str, x: f64, y: f64, turn: f64, pads: Vec<Value>) -> Value {
    json!({"ref": name, "value": "", "footprintName": "made-up",
           "position": {"x": x, "y": y}, "rotation": turn, "pads": pads})
}

/// A plated 1.7 mm header pin.
fn pin(number: &str, net: &str, x: f64, y: f64) -> Value {
    json!({"number": number, "padType": "THT", "position": {"x": x, "y": y}, "net": net,
           "shape": {"type": "Circle", "diameter": 1.7}, "drill": {"diameter": 1.0},
           "layers": ["FCu", "In1Cu", "BCu"]})
}

fn land(number: &str, net: &str, x: f64, y: f64, shape: Value) -> Value {
    json!({"number": number, "padType": "SMD", "position": {"x": x, "y": y}, "net": net,
           "shape": shape, "layers": ["FCu"]})
}

fn track(net: &str, layer: &str, from: (f64, f64), to: (f64, f64)) -> Value {
    json!({"start": {"x": from.0, "y": from.1}, "end": {"x": to.0, "y": to.1},
           "width": 0.2, "layer": layer, "net": net})
}

fn via(net: &str, x: f64, y: f64, to: &str) -> Value {
    json!({"position": {"x": x, "y": y}, "diameter": 0.8, "drill": 0.4,
           "startLayer": "FCu", "endLayer": to, "net": net})
}

/// Tracks that run through a pour into round pins and vias on both sides, with
/// a blind via to the inner layer.
#[test]
fn tracks_pins_and_vias_in_a_pour() {
    let header = |name: &str, x: f64| {
        part(
            name,
            x,
            8.0,
            0.0,
            vec![
                pin("1", "GND", 0.0, 0.0),
                pin("2", "A", 0.0, 2.54),
                pin("3", "B", 0.0, 5.08),
                pin("4", "C", 0.0, 7.62),
            ],
        )
    };
    let tracks = vec![
        track("A", "FCu", (3.0, 10.54), (21.0, 10.54)),
        track("B", "FCu", (3.0, 13.08), (10.0, 14.0)),
        track("B", "BCu", (10.0, 14.0), (21.0, 13.08)),
        track("C", "FCu", (3.0, 15.62), (8.0, 18.0)),
        track("C", "In1Cu", (8.0, 18.0), (21.0, 15.62)),
    ];
    let vias = vec![via("B", 10.0, 14.0, "BCu"), via("C", 8.0, 18.0, "In1Cu")];
    let pours = vec![zone("GND", "FCu"), zone("GND", "BCu")];
    let whole = board(
        vec![header("J1", 3.0), header("J2", 21.0)],
        tracks.clone(),
        vias.clone(),
        pours.clone(),
    );
    assert_made_up(&whole, &[], "pours");

    // Without its back track B is open, in the files as on the board.
    let mut cut = whole;
    cut.traces.remove(2);
    assert_made_up(&cut, &["B"], "pours, one track missing");
}

/// Wide lands in a pour, square, rounded and long, at several angles.
#[test]
fn wide_lands_in_a_pour() {
    let shapes = [
        json!({"type": "Rect", "width": 3.5, "height": 1.5}),
        json!({"type": "RoundRect", "width": 3.5, "height": 1.5, "cornerRatio": 0.25}),
        json!({"type": "Oval", "width": 3.5, "height": 1.5}),
    ];
    for shape in &shapes {
        for turn in [0.0, 37.0, 90.0] {
            let one = |name: &str, net: &str, x: f64, y: f64| {
                part(
                    name,
                    x,
                    y,
                    turn,
                    vec![land("1", net, 0.0, 0.0, shape.clone())],
                )
            };
            let pcb = board(
                vec![
                    one("R1", "A", 5.0, 6.0),
                    one("R2", "A", 18.0, 9.0),
                    one("R3", "PWR", 5.0, 14.0),
                    one("R4", "PWR", 18.0, 18.0),
                ],
                vec![track("A", "FCu", (5.0, 6.0), (18.0, 9.0))],
                vec![],
                vec![zone("PWR", "FCu")],
            );
            assert_made_up(&pcb, &[], &format!("{shape} at {turn}"));
        }
    }
}

/// No pour: a track of another net runs just clear of a pin and of the track
/// that leaves it.
#[test]
fn a_track_close_to_a_pin() {
    let pcb = board(
        vec![
            part("J1", 12.0, 12.0, 0.0, vec![pin("1", "A", 0.0, 0.0)]),
            part("J2", 4.0, 12.0, 0.0, vec![pin("1", "A", 0.0, 0.0)]),
            part("J3", 10.9, 4.0, 0.0, vec![pin("1", "B", 0.0, 0.0)]),
            part("J4", 6.0, 8.0, 0.0, vec![pin("1", "B", 0.0, 0.0)]),
        ],
        vec![
            track("A", "FCu", (4.0, 12.0), (12.0, 12.0)),
            // Its end is 0.2 mm from the pin and from A's track.
            track("B", "FCu", (10.9, 4.0), (10.9, 11.59)),
            track("B", "FCu", (10.9, 11.59), (6.0, 11.59)),
            track("B", "FCu", (6.0, 11.59), (6.0, 8.0)),
        ],
        vec![],
        vec![],
    );
    assert_made_up(&pcb, &[], "close track");
}
