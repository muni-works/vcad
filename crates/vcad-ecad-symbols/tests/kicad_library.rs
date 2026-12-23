//! The built-in footprints beside KiCad's own, pad by pad.
//!
//! Needs KiCad's footprint library (10.0.9 was used), which isn't part of this
//! repository:
//!
//! ```sh
//! VCAD_KICAD_FOOTPRINTS=/path/to/footprints cargo test -p vcad-ecad-symbols \
//!     --test kicad_library -- --ignored --nocapture
//! ```

use std::collections::BTreeMap;
use vcad_ecad_symbols::footprint::resolve_footprint;
use vcad_ecad_symbols::footprint_check::footprint_faults;
use vcad_ecad_symbols::kicad_mod::parse_footprint_file;
use vcad_ir::board_frame::{flip_footprint_y, BoardY};
use vcad_ir::ecad::{Footprint, Pad, PadShape, PadType, Pcb};
use vcad_ir::Vec2;

fn board() -> Pcb {
    serde_json::from_value(serde_json::json!({
        "outline": {"vertices": [], "thickness": 1.6},
        "stackup": {"layers": []}, "footprints": [], "traces": [],
        "rules": {"defaultRules": {
            "name": "Default", "traceWidth": 0.25, "clearance": 0.2,
            "viaDiameter": 0.6, "viaDrill": 0.3
        }, "edgeClearance": 0.3, "holeToHole": 0.25, "minAnnularRing": 0.13, "minDrill": 0.2}
    }))
    .expect("a small board")
}

/// `Some(message)` when the pads would stop an export.
fn stops(name: &str, pads: Vec<Pad>, y: BoardY) -> Option<String> {
    let mut pcb = board();
    pcb.footprints.push(Footprint {
        reference: "U1".into(),
        value: String::new(),
        footprint_name: name.into(),
        position: Vec2::new(0.0, 0.0),
        rotation: 0.0,
        front: true,
        pads,
        graphics: Vec::new(),
        model_3d: None,
        properties: [("padSource".to_string(), "generated".to_string())].into(),
    });
    let faults = footprint_faults(&pcb, y);
    faults.into_iter().find(|f| f.blocks).map(|f| f.message)
}

/// Left, bottom, right and top edge of a pad's copper.
fn bounds(p: &Pad) -> [f64; 4] {
    let corners = |w: f64, h: f64| {
        let (x, y) = (w / 2.0, h / 2.0);
        [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x, y)| Vec2::new(x, y))
    };
    let points = match &p.shape {
        PadShape::Circle { diameter } => corners(*diameter, *diameter).to_vec(),
        PadShape::Rect { width, height }
        | PadShape::Oval { width, height }
        | PadShape::RoundRect { width, height, .. } => corners(*width, *height).to_vec(),
        // Need not lie around the pad's position.
        PadShape::Custom { vertices } => vertices.clone(),
    };
    let (sin, cos) = p.rotation.to_radians().sin_cos();
    let start = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    points.iter().fold(start, |b, v| {
        let x = p.position.x + v.x * cos - v.y * sin;
        let y = p.position.y + v.x * sin + v.y * cos;
        [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
    })
}

/// Share of the smaller of two pads that lies on the other; `None` when they
/// don't meet.
fn overlap(a: &Pad, b: &Pad) -> Option<f64> {
    let (a, b) = (bounds(a), bounds(b));
    let area = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    let w = a[2].min(b[2]) - a[0].max(b[0]);
    let h = a[3].min(b[3]) - a[1].max(b[1]);
    (w > 0.0 && h > 0.0).then(|| w * h / area(a).min(area(b)))
}

/// Every one of our pads and pegs has KiCad's of the same number and kind under at
/// least half of it, and touches no other, except where KiCad too has two pads on
/// each other. Pins through the board may have another origin.
fn same_places(ours: &[Pad], kicad: &[Pad]) -> bool {
    let through = ours.iter().any(|p| p.pad_type == PadType::THT);
    let shift = match (ours.first(), kicad.iter().find(|p| p.number == "1")) {
        (Some(a), Some(b)) if through => (b.position.x - a.position.x, b.position.y - a.position.y),
        _ => (0.0, 0.0),
    };
    ours.iter().all(|p| {
        let mut p = p.clone();
        p.position.x += shift.0;
        p.position.y += shift.1;
        let hits = || kicad.iter().filter_map(|k| Some((k, overlap(&p, k)?)));
        hits().any(|(k, on)| k.number == p.number && k.pad_type == p.pad_type && on >= 0.5)
            && hits().all(|(k, _)| {
                let on_it = |o: &Pad| o.number == p.number && o.position == k.position;
                kicad.iter().any(on_it)
            })
    })
}

#[test]
#[ignore = "needs KiCad's footprint library in VCAD_KICAD_FOOTPRINTS"]
fn built_in_footprints_match_kicads() {
    let root = std::env::var("VCAD_KICAD_FOOTPRINTS").expect("VCAD_KICAD_FOOTPRINTS is set");
    // family → [ours passes, ours stops, passes and KiCad's stops, elsewhere]
    let mut count: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    let (mut elsewhere, mut kicad_stops, mut passes) = (Vec::new(), Vec::new(), Vec::new());
    for dir in std::fs::read_dir(root).expect("the library") {
        let dir = dir.expect("an entry").path();
        if dir.extension().is_none_or(|e| e != "pretty") {
            continue;
        }
        for file in std::fs::read_dir(dir).expect("a library") {
            let path = file.expect("an entry").path();
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(lib) = parse_footprint_file(&path.to_string_lossy()) else {
                continue;
            };
            let Some(def) = lib.footprints.first() else {
                continue;
            };
            let mut kicad: Vec<Pad> = def
                .pads
                .iter()
                .filter(|p| p.pad_type == PadType::NPTH || !p.number.is_empty())
                .filter(|p| !p.layers.iter().all(|l| l.starts_with("B.")))
                .map(|p| Pad {
                    number: p.number.clone(),
                    pad_type: p.pad_type,
                    shape: p.shape.clone(),
                    position: Vec2::new(p.position.0, p.position.1),
                    rotation: p.rotation,
                    drill: p.drill.clone(),
                    net: None,
                    layers: Vec::new(),
                })
                .collect();
            let pins = kicad.iter().filter(|p| p.pad_type != PadType::NPTH);
            let numbers: std::collections::BTreeSet<_> = pins.map(|p| &p.number).collect();
            let found = resolve_footprint(name, numbers.len() as u32);
            let (true, Some(family), Some(t)) = (found.matched, found.family, found.template)
            else {
                continue;
            };
            let row = count.entry(family.clone()).or_default();
            if stops(name, t.pads.clone(), BoardY::Up).is_some() {
                row[1] += 1;
                continue;
            }
            row[0] += 1;
            passes.push(format!("{family} {name}"));
            if let Some(why) = stops(name, kicad.clone(), BoardY::Down) {
                row[2] += 1;
                kicad_stops.push(format!("{family}: {why}"));
            }
            flip_footprint_y(&mut kicad, &mut []);
            // Same numbers in KiCad, but shapes with fingers that boxes can't compare.
            let fingers = family == "TOLL";
            if !fingers && !same_places(&t.pads, &kicad) {
                row[3] += 1;
                elsewhere.push(format!("{family}: {name}"));
            }
        }
    }
    eprintln!("family: passes, stops, passes but KiCad's own pads don't, pads elsewhere");
    for (family, n) in &count {
        eprintln!("{family}: {n:?}");
    }
    passes.sort();
    eprintln!("passes:\n  {}", passes.join("\n  "));
    eprintln!("KiCad's own pads stop:\n  {}", kicad_stops.join("\n  "));
    assert!(
        elsewhere.is_empty(),
        "pads in other places than KiCad's:\n  {}",
        elsewhere.join("\n  ")
    );
}
