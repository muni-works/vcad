//! Footprint art (no-net copper / mask graphics) is an obstacle to the router.
use std::collections::HashMap;
use vcad_ecad_pcb::router::auto::{route_all_with_opts, RouteOptions};
use vcad_ir::ecad::*;
use vcad_ir::Vec2;

fn pad(num: &str, w: f64, h: f64, net: &str) -> Pad {
    Pad {
        number: num.into(),
        pad_type: PadType::SMD,
        shape: PadShape::Rect {
            width: w,
            height: h,
        },
        position: Vec2::new(0.0, 0.0),
        rotation: 0.0,
        drill: None,
        net: Some(net.into()),
        layers: vec![PcbLayer::FCu],
    }
}

fn fp(r: &str, x: f64, y: f64, p: Pad) -> Footprint {
    Footprint {
        reference: r.into(),
        value: String::new(),
        footprint_name: String::new(),
        position: Vec2::new(x, y),
        rotation: 0.0,
        front: true,
        pads: vec![p],
        graphics: vec![],
        model_3d: None,
        properties: HashMap::new(),
    }
}

fn board() -> Pcb {
    let layers = [
        PcbLayer::FCu,
        PcbLayer::In1Cu,
        PcbLayer::In2Cu,
        PcbLayer::BCu,
    ];
    Pcb {
        outline: BoardOutline {
            vertices: vec![
                Vec2::new(0.0, 0.0),
                Vec2::new(40.0, 0.0),
                Vec2::new(40.0, 20.0),
                Vec2::new(0.0, 20.0),
            ],
            cutouts: vec![],
            thickness: 1.6,
        },
        stackup: LayerStackup {
            layers: layers
                .iter()
                .map(|l| StackupLayer {
                    role: None,
                    role_inferred: false,
                    layer: *l,
                    copper_thickness: Some(0.035),
                    dielectric_thickness: Some(0.4),
                    dielectric_er: Some(4.4),
                    material: None,
                })
                .collect(),
        },
        nets: vec![
            Net {
                id: "X".into(),
                name: "X".into(),
            },
            Net {
                id: "W".into(),
                name: "W".into(),
            },
        ],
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
                trace_width: 0.2,
                clearance: 0.2,
                via_diameter: 0.6,
                via_drill: 0.3,
                diff_pair_gap: None,
                diff_pair_width: None,
                target_impedance: None,
                target_diff_impedance: None,
            },
            class_rules: vec![],
            net_class_assignments: HashMap::new(),
            edge_clearance: 0.3,
            hole_to_hole: 0.25,
            min_annular_ring: 0.1,
            min_drill: 0.2,
        },
        footprints: vec![
            fp("A", 5.0, 10.0, pad("1", 1.0, 1.0, "X")),
            fp("B", 35.0, 10.0, pad("1", 1.0, 1.0, "X")),
            // a wall of another net across the whole board on F.Cu: X must dive
            fp("W", 20.0, 10.0, pad("1", 1.0, 19.6, "W")),
        ],
        traces: vec![],
        trace_arcs: vec![],
        vias: vec![],
        zones: vec![],
        keepouts: vec![],
        net_ties: vec![],
    }
}

/// The nerv "nerv" logo case: a footprint with no pads that draws a B.Cu
/// polygon and a B.Mask opening over it.
fn art(x: f64, y: f64) -> Footprint {
    let poly = |layer| FootprintGraphic::Polygon {
        vertices: vec![
            Vec2::new(-12.0, -9.8),
            Vec2::new(12.0, -9.8),
            Vec2::new(12.0, 9.8),
            Vec2::new(-12.0, 9.8),
        ],
        width: 0.0,
        layer,
    };
    Footprint {
        reference: "LOGO1".into(),
        value: String::new(),
        footprint_name: "art:logo".into(),
        position: Vec2::new(x, y),
        rotation: 0.0,
        front: false,
        pads: vec![],
        graphics: vec![poly(PcbLayer::BCu), poly(PcbLayer::BMask)],
        model_3d: None,
        properties: HashMap::new(),
    }
}

fn inside(p: Vec2, k: &Keepout) -> bool {
    let (x0, x1) = k
        .outline
        .iter()
        .fold((f64::MAX, f64::MIN), |a, v| (a.0.min(v.x), a.1.max(v.x)));
    let (y0, y1) = k
        .outline
        .iter()
        .fold((f64::MAX, f64::MIN), |a, v| (a.0.min(v.y), a.1.max(v.y)));
    p.x > x0 && p.x < x1 && p.y > y0 && p.y < y1
}

#[test]
fn art_keepouts_cover_copper_and_mask_graphics() {
    let mut pcb = board();
    pcb.footprints = vec![art(20.0, 10.0)];
    let k = vcad_ecad_pcb::geometry::footprint_art_keepouts(&pcb, 0.2);
    assert!(!k.is_empty());
    // the B.Cu polygon blocks tracks on B.Cu and vias everywhere
    assert!(k
        .iter()
        .any(|k| k.no_tracks && k.layers == vec![PcbLayer::BCu]));
    assert!(k.iter().all(|k| k.no_vias));
    // grown by the clearance past the 24 x 19.6 polygon
    let b = &k[0];
    assert!(inside(Vec2::new(7.9, 10.0), b) && inside(Vec2::new(32.1, 10.0), b));
    assert!(!inside(Vec2::new(7.7, 10.0), b));
    // silkscreen / fab graphics are not obstacles
    let mut silk = art(20.0, 10.0);
    silk.graphics = vec![FootprintGraphic::Line {
        start: Vec2::new(0.0, 0.0),
        end: Vec2::new(1.0, 0.0),
        width: 0.1,
        layer: PcbLayer::BSilkS,
    }];
    pcb.footprints = vec![silk];
    assert!(vcad_ecad_pcb::geometry::footprint_art_keepouts(&pcb, 0.2).is_empty());
}

/// X must leave F.Cu to cross a wall; with the logo over the board's middle on
/// B.Cu, no via and no B.Cu track of X may land inside it.
#[test]
fn router_keeps_vias_and_tracks_off_footprint_art() {
    let mut pcb = board();
    let logo = art(20.0, 10.0);
    pcb.footprints.push(logo);
    let ko = vcad_ecad_pcb::geometry::footprint_art_keepouts(&pcb, 0.2);
    pcb.keepouts.extend(ko.clone());
    let opts = RouteOptions {
        through_vias_only: true,
        ..Default::default()
    };
    let r = route_all_with_opts(&pcb, 0.2, &["X".to_string()], &opts);
    assert!(
        r.unrouted_nets.is_empty(),
        "X routes on the inner layers: {:?}",
        r.unrouted_nets
    );
    for v in &r.vias {
        assert!(
            !ko.iter().any(|k| inside(v.position, k)),
            "via at {:?} on the logo",
            v.position
        );
    }
    for t in r.traces.iter().filter(|t| t.layer == PcbLayer::BCu) {
        for k in 0..=20 {
            let f = k as f64 / 20.0;
            let p = Vec2::new(
                t.start.x + (t.end.x - t.start.x) * f,
                t.start.y + (t.end.y - t.start.y) * f,
            );
            assert!(!inside(p, &ko[0]), "B.Cu track through {p:?} on the logo");
        }
    }
}
