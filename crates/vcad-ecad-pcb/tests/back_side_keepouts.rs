//! A back-side part's keepout lies where KiCad puts it, on KiCad's layers.
//!
//! `fixtures/back_side_keepouts_kicad.json` is KiCad 10.0.9's own answer for a
//! made-up part with an L-shaped keepout: which points of a grid of tiny
//! tracks its DRC refuses, for 4, 6 and 8 layers, front and back.
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use vcad_ecad_pcb::drc::{check_drc, DrcRuleType};
use vcad_ecad_pcb::router::auto::{route_all_with_opts, RouteOptions};
use vcad_ecad_symbols::kicad_board::{board_from_sheet, default_rules, BoardSpec, Placement};
use vcad_ir::ecad::*;
use vcad_ir::Vec2;

const AT: (f64, f64) = (20.0, 15.0);

fn cases() -> &'static Vec<Value> {
    static CASES: OnceLock<Vec<Value>> = OnceLock::new();
    CASES.get_or_init(|| {
        let v: Value =
            serde_json::from_str(include_str!("fixtures/back_side_keepouts_kicad.json")).unwrap();
        let cases = v["cases"].as_array().unwrap().clone();
        // the made-up library: one footprint per case, and a one-pad test point
        let dir = std::env::temp_dir().join(format!("vcad-back-keepouts-{}", std::process::id()));
        let lib = dir.join("Ko.pretty");
        std::fs::create_dir_all(&lib).unwrap();
        for (i, c) in cases.iter().enumerate() {
            std::fs::write(lib.join(format!("K{i}.kicad_mod")), part(i, &c["keepout"])).unwrap();
        }
        let tp = r#"(footprint "TP" (layer "F.Cu") (pad "1" smd circle (at 0 0) (size 0.6 0.6) (layers "F.Cu" "F.Mask")))"#;
        std::fs::write(lib.join("TP.kicad_mod"), tp).unwrap();
        std::env::set_var("VCAD_KICAD_FOOTPRINTS", &dir);
        cases
    })
}

fn part(i: usize, layers: &Value) -> String {
    let layers: Vec<String> = layers
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.to_string())
        .collect();
    format!(
        r#"(footprint "K{i}" (layer "F.Cu")
  (pad "1" smd rect (at -1 -0.5) (size 0.8 0.5) (layers "F.Cu" "F.Mask"))
  (zone (net 0) (layers {}) (hatch edge 0.5)
    (keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour allowed) (footprints allowed))
    (polygon (pts (xy 2 1) (xy 6 1) (xy 6 2) (xy 3 2) (xy 3 4) (xy 2 4)))))"#,
        layers.join(" ")
    )
}

/// A 40 x 30 board: case `i`'s part, and test points of net SIG.
fn board(i: usize, test_points: &[(f64, f64)]) -> Pcb {
    let c = &cases()[i];
    let place = |r: &str, at: (f64, f64), rotation: f64, back: bool| Placement {
        reference: r.into(),
        position: Vec2::new(at.0, at.1),
        rotation,
        back,
    };
    let part = |r: &str, id: String| SchematicComponent {
        reference: r.into(),
        value: String::new(),
        footprint_id: id,
        position: Vec2::new(0.0, 0.0),
        rotation: 0.0,
        mirror: false,
        pins: vec![],
        pads_override: None,
        properties: HashMap::new(),
    };
    let mut parts = vec![part("U1", format!("Ko:K{i}"))];
    let mut placed = vec![place(
        "U1",
        AT,
        c["rotation"].as_f64().unwrap(),
        c["back"].as_bool().unwrap(),
    )];
    let mut sig = vec![];
    for (k, at) in test_points.iter().enumerate() {
        let r = format!("TP{}", k + 1);
        parts.push(part(&r, "Ko:TP".into()));
        placed.push(place(&r, *at, 0.0, false));
        sig.push(format!("{r}.1"));
    }
    let sheet = SchematicSheet {
        power_flags: Vec::new(),
        hierarchy: None,
        title: None,
        components: parts,
        wires: vec![],
        junctions: vec![],
        labels: vec![],
        nets: Some(BTreeMap::from([("SIG".to_string(), sig)])),
    };
    let spec = BoardSpec {
        outline: vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(40.0, 0.0),
            Vec2::new(40.0, 30.0),
            Vec2::new(0.0, 30.0),
        ],
        thickness: 1.6,
        layers: c["layers"].as_u64().unwrap() as usize,
        rules: default_rules(),
        pours: vec![],
        pour_regions: vec![],
        art: vec![],
    };
    board_from_sheet(&sheet, &placed, &spec).unwrap()
}

/// A point of the part, in board coordinates (mirrored first on the back).
fn world(c: &Value, x: f64, y: f64) -> (f64, f64) {
    let (s, k) = c["rotation"].as_f64().unwrap().to_radians().sin_cos();
    let y = if c["back"].as_bool().unwrap() { -y } else { y };
    (AT.0 + x * k - y * s, AT.1 + x * s + y * k)
}

fn forbidden(c: &Value) -> Vec<(f64, f64)> {
    c["forbidden"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
        .collect()
}

/// The points on `layer` where vcad's DRC refuses a tiny track.
fn refused(pcb: &Pcb, layer: PcbLayer, probes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut pcb = pcb.clone();
    pcb.traces = probes
        .iter()
        .map(|p| Trace {
            start: Vec2::new(p.0, p.1),
            end: Vec2::new(p.0 + 0.01, p.1),
            width: 0.02,
            layer,
            net: "SIG".into(),
            source: None,
        })
        .collect();
    let hits: Vec<Vec2> = check_drc(&pcb)
        .into_iter()
        .filter(|v| v.rule == DrcRuleType::Keepout)
        .map(|v| v.position)
        .collect();
    let near = |p: &(f64, f64)| hits.iter().any(|h| (h.x - p.0).hypot(h.y - p.1) < 0.05);
    probes.iter().copied().filter(near).collect()
}

#[test]
fn drc_enforces_a_parts_keepout_where_kicad_does() {
    for (i, c) in cases().iter().enumerate() {
        let pcb = board(i, &[]);
        // the grid the fixture was measured on
        let (s, k) = c["rotation"].as_f64().unwrap().to_radians().sin_cos();
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        let grid: Vec<(f64, f64)> = (0..15 * 17)
            .map(|n| (-0.9 + 0.6 * (n / 17) as f64, -4.7 + 0.6 * (n % 17) as f64))
            .map(|(x, y)| (round(AT.0 + x * k - y * s), round(AT.1 + x * s + y * k)))
            .collect();
        let kicad = forbidden(c);
        for l in &pcb.stackup.layers {
            let on = c["enforced_on"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| serde_json::from_value::<PcbLayer>(e.clone()).unwrap() == l.layer);
            let got = refused(&pcb, l.layer, &grid);
            let want: &[(f64, f64)] = if on { &kicad } else { &[] };
            let same = got.len() == want.len()
                && want
                    .iter()
                    .all(|w| got.iter().any(|g| (g.0 - w.0).hypot(g.1 - w.1) < 0.002));
            assert!(
                same,
                "{} layers, keepout on {}, back {}, rotation {}: on {:?} vcad refuses {} points, KiCad {}",
                c["layers"], c["keepout"], c["back"], c["rotation"], l.layer, got.len(), want.len()
            );
        }
    }
}

/// The case of an all-copper-layer keepout on a back-side part at 30 degrees.
fn back_side_all_layers() -> usize {
    cases()
        .iter()
        .position(|c| c["layers"] == 4 && c["back"] == true && c["keepout"][0] == "*.Cu")
        .unwrap()
}

/// The straight way between the test points crosses the keepout.
fn ends(c: &Value) -> [(f64, f64); 2] {
    [world(c, 4.0, 0.0), world(c, 4.0, 5.0)]
}

#[test]
fn router_goes_round_a_back_side_parts_keepout() {
    let i = back_side_all_layers();
    let c = &cases()[i];
    let pcb = board(i, &ends(c));
    let r = route_all_with_opts(&pcb, 0.2, &["SIG".to_string()], &RouteOptions::default());
    assert!(r.unrouted_nets.is_empty(), "{:?}", r.unrouted_nets);
    for t in &r.traces {
        for p in forbidden(c) {
            let (d, n) = (
                (t.end.x - t.start.x, t.end.y - t.start.y),
                (p.0 - t.start.x, p.1 - t.start.y),
            );
            let f = ((n.0 * d.0 + n.1 * d.1) / (d.0 * d.0 + d.1 * d.1).max(1e-12)).clamp(0.0, 1.0);
            let gap = (n.0 - f * d.0).hypot(n.1 - f * d.1);
            assert!(gap > t.width / 2.0, "track {t:?} over forbidden {p:?}");
        }
    }
}

/// A via laid by hand inside the keepout stays and is reported; the router
/// adds none of its own there.
#[test]
fn a_hand_laid_via_in_a_back_side_keepout_stays_and_the_router_adds_none() {
    let i = back_side_all_layers();
    let c = &cases()[i];
    let mut pcb = board(i, &ends(c));
    let at = forbidden(c)[3];
    pcb.vias.push(Via {
        source: None,
        via_type: None,
        position: Vec2::new(at.0, at.1),
        diameter: 0.6,
        drill: 0.3,
        net: "SIG".into(),
        start_layer: PcbLayer::FCu,
        end_layer: PcbLayer::BCu,
    });
    let by_hand = pcb.vias.clone();
    let r = route_all_with_opts(&pcb, 0.2, &["SIG".to_string()], &RouteOptions::default());
    assert_eq!(pcb.vias, by_hand);
    for v in &r.vias {
        let gap = forbidden(c)
            .iter()
            .map(|p| (p.0 - v.position.x).hypot(p.1 - v.position.y))
            .fold(f64::MAX, f64::min);
        assert!(gap > v.diameter / 2.0, "router via at {:?}", v.position);
    }
    assert!(check_drc(&pcb)
        .iter()
        .any(|v| v.rule == DrcRuleType::Keepout && v.message.contains("via net 'SIG'")));
}
