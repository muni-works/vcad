//! Pads the router cannot reach but an outer-layer pour already joins.
//!
//! The autorouter does not see outer-layer pours (they are reinforcement that
//! KiCad fills round the traces afterwards), so it routes pad to pad. A pad
//! that sits inside a no-tracks rule area is then unreachable: the router
//! reports it "blocked by keepout" and leaves the net open, even when the pad's
//! own pour runs out of the rule area (an exit tab) and could carry the join.
//! That is the hart-bms-hv busbar set-up: a high-current bar pour under a
//! tracks/vias keepout, an exit tab poking out of it, and small-signal pads
//! that must reach the bar.
//!
//! [`retarget_pour_pads`] rewrites the router's *view* of such a net. Each
//! pour-connected group of trace-unreachable pads (same net, same layer,
//! inside one connected set of overlapping same-net pours) becomes one
//! reachable target on that pour: a hand-placed same-net via in it (it stays on
//! the board, so routing to it is free), else a point of the pour clear of the
//! rule areas, nearest the rest of the net. If the pour already holds a
//! reachable pad of the net, that pad is the target and nothing is added. The
//! unreachable pads keep their copper as obstacles under a private net, so the
//! router stops aiming at them. Only the routing board is rewritten; the
//! written board keeps its real pads, and the fill makes the join.

use vcad_ir::ecad::{Footprint, Pad, PadShape, PadType, Pcb, PcbLayer, Zone};
use vcad_ir::Vec2;

use crate::spatial::{point_in_polygon, segment_polygon_intersects};

/// Prefix of the synthetic footprints [`retarget_pour_pads`] adds.
pub const POUR_TARGET_PREFIX: &str = "~pour~";

/// What [`retarget_pour_pads`] changed, one entry per pour group.
#[derive(Debug, Clone, PartialEq)]
pub struct PourTarget {
    /// The net.
    pub net: String,
    /// The pour layer.
    pub layer: PcbLayer,
    /// `REF.PAD` of each unreachable pad the group stands for.
    pub pads: Vec<String>,
    /// The point the router now routes to (`None`: a reachable pad of the
    /// net already sits on the same pour).
    pub target: Option<Vec2>,
    /// The pours that carry the join. The caller must count on them (keep
    /// them when it judges connectivity), since the router does not see them.
    pub zones: Vec<Zone>,
}

/// Rewrite `pcb` (the router's copy) so pour-joined pads inside no-tracks rule
/// areas are routed to through their pour. See the module docs.
pub fn retarget_pour_pads(pcb: &mut Pcb) -> Vec<PourTarget> {
    let outer = |l: PcbLayer| matches!(l, PcbLayer::FCu | PcbLayer::BCu);
    let width = pcb.rules.default_rules.trace_width;
    let margin = width + pcb.rules.default_rules.clearance;

    // Trace-unreachable pads: every copper layer of the pad is inside a
    // no-tracks keepout at the pad centre.
    let no_tracks = |p: Vec2, l: PcbLayer| {
        pcb.keepouts
            .iter()
            .any(|k| k.no_tracks && k.layers.contains(&l) && point_in_polygon(p, &k.outline))
    };
    let no_pour = |p: Vec2, l: PcbLayer| {
        pcb.keepouts
            .iter()
            .any(|k| k.no_pour && k.layers.contains(&l) && point_in_polygon(p, &k.outline))
    };
    struct Hit {
        fp: usize,
        pad: usize,
        net: String,
        layer: PcbLayer,
        group: usize,
    }
    let mut hits: Vec<Hit> = Vec::new();
    // Pour groups: (net, layer, zone indices) of transitively overlapping pours.
    let mut groups: Vec<(String, PcbLayer, Vec<usize>)> = Vec::new();
    for (fi, fp) in pcb.footprints.iter().enumerate() {
        for (pi, pad) in fp.pads.iter().enumerate() {
            let Some(net) = pad.net.as_deref() else {
                continue;
            };
            let copper: Vec<PcbLayer> = pad
                .layers
                .iter()
                .copied()
                .filter(|l| l.is_copper())
                .collect();
            let c = crate::geometry::pad_world_position(fp, pad);
            if copper.is_empty() || !copper.iter().all(|&l| no_tracks(c, l)) {
                continue;
            }
            let Some(&layer) = copper
                .iter()
                .find(|&&l| outer(l) && !no_pour(c, l) && pour_at(&pcb.zones, net, l, c).is_some())
            else {
                continue;
            };
            let z = pour_at(&pcb.zones, net, layer, c).unwrap_or(0);
            let group = match groups
                .iter()
                .position(|(n, l, zs)| n == net && *l == layer && zs.contains(&z))
            {
                Some(g) => g,
                None => {
                    groups.push((
                        net.to_string(),
                        layer,
                        pour_group(&pcb.zones, net, layer, z),
                    ));
                    groups.len() - 1
                }
            };
            hits.push(Hit {
                fp: fi,
                pad: pi,
                net: net.to_string(),
                layer,
                group,
            });
        }
    }
    if hits.is_empty() {
        return Vec::new();
    }

    let in_group = |g: usize, p: Vec2| {
        groups[g]
            .2
            .iter()
            .any(|&z| point_in_polygon(p, &pcb.zones[z].outline))
    };
    let is_hit = |fi: usize, pi: usize| hits.iter().any(|h| h.fp == fi && h.pad == pi);
    let mut out: Vec<PourTarget> = Vec::new();
    let mut added: Vec<Footprint> = Vec::new();
    for (g, (net, layer, zones)) in groups.iter().enumerate() {
        let pads: Vec<String> = hits
            .iter()
            .filter(|h| h.group == g)
            .map(|h| {
                let fp = &pcb.footprints[h.fp];
                format!("{}.{}", fp.reference, fp.pads[h.pad].number)
            })
            .collect();
        // The net's other terminals, split into those on this pour (already
        // joined by the fill) and the rest (what the target must reach).
        let mut on_pour = false;
        let mut rest: Vec<Vec2> = Vec::new();
        for (fi, fp) in pcb.footprints.iter().enumerate() {
            for (pi, pad) in fp.pads.iter().enumerate() {
                if pad.net.as_deref() != Some(net.as_str()) || is_hit(fi, pi) {
                    continue;
                }
                let c = crate::geometry::pad_world_position(fp, pad);
                if pad.layers.contains(layer) && in_group(g, c) {
                    on_pour = true;
                } else {
                    rest.push(c);
                }
            }
        }
        if on_pour {
            out.push(PourTarget {
                net: net.clone(),
                layer: *layer,
                pads,
                target: None,
                zones: zones.iter().map(|&z| pcb.zones[z].clone()).collect(),
            });
            continue;
        }
        if rest.is_empty() {
            continue;
        }
        let nearest_rest = |p: Vec2| {
            rest.iter()
                .map(|r| (r.x - p.x).hypot(r.y - p.y))
                .fold(f64::MAX, f64::min)
        };
        let clear = |p: Vec2| {
            !pcb.keepouts.iter().any(|k| {
                (k.no_tracks || k.no_pour)
                    && k.layers.contains(layer)
                    && (point_in_polygon(p, &k.outline) || edge_dist(p, &k.outline) < margin)
            })
        };
        // A hand-placed same-net via on the pour, clear of the rule areas.
        let manual = pcb
            .vias
            .iter()
            .filter(|v| {
                v.net == *net
                    && matches!(v.source, Some(vcad_ir::ecad::CopperSource::Manual))
                    && layer.spanned_by(v.start_layer, v.end_layer)
                    && in_group(g, v.position)
                    && clear(v.position)
            })
            .min_by(|a, b| nearest_rest(a.position).total_cmp(&nearest_rest(b.position)));
        let (target, pad) = if let Some(v) = manual {
            let layers: Vec<PcbLayer> = copper_stack(pcb)
                .into_iter()
                .filter(|l| l.spanned_by(v.start_layer, v.end_layer))
                .collect();
            (v.position, target_pad(net, v.diameter, layers))
        } else {
            // A point of the pour, a trace's reach inside its edge and clear of
            // the rule areas, nearest the rest of the net.
            let Some(p) = sample_pour(&pcb.zones, zones, margin, clear, &nearest_rest) else {
                continue;
            };
            (p, target_pad(net, width, vec![*layer]))
        };
        added.push(Footprint {
            reference: format!("{POUR_TARGET_PREFIX}{net}~{g}"),
            value: String::new(),
            footprint_name: String::new(),
            position: target,
            rotation: 0.0,
            front: true,
            pads: vec![pad],
            graphics: Vec::new(),
            model_3d: None,
            properties: Default::default(),
        });
        out.push(PourTarget {
            net: net.clone(),
            layer: *layer,
            pads,
            target: Some(target),
            zones: zones.iter().map(|&z| pcb.zones[z].clone()).collect(),
        });
    }
    // Retarget: the unreachable pads keep their copper, under a private net.
    for h in &hits {
        if !out.iter().any(|t| t.net == h.net && t.layer == h.layer) {
            continue;
        }
        let fp = &mut pcb.footprints[h.fp];
        let reference = fp.reference.clone();
        let pad = &mut fp.pads[h.pad];
        pad.net = Some(format!("{POUR_TARGET_PREFIX}{reference}~{}", pad.number));
    }
    pcb.footprints.extend(added);
    out
}

fn target_pad(net: &str, diameter: f64, layers: Vec<PcbLayer>) -> Pad {
    Pad {
        number: "1".into(),
        pad_type: PadType::SMD,
        shape: PadShape::Circle { diameter },
        position: Vec2::new(0.0, 0.0),
        rotation: 0.0,
        drill: None,
        net: Some(net.to_string()),
        layers,
    }
}

fn copper_stack(pcb: &Pcb) -> Vec<PcbLayer> {
    pcb.stackup
        .layers
        .iter()
        .map(|l| l.layer)
        .filter(|l| l.is_copper())
        .collect()
}

/// The first `net` pour on `layer` holding `p`.
fn pour_at(zones: &[Zone], net: &str, layer: PcbLayer, p: Vec2) -> Option<usize> {
    zones
        .iter()
        .position(|z| z.net == net && z.layer == layer && point_in_polygon(p, &z.outline))
}

/// Zone `seed` and every same-net, same-layer zone transitively overlapping it.
fn pour_group(zones: &[Zone], net: &str, layer: PcbLayer, seed: usize) -> Vec<usize> {
    let mut group = vec![seed];
    let mut k = 0;
    while k < group.len() {
        let a = &zones[group[k]].outline;
        for (j, z) in zones.iter().enumerate() {
            if z.net != net || z.layer != layer || group.contains(&j) {
                continue;
            }
            if polygons_overlap(a, &z.outline) {
                group.push(j);
            }
        }
        k += 1;
    }
    group
}

fn polygons_overlap(a: &[Vec2], b: &[Vec2]) -> bool {
    let edges = |p: &[Vec2]| {
        (0..p.len())
            .map(move |i| (p[i], p[(i + 1) % p.len()]))
            .collect::<Vec<_>>()
    };
    edges(a)
        .iter()
        .any(|&(s, e)| segment_polygon_intersects(s, e, b))
        || b.first().is_some_and(|&p| point_in_polygon(p, a))
}

/// Distance from `p` to the nearest edge of a closed polygon.
fn edge_dist(p: Vec2, poly: &[Vec2]) -> f64 {
    let n = poly.len();
    (0..n)
        .map(|i| seg_dist(p, poly[i], poly[(i + 1) % n]))
        .fold(f64::MAX, f64::min)
}

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let l2 = dx * dx + dy * dy;
    let t = if l2 <= 0.0 {
        0.0
    } else {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / l2).clamp(0.0, 1.0)
    };
    (p.x - a.x - t * dx).hypot(p.y - a.y - t * dy)
}

/// Grid-sample the pours of `group`: the point inside one of them, `margin`
/// clear of its edge, passing `ok`, that minimises `score`.
fn sample_pour(
    zones: &[Zone],
    group: &[usize],
    margin: f64,
    ok: impl Fn(Vec2) -> bool,
    score: &impl Fn(Vec2) -> f64,
) -> Option<Vec2> {
    let mut best: Option<(f64, Vec2)> = None;
    for &zi in group {
        let poly = &zones[zi].outline;
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for v in poly {
            x0 = x0.min(v.x);
            y0 = y0.min(v.y);
            x1 = x1.max(v.x);
            y1 = y1.max(v.y);
        }
        if x0 > x1 {
            continue;
        }
        // ~400 steps across the longer side, never finer than 0.1 mm
        let step = ((x1 - x0).max(y1 - y0) / 400.0).max(0.1);
        let mut y = y0 + step / 2.0;
        while y < y1 {
            let mut x = x0 + step / 2.0;
            while x < x1 {
                let p = Vec2::new(x, y);
                if point_in_polygon(p, poly) && edge_dist(p, poly) >= margin && ok(p) {
                    let s = score(p);
                    if best.is_none_or(|(b, _)| s < b) {
                        best = Some((s, p));
                    }
                }
                x += step;
            }
            y += step;
        }
    }
    best.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::ecad::*;

    fn base() -> Pcb {
        Pcb {
            outline: BoardOutline {
                vertices: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(50.0, 0.0),
                    Vec2::new(50.0, 30.0),
                    Vec2::new(0.0, 30.0),
                ],
                cutouts: vec![],
                thickness: 1.6,
            },
            stackup: LayerStackup {
                layers: vec![
                    StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: PcbLayer::FCu,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: Some(1.5),
                        dielectric_er: Some(4.5),
                        material: Some("FR4".into()),
                    },
                    StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: PcbLayer::BCu,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: None,
                        dielectric_er: None,
                        material: None,
                    },
                ],
            },
            nets: vec![],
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
            footprints: vec![],
            traces: vec![],
            trace_arcs: vec![],
            vias: vec![],
            zones: vec![],
            keepouts: vec![],
            net_ties: vec![],
        }
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Vec2> {
        vec![
            Vec2::new(x0, y0),
            Vec2::new(x1, y0),
            Vec2::new(x1, y1),
            Vec2::new(x0, y1),
        ]
    }

    fn pour(net: &str, outline: Vec<Vec2>) -> Zone {
        Zone {
            outline,
            holes: vec![],
            net: net.into(),
            layer: PcbLayer::FCu,
            clearance: 0.2,
            min_area: 0.0,
            fill_type: vcad_ir::ecad::ZoneFillType::Solid,
            thermal_relief: vcad_ir::ecad::ThermalReliefStyle::Relief,
            thermal_gap: None,
            thermal_spoke_width: None,
            priority: 0,
        }
    }

    fn part(reference: &str, at: Vec2, net: &str) -> Footprint {
        Footprint {
            reference: reference.into(),
            value: String::new(),
            footprint_name: String::new(),
            position: at,
            rotation: 0.0,
            front: true,
            pads: vec![target_pad(net, 1.0, vec![PcbLayer::FCu])],
            graphics: vec![],
            model_3d: None,
            properties: Default::default(),
        }
    }

    /// The pour_pad_in_keepout repro: a P pad under a tracks/vias rule area,
    /// its pour reaching out through a tab that holds a hand via.
    fn board(with_via: bool) -> Pcb {
        let mut pcb = base();
        pcb.zones = vec![
            pour("P", rect(5.0, 5.0, 25.0, 20.0)),
            pour("P", rect(24.5, 11.0, 28.0, 14.0)),
        ];
        pcb.keepouts = vec![Keepout {
            outline: rect(5.0, 5.0, 25.0, 20.0),
            layers: vec![PcbLayer::FCu],
            no_tracks: true,
            no_vias: true,
            no_pour: false,
            no_components: false,
        }];
        pcb.footprints = vec![
            part("TP1", Vec2::new(15.0, 12.5), "P"),
            part("R1", Vec2::new(34.0, 12.5), "P"),
        ];
        if with_via {
            pcb.vias = vec![Via {
                via_type: None,
                position: Vec2::new(27.0, 12.5),
                diameter: 0.6,
                drill: 0.3,
                start_layer: PcbLayer::FCu,
                end_layer: PcbLayer::BCu,
                net: "P".into(),
                source: Some(CopperSource::Manual),
            }];
        }
        pcb
    }

    #[test]
    fn keepout_pad_is_routed_to_the_hand_via_on_its_pour() {
        let mut pcb = board(true);
        let t = retarget_pour_pads(&mut pcb);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].pads, vec!["TP1.1".to_string()]);
        assert_eq!(t[0].target, Some(Vec2::new(27.0, 12.5)));
        // TP1 is no longer a P terminal; the via is, on every layer it spans
        assert_ne!(pcb.footprints[0].pads[0].net.as_deref(), Some("P"));
        let anchor = pcb.footprints.last().unwrap();
        assert!(anchor.reference.starts_with(POUR_TARGET_PREFIX));
        assert_eq!(anchor.position, Vec2::new(27.0, 12.5));
        assert_eq!(anchor.pads[0].net.as_deref(), Some("P"));
        assert!(anchor.pads[0].layers.contains(&PcbLayer::BCu));
    }

    #[test]
    fn without_a_via_the_target_is_the_tab_clear_of_the_rule_area() {
        let mut pcb = board(false);
        let t = retarget_pour_pads(&mut pcb);
        let p = t[0].target.expect("a point on the tab");
        // on the exit tab, outside the rule area by a trace's reach, facing R1
        assert!(
            p.x > 25.0 && p.x < 28.0 && p.y > 11.0 && p.y < 14.0,
            "{p:?}"
        );
    }

    #[test]
    fn a_reachable_pad_on_the_same_pour_is_the_target() {
        let mut pcb = board(false);
        pcb.footprints.push(part("R9", Vec2::new(27.0, 12.5), "P"));
        let n = pcb.footprints.len();
        let t = retarget_pour_pads(&mut pcb);
        assert_eq!(t[0].target, None);
        assert_eq!(pcb.footprints.len(), n, "nothing added");
        assert_ne!(pcb.footprints[0].pads[0].net.as_deref(), Some("P"));
    }

    #[test]
    fn pads_outside_rule_areas_are_untouched() {
        let mut pcb = board(true);
        pcb.keepouts.clear();
        let before = pcb.clone();
        assert!(retarget_pour_pads(&mut pcb).is_empty());
        assert_eq!(pcb, before);
    }
}
