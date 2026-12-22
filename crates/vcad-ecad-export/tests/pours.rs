//! Copper pours in the Gerber files, read the way the format defines it: every
//! contour of a region is filled on its own, and clear polarity removes what was
//! written before it (Gerber layer format 2024.05, 4.10 and 4.10.4.6). The copper
//! that is left has to be exactly the copper `fill_zones` poured, plus the
//! tracks, vias, pads and teardrops. All boards here are made up.

use serde_json::{json, Value};
use vcad_ecad_export::gerber::{generate_gerbers, write_gerber_layer};
use vcad_ecad_pcb::{fill_zones, generate_teardrops};
use vcad_ir::ecad::{Pcb, PcbLayer, Via};
use vcad_ir::Vec2;

fn inside(ring: &[Vec2], p: Vec2) -> bool {
    let mut c = false;
    for (i, a) in ring.iter().enumerate() {
        let b = ring[(i + 1) % ring.len()];
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            c = !c;
        }
    }
    c
}

fn near(a: Vec2, b: Vec2, p: Vec2, r: f64) -> bool {
    let (d, q) = (
        Vec2::new(b.x - a.x, b.y - a.y),
        Vec2::new(p.x - a.x, p.y - a.y),
    );
    let len = d.x * d.x + d.y * d.y;
    let t = if len > 0.0 {
        ((q.x * d.x + q.y * d.y) / len).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (q.x - t * d.x).hypot(q.y - t * d.y) <= r
}

enum Shape {
    Contour(Vec<Vec2>),
    Stroke(Vec2, Vec2, f64),
}

/// What the file paints, in order: dark or clear, and the shape. Knows round
/// pens only.
fn read(text: &str) -> Vec<(bool, Shape)> {
    let (mut out, mut region) = (Vec::new(), None::<Vec<Vec<Vec2>>>);
    let (mut dark, mut pen, mut at) = (true, 0.0, Vec2::new(0.0, 0.0));
    let mut pens = std::collections::HashMap::new();
    for line in text.lines() {
        let xy = |s: &str| {
            let (x, y) = s[1..].split_once('Y').unwrap();
            Vec2::new(
                x.parse::<f64>().unwrap() / 1e6,
                y.parse::<f64>().unwrap() / 1e6,
            )
        };
        if let Some(d) = line.strip_prefix("%ADD") {
            let (code, size) = d.split_once("C,").expect("round pens only");
            let size: f64 = size.trim_end_matches("*%").parse().unwrap();
            pens.insert(code.to_string(), size / 2.0);
        } else if line.starts_with("%LP") {
            dark = line == "%LPD*%";
        } else if line == "G36*" {
            region = Some(Vec::new());
        } else if line == "G37*" {
            let contours = region.take().unwrap();
            out.extend(contours.into_iter().map(|c| (dark, Shape::Contour(c))));
        } else if let Some(code) = line.strip_prefix('D') {
            pen = pens[code.trim_end_matches('*')];
        } else if line.starts_with('X') {
            let to = xy(&line[..line.len() - 4]);
            match (&line[line.len() - 4..], &mut region) {
                ("D02*", Some(r)) => r.push(vec![to]),
                ("D01*", Some(r)) => r.last_mut().unwrap().push(to),
                ("D02*", None) => {}
                ("D01*", None) => out.push((dark, Shape::Stroke(at, to, pen))),
                ("D03*", None) => out.push((dark, Shape::Stroke(to, to, pen))),
                other => panic!("{other:?}"),
            }
            at = to;
        }
    }
    out
}

fn copper(ops: &[(bool, Shape)], p: Vec2) -> bool {
    ops.iter()
        .rev()
        .find(|(_, s)| match s {
            Shape::Contour(c) => inside(c, p),
            Shape::Stroke(a, b, r) => near(*a, *b, p, *r),
        })
        .is_some_and(|(dark, _)| *dark)
}

fn front(pcb: &Pcb) -> Vec<(bool, Shape)> {
    painted(pcb, PcbLayer::FCu)
}

fn painted(pcb: &Pcb, layer: PcbLayer) -> Vec<(bool, Shape)> {
    let mut buf = Vec::new();
    write_gerber_layer(&mut buf, pcb, layer).unwrap();
    read(&String::from_utf8(buf).unwrap())
}

/// Compare file and board on a grid. Points on a shape's very edge are skipped:
/// a neighbour 2 µm away gives the other answer there.
fn assert_copper_matches(pcb: &Pcb, name: &str) {
    let ops = front(pcb);
    let (fills, tears) = (fill_zones(pcb), generate_teardrops(pcb));
    let want = |p: Vec2| {
        fills
            .iter()
            .any(|f| f.polygons.iter().filter(|r| inside(r, p)).count() % 2 == 1)
            || tears.iter().any(|t| inside(&t.polygon, p))
            || pcb
                .traces
                .iter()
                .any(|t| near(t.start, t.end, p, t.width / 2.0))
            || pcb
                .vias
                .iter()
                .any(|v| near(v.position, v.position, p, v.diameter / 2.0))
            || pcb.footprints.iter().any(|f| {
                f.pads.iter().any(|pad| {
                    let vcad_ir::ecad::PadShape::Custom { vertices } = &pad.shape else {
                        panic!("custom pads only");
                    };
                    let q = Vec2::new(
                        p.x - f.position.x - pad.position.x,
                        p.y - f.position.y - pad.position.y,
                    );
                    inside(vertices, q)
                })
            })
    };
    let (mut dark, mut bare) = (0, 0);
    for i in 0..400 {
        for j in 0..400 {
            let p = Vec2::new(0.0137 + i as f64 * 0.1, 0.0171 + j as f64 * 0.1);
            let expected = want(p);
            let e = 0.002;
            let on_edge = [(e, 0.0), (-e, 0.0), (0.0, e), (0.0, -e)]
                .iter()
                .any(|(x, y)| want(Vec2::new(p.x + x, p.y + y)) != expected);
            if on_edge {
                continue;
            }
            assert_eq!(copper(&ops, p), expected, "{name}: copper at {p:?}");
            if expected {
                dark += 1;
            } else {
                bare += 1;
            }
        }
    }
    assert!(
        dark > 1000 && bare > 1000,
        "{name}: {dark} dark, {bare} bare"
    );
}

fn square(from: f64, to: f64) -> Value {
    json!([{"x":from,"y":from},{"x":to,"y":from},{"x":to,"y":to},{"x":from,"y":to}])
}

fn zone(net: &str, outline: Value, holes: Value) -> Value {
    json!({"outline": outline, "holes": holes, "net": net, "layer": "FCu", "clearance": 0.3})
}

fn via(net: &str, x: f64, y: f64) -> Value {
    json!({"position": {"x": x, "y": y}, "diameter": 1.0, "drill": 0.4,
           "startLayer": "FCu", "endLayer": "BCu", "net": net})
}

fn track(net: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> Value {
    json!({"start": {"x": x0, "y": y0}, "end": {"x": x1, "y": y1},
           "width": 0.3, "layer": "FCu", "net": net})
}

fn board(zones: Vec<Value>, vias: Vec<Value>, traces: Vec<Value>) -> Pcb {
    let nets: Vec<Value> = ["A", "B", "C"]
        .iter()
        .map(|n| json!({"id": n, "name": n}))
        .collect();
    serde_json::from_value(json!({
        "outline": {"vertices": square(0.0, 40.0), "thickness": 1.6},
        "stackup": {"layers": [{"layer": "FCu"}, {"layer": "BCu"}]},
        "nets": nets,
        "rules": {
            "defaultRules": {"name": "Default", "traceWidth": 0.3, "clearance": 0.2,
                             "viaDiameter": 1.0, "viaDrill": 0.4},
            "edgeClearance": 0.5, "holeToHole": 0.5, "minAnnularRing": 0.15, "minDrill": 0.2
        },
        "zones": zones, "vias": vias, "traces": traces
    }))
    .unwrap()
}

/// Three pours, each in a gap of the one before, listed in every order.
#[test]
fn a_pour_inside_a_pour_survives_in_any_order() {
    let zones = [
        zone("A", square(1.0, 39.0), json!([square(8.0, 32.0)])),
        zone("B", square(9.0, 31.0), json!([square(14.0, 26.0)])),
        zone("C", square(15.0, 25.0), json!([])),
    ];
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let pcb = board(
            order.iter().map(|&i| zones[i].clone()).collect(),
            vec![
                via("B", 20.0, 20.0),
                via("C", 11.5, 20.0),
                via("A", 4.0, 20.0),
            ],
            vec![],
        );
        assert_copper_matches(&pcb, &format!("{order:?}"));
        let ops = front(&pcb);
        for at in [4.0, 11.0, 17.0] {
            assert!(
                copper(&ops, Vec2::new(at, 10.0 + at / 2.0)),
                "{order:?}: {at}"
            );
        }
    }
}

/// A closed loop of track cuts an island out of a pour. It is a second piece of
/// the same pour, in the gap of the first.
#[test]
fn an_island_in_a_pours_own_gap_survives() {
    let pcb = board(
        vec![zone("A", square(1.0, 39.0), json!([]))],
        vec![via("A", 20.0, 20.0), via("B", 12.0, 12.0)],
        vec![
            track("B", 12.0, 12.0, 28.0, 12.0),
            track("B", 28.0, 12.0, 28.0, 28.0),
            track("B", 28.0, 28.0, 12.0, 28.0),
            track("B", 12.0, 28.0, 12.0, 12.0),
        ],
    );
    assert_copper_matches(&pcb, "island");
    let ops = front(&pcb);
    assert!(copper(&ops, Vec2::new(16.0, 16.0)), "the island");
    assert!(copper(&ops, Vec2::new(5.0, 5.0)), "the plane");
    assert!(
        !copper(&ops, Vec2::new(12.35, 20.0)),
        "the gap between them"
    );
}

/// Other nets' copper stands in the pour's gaps, so it has to be written last.
#[test]
fn custom_pads_and_teardrops_in_a_pour_survive() {
    let mut pcb = board(
        vec![zone("A", square(1.0, 39.0), json!([]))],
        vec![via("B", 28.0, 10.0)],
        vec![track("B", 10.0, 10.0, 28.0, 10.0)],
    );
    pcb.footprints = serde_json::from_value(json!([{
        "ref": "U1", "value": "", "footprintName": "made-up",
        "position": {"x": 10.0, "y": 10.0},
        "pads": [{
            "number": "1", "padType": "SMD", "position": {"x": 0.0, "y": 0.0},
            "shape": {"type": "Custom", "vertices": [
                {"x": -2.0, "y": -1.0}, {"x": 2.0, "y": -1.0}, {"x": 0.0, "y": 3.0}]},
            "net": "B", "layers": ["FCu"]
        }]
    }]))
    .unwrap();
    assert!(
        generate_teardrops(&pcb).len() >= 2,
        "teardrops at both ends"
    );
    assert_copper_matches(&pcb, "custom pad");
    let ops = front(&pcb);
    assert!(copper(&ops, Vec2::new(10.0, 12.5)), "tip of the pad");
    assert!(!copper(&ops, Vec2::new(10.0, 13.2)), "gap around it");
}

/// Two overlapping zones with a hand-made hole each, in either order.
fn two_zones(first: &str, second: &str) -> Pcb {
    board(
        vec![
            zone(
                first,
                square(1.0, 25.0),
                json!([square(4.0, 7.0), square(16.0, 18.0)]),
            ),
            zone(
                second,
                square(15.0, 39.0),
                json!([square(20.0, 22.0), square(30.0, 34.0)]),
            ),
        ],
        // One via of another net where both zones are, one in each alone.
        vec![
            via("C", 23.5, 23.5),
            via("C", 11.0, 11.0),
            via("C", 28.0, 28.0),
        ],
        vec![],
    )
}

/// Each zone's own holes stay open where the other zone has no copper, and are
/// covered where it has. The gaps around other nets' vias stay everywhere.
#[test]
fn overlapping_pours_of_one_net_are_merged() {
    let pcb = two_zones("A", "A");
    assert_copper_matches(&pcb, "one net");
    let ops = front(&pcb);
    for at in [5.5, 32.0] {
        assert!(!copper(&ops, Vec2::new(at, at)), "hole at {at} was filled");
    }
    for at in [17.0, 21.0] {
        assert!(
            copper(&ops, Vec2::new(at, at)),
            "copper at {at} was cleared"
        );
    }
    for v in &pcb.vias {
        assert_bare_around(&ops, v);
    }
}

#[test]
fn overlapping_pours_of_two_nets_are_refused() {
    for (a, b) in [("A", "B"), ("B", "A")] {
        let error = generate_gerbers(&two_zones(a, b)).unwrap_err().to_string();
        assert!(
            error.contains(&format!("\"{a}\" and \"{b}\" on FCu")),
            "{error}"
        );
        assert!(error.contains("from KiCad"), "{error}");
    }
    // A net tie joins them on purpose.
    let mut tied = two_zones("A", "B");
    tied.net_ties = serde_json::from_value(json!([{"nets": ["A", "B"]}])).unwrap();
    assert_copper_matches(&tied, "tied nets");
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Value {
    json!([{"x":x0,"y":y0},{"x":x1,"y":y0},{"x":x1,"y":y1},{"x":x0,"y":y1}])
}

/// Two pours that share one edge, or one corner, and nothing else.
#[test]
fn pours_that_only_touch() {
    let edge = rect(20.0, 1.0, 39.0, 20.0);
    let corner = rect(20.0, 20.0, 39.0, 39.0);
    for (name, second) in [("edge", edge), ("corner", corner)] {
        let two = |net: &str| {
            board(
                vec![
                    zone("A", rect(1.0, 1.0, 20.0, 20.0), json!([])),
                    zone(net, second.clone(), json!([])),
                ],
                vec![
                    via("C", 10.0, 10.0),
                    via("C", 30.0, 15.0),
                    via("C", 30.0, 30.0),
                ],
                vec![],
            )
        };
        assert_copper_matches(&two("A"), name);
        let error = generate_gerbers(&two("B")).unwrap_err().to_string();
        assert!(error.contains("touch or overlap"), "{name}: {error}");
    }
    // One net: no seam where they meet.
    let pcb = board(
        vec![
            zone("A", rect(1.0, 1.0, 20.0, 20.0), json!([])),
            zone("A", rect(20.0, 1.0, 39.0, 20.0), json!([])),
        ],
        vec![],
        vec![],
    );
    let ops = front(&pcb);
    assert_eq!(ops.len(), 1, "one outline");
    // A gap of 0.01 mm is still a gap; DRC judges whether it is wide enough.
    let apart = board(
        vec![
            zone("A", rect(1.0, 1.0, 20.0, 20.0), json!([])),
            zone("B", rect(20.01, 1.0, 39.0, 20.0), json!([])),
        ],
        vec![],
        vec![],
    );
    assert!(generate_gerbers(&apart).is_ok());
}

/// A 0.1 mm neck between two pours' gaps, and a pour that ends 0.01 mm from
/// another net's: painting takes nothing away from either.
#[test]
fn painting_does_not_thin_a_neck() {
    let hole = |x0: f64, x1: f64| rect(x0, 5.0, x1, 35.0);
    let inner = |x0: f64, x1: f64| rect(x0, 5.01, x1, 34.99);
    let pcb = board(
        vec![
            zone(
                "A",
                square(1.0, 39.0),
                json!([hole(5.0, 19.95), hole(20.05, 35.0)]),
            ),
            zone("B", inner(5.01, 19.94), json!([])),
            zone("B", inner(20.06, 34.99), json!([])),
        ],
        vec![],
        vec![],
    );
    for pcb in [&pcb, &reversed(&pcb)] {
        let ops = front(pcb);
        for i in 0..300 {
            let y = 5.05 + f64::from(i) * 0.0997;
            for x in [19.951, 20.0, 20.049, 19.939, 20.061] {
                assert!(copper(&ops, Vec2::new(x, y)), "copper gone at {x}, {y}");
            }
            for x in [19.945, 20.055] {
                assert!(!copper(&ops, Vec2::new(x, y)), "short at {x}, {y}");
            }
        }
    }
}

fn reversed(pcb: &Pcb) -> Pcb {
    let mut pcb = pcb.clone();
    pcb.zones.reverse();
    pcb
}

fn assert_bare_around(ops: &[(bool, Shape)], via: &Via) {
    let v = via.position;
    assert!(copper(ops, v), "the via at {v:?}");
    for (dx, dy) in [(0.65, 0.0), (-0.65, 0.0), (0.0, 0.65), (0.0, -0.65)] {
        let p = Vec2::new(v.x + dx, v.y + dy);
        assert!(!copper(ops, p), "copper at {p:?}, next to the via");
    }
}

/// Every via of another net keeps its gap, with the file read by the rule.
#[test]
fn a_pour_does_not_touch_other_nets_vias() {
    let spots = [(8.0, 8.0), (20.0, 12.0), (31.0, 30.0)];
    let pcb = board(
        vec![zone("A", square(1.0, 39.0), json!([]))],
        spots.iter().map(|&(x, y)| via("B", x, y)).collect(),
        vec![],
    );
    assert_copper_matches(&pcb, "vias");
    let ops = front(&pcb);
    pcb.vias.iter().for_each(|v| assert_bare_around(&ops, v));
}

// ---------------------------------------------------------------------------
// The board's edge
// ---------------------------------------------------------------------------

fn fixture(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    std::fs::read_to_string(format!("{dir}{name}")).unwrap()
}

/// What KiCad 10.0.9 paints, in board coordinates.
fn kicad(name: &str) -> Vec<(bool, Shape)> {
    kicad_plot(&format!("pour_edge/{name}-F_Cu.gbr"))
}

fn kicad_plot(file: &str) -> Vec<(bool, Shape)> {
    let up = |p: Vec2| Vec2::new(p.x, -p.y);
    read(&fixture(file))
        .into_iter()
        .map(|(dark, shape)| {
            let shape = match shape {
                Shape::Contour(c) => Shape::Contour(c.into_iter().map(up).collect()),
                Shape::Stroke(a, b, r) => Shape::Stroke(up(a), up(b), r),
            };
            (dark, shape)
        })
        .collect()
}

/// A rectangular cutout, and a slot 2 mm wide with round ends.
fn cutouts() -> Value {
    let end = |x: f64, from: f64| {
        (0..=16).map(move |i| {
            let a = (from + f64::from(i) * 180.0 / 16.0).to_radians();
            json!({"x": x + a.cos(), "y": 21.0 + a.sin()})
        })
    };
    let slot: Vec<Value> = end(32.0, -90.0).chain(end(24.0, 90.0)).collect();
    json!([rect(10.0, 12.0, 16.0, 20.0), slot])
}

/// The boards of `fixtures/pour_edge`, made in vcad: 40 x 30 mm, the pour's
/// outline `past` mm outside the edge.
fn edge_board(past: f64, cutouts: Value) -> Pcb {
    let mut pcb = board(
        vec![zone(
            "A",
            rect(-past, -past, 40.0 + past, 30.0 + past),
            json!([]),
        )],
        vec![via("A", 6.0, 6.0), via("B", 34.0, 6.0)],
        vec![],
    );
    pcb.vias.iter_mut().for_each(|v| v.diameter = 0.8);
    pcb.outline.vertices = serde_json::from_value(rect(0.0, 0.0, 40.0, 30.0)).unwrap();
    pcb.outline.cutouts = serde_json::from_value(cutouts).unwrap();
    pcb
}

/// A pour drawn up to the edge or past it ends where KiCad ends it, at the
/// outline, a cutout and a slot, on boards from KiCad and boards made in vcad.
#[test]
fn a_pour_keeps_off_the_edge_like_kicads() {
    let imported = |name: &str| {
        vcad_ecad_symbols::parse_kicad_pcb(&fixture(&format!("pour_edge/{name}.kicad_pcb")))
            .unwrap()
    };
    for (name, reference, pcb) in [
        ("on, imported", "on", imported("on")),
        ("past, imported", "past", imported("past")),
        ("on, made in vcad", "on", edge_board(0.0, json!([]))),
        ("past, made in vcad", "past", edge_board(2.0, json!([]))),
        ("cutouts", "cutouts", edge_board(2.0, cutouts())),
    ] {
        assert_eq!(pcb.rules.edge_clearance, 0.5, "{name}");
        let (ours, theirs) = (front(&pcb), kicad(reference));
        // KiCad rounds the pour's corners a little, so what is less than 0.06 mm
        // from an edge of its copper doesn't count here.
        let e = 0.06;
        let mut compared = 0;
        for i in 0..=450 {
            for j in 0..=350 {
                let p = Vec2::new(-2.5137 + f64::from(i) * 0.1, -2.5171 + f64::from(j) * 0.1);
                let want = copper(&theirs, p);
                let near_edge = (0..8).any(|k| {
                    let (s, c) = (f64::from(k) * 45.0).to_radians().sin_cos();
                    copper(&theirs, Vec2::new(p.x + e * c, p.y + e * s)) != want
                });
                if !near_edge {
                    assert_eq!(copper(&ours, p), want, "{name}: copper at {p:?}");
                    compared += 1;
                }
            }
        }
        assert!(compared > 100_000, "{name}: {compared}");

        // Along straight edges the two agree to 0.002 mm: from bare to copper.
        let mut ways = vec![
            ((-3.0, 15.0), (4.0, 15.0)),
            ((43.0, 15.0), (36.0, 15.0)),
            ((20.0, -3.0), (20.0, 4.0)),
            ((20.0, 33.0), (20.0, 26.0)),
        ];
        if reference == "cutouts" {
            ways.extend([
                ((13.0, 16.0), (8.0, 16.0)),
                ((13.0, 16.0), (18.0, 16.0)),
                ((13.0, 16.0), (13.0, 10.0)),
                ((13.0, 16.0), (13.0, 22.0)),
                ((28.0, 21.0), (28.0, 18.0)),
                ((28.0, 21.0), (28.0, 24.0)),
            ]);
        }
        for (from, to) in ways {
            let start = |ops: &[(bool, Shape)]| {
                let at =
                    |t: f64| Vec2::new(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                let (mut bare, mut dark) = (0.0, 1.0);
                assert!(
                    !copper(ops, at(bare)) && copper(ops, at(dark)),
                    "{name}: {from:?}"
                );
                for _ in 0..30 {
                    let mid = (bare + dark) / 2.0;
                    *(if copper(ops, at(mid)) {
                        &mut dark
                    } else {
                        &mut bare
                    }) = mid;
                }
                at(dark)
            };
            let (v, k) = (start(&ours), start(&theirs));
            let off = (v.x - k.x).hypot(v.y - k.y);
            assert!(off < 0.002, "{name}: {v:?}, KiCad {k:?}");
        }
    }
}

/// The board's own distance counts; KiCad's default only stands in for none.
#[test]
fn the_boards_own_edge_distance_is_used() {
    for (own, expected) in [(0.2, 0.2), (1.5, 1.5), (0.0, 0.5)] {
        let mut pcb = edge_board(2.0, json!([]));
        pcb.rules.edge_clearance = own;
        let ops = front(&pcb);
        assert!(!copper(&ops, Vec2::new(expected - 0.003, 15.0)), "{own}");
        assert!(copper(&ops, Vec2::new(expected + 0.003, 15.0)), "{own}");
    }
}

// ---------------------------------------------------------------------------
// Holes drawn into a zone
// ---------------------------------------------------------------------------

/// A hole drawn into a KiCad zone has no copper in the Gerber, after import and
/// again after vcad has written the board and read it back.
#[test]
fn a_hole_drawn_into_a_kicad_zone_is_bare_in_the_gerber() {
    let line = |x0, y0, x1, y1| {
        format!("(gr_line (start {x0} {y0}) (end {x1} {y1}) (layer \"Edge.Cuts\") (width 0.05))")
    };
    let text = format!(
        r#"(kicad_pcb (version 20240108) (generator test)
  (general (thickness 1.6))
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (setup (clearance 0.2))
  (net 0 "") (net 1 "GND")
  {} {} {} {}
  (zone (net 1) (net_name "GND") (layer "F.Cu")
    (connect_pads (clearance 0.2)) (min_thickness 0.25)
    (polygon (pts (xy 2 2) (xy 38 2) (xy 38 18) (xy 2 18)))
    (polygon (pts (xy 6 6) (xy 14 6) (xy 14 14) (xy 6 14)))
    (polygon (pts (xy 24 6) (xy 34 6) (xy 24 14)))))"#,
        line(0, 0, 40, 0),
        line(40, 0, 40, 20),
        line(40, 20, 0, 20),
        line(0, 20, 0, 0),
    );
    let imported = vcad_ecad_symbols::parse_kicad_pcb(&text).unwrap();
    let again =
        vcad_ecad_symbols::parse_kicad_pcb(&vcad_ecad_symbols::write_kicad_pcb(&imported)).unwrap();
    for (name, pcb) in [("imported", &imported), ("written and read back", &again)] {
        assert_copper_matches(pcb, name);
        let ops = front(pcb);
        for (x, y) in [
            (10.0, 10.0),
            (6.1, 6.1),
            (13.9, 13.9),
            (25.0, 7.0),
            (24.5, 12.5),
        ] {
            assert!(
                !copper(&ops, Vec2::new(x, y)),
                "{name}: copper in a hole at {x}, {y}"
            );
        }
        for (x, y) in [(4.0, 10.0), (18.0, 10.0), (32.0, 12.0), (36.0, 16.0)] {
            assert!(
                copper(&ops, Vec2::new(x, y)),
                "{name}: no copper at {x}, {y}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Keepouts
// ---------------------------------------------------------------------------

/// A pour stays out of every keepout that forbids it, exactly where KiCad's
/// does: with a hole, with an arc, on one layer or two, and inside turned parts
/// on the front and the back. It ignores the ones that forbid something else.
#[test]
fn a_pour_stays_out_of_keepouts_like_kicads() {
    let pcb =
        vcad_ecad_symbols::parse_kicad_pcb(&fixture("pour_keepout/keepouts.kicad_pcb")).unwrap();
    assert_eq!(pcb.keepouts.len(), 6);
    for (layer, file, bare, dark) in [
        (
            PcbLayer::FCu,
            "F",
            // in the first ring, the arc, and U1
            [(6.0, 9.0), (22.0, 7.0), (11.7, 21.0)],
            // in the ring's hole, under the B.Cu-only one, in the no-tracks one
            [(8.0, 8.0), (33.0, 6.0), (33.0, 14.0)],
        ),
        (
            PcbLayer::BCu,
            "B",
            // the arc, the B.Cu-only one, and U2
            [(22.0, 7.0), (33.0, 6.0), (27.0, 20.3)],
            [(6.0, 9.0), (11.7, 21.0), (33.0, 14.0)],
        ),
    ] {
        let ours = painted(&pcb, layer);
        let theirs = kicad_plot(&format!("pour_keepout/keepouts-{file}_Cu.gbr"));
        for (points, want) in [(bare, false), (dark, true)] {
            for (x, y) in points {
                let p = Vec2::new(x, y);
                assert_eq!(copper(&theirs, p), want, "KiCad, {layer:?} at {p:?}");
                assert_eq!(copper(&ours, p), want, "{layer:?} at {p:?}");
            }
        }
        // KiCad rounds corners a little, see above.
        let e = 0.06;
        let mut compared = 0;
        for i in 0..400 {
            for j in 0..300 {
                let p = Vec2::new(0.0137 + f64::from(i) * 0.1, 0.0171 + f64::from(j) * 0.1);
                let want = copper(&theirs, p);
                let near_edge = (0..8).any(|k| {
                    let (s, c) = (f64::from(k) * 45.0).to_radians().sin_cos();
                    copper(&theirs, Vec2::new(p.x + e * c, p.y + e * s)) != want
                });
                if !near_edge {
                    assert_eq!(copper(&ours, p), want, "{layer:?}: copper at {p:?}");
                    compared += 1;
                }
            }
        }
        assert!(compared > 100_000, "{layer:?}: {compared}");
    }
}
