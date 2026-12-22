//! Land every routed trace end on its net's real copper.
//!
//! KiCad joins a track to other copper only when the track's end point lies
//! on that copper: on a pad's real shape, inside a via, or within the width of
//! another track (a T-junction). vcad's connectivity is looser. Copper whose
//! edges merely touch counts as joined, and a custom pad is modelled by its
//! bounding box. So a route can stop where its copper grazes the target
//! (a T one trace width off the other track's centre line, or inside a TOLL
//! drain pad's bounding box but off its tab), report 100 %, and still be an
//! open in KiCad and at the fab.
//!
//! [`land_trace_ends`] closes those ends. For every trace end that is not on
//! same-net copper but whose copper touches it, it adds a short same-net stub
//! from the end onto the copper it touches: the closest point of a track's
//! centre line, a via's centre, or a point inside the pad. Each stub is probed
//! against the board's clearance first. One that would not be legal is left
//! out and its end is reported instead.

use vcad_ir::ecad::{Footprint, Pad, PadShape, Pcb, PcbLayer, Trace, Via};
use vcad_ir::Vec2;

use crate::session::RouteSession;
use crate::spatial::{pad_geom, point_in_polygon, CopperGeom};

/// Slack for "on copper" tests (mm): absorbs float seams, nothing more.
const ON_EPS: f64 = 1e-6;

/// What [`land_trace_ends`] did.
#[derive(Debug, Clone, Default)]
pub struct LandReport {
    /// Stubs added: each one lands a trace end on the copper it was touching.
    pub landed: usize,
    /// Ends that touch same-net copper without landing on it, and that no
    /// clearance-legal stub could land: `(end, net, layer)`.
    pub stranded: Vec<(Vec2, String, PcbLayer)>,
}

fn dist(a: Vec2, b: Vec2) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn closest_on_segment(p: Vec2, a: Vec2, b: Vec2) -> Vec2 {
    let ab = Vec2::new(b.x - a.x, b.y - a.y);
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 <= f64::EPSILON {
        return a;
    }
    let u = (((p.x - a.x) * ab.x + (p.y - a.y) * ab.y) / len2).clamp(0.0, 1.0);
    Vec2::new(a.x + ab.x * u, a.y + ab.y * u)
}

/// `q` in the pad's own frame (origin at the pad anchor, axes along the pad).
fn pad_local(fp: &Footprint, pad: &Pad, q: Vec2) -> (Vec2, Vec2, f64) {
    let c = crate::geometry::pad_world_position(fp, pad);
    let rot = (fp.rotation + pad.rotation).to_radians();
    let (s, co) = rot.sin_cos();
    let (dx, dy) = (q.x - c.x, q.y - c.y);
    (Vec2::new(dx * co + dy * s, -dx * s + dy * co), c, rot)
}

/// Whether `q` lies on the pad's real copper (its exact shape, not a bound).
pub fn point_on_pad(fp: &Footprint, pad: &Pad, q: Vec2) -> bool {
    let (l, _, _) = pad_local(fp, pad, q);
    match &pad.shape {
        PadShape::Circle { diameter } => l.x.hypot(l.y) <= diameter / 2.0 + ON_EPS,
        PadShape::Rect { width, height } | PadShape::RoundRect { width, height, .. } => {
            l.x.abs() <= width / 2.0 + ON_EPS && l.y.abs() <= height / 2.0 + ON_EPS
        }
        PadShape::Oval { width, height } => {
            // a stadium: the core segment along the long axis, swept by r
            let (hw, hh) = (width / 2.0, height / 2.0);
            let (r, core) = if hw >= hh {
                (hh, Vec2::new(hw - hh, 0.0))
            } else {
                (hw, Vec2::new(0.0, hh - hw))
            };
            let neg = Vec2::new(-core.x, -core.y);
            dist(l, closest_on_segment(l, neg, core)) <= r + ON_EPS
        }
        PadShape::Custom { vertices } => vertices.len() >= 3 && point_in_polygon(l, vertices),
    }
}

/// A point of the pad's real copper to land a stub on, near `q`.
fn pad_landing(fp: &Footprint, pad: &Pad, q: Vec2) -> Vec2 {
    let (l, c, rot) = pad_local(fp, pad, q);
    let inset = 1e-4;
    let local = match &pad.shape {
        PadShape::Rect { width, height } | PadShape::RoundRect { width, height, .. } => {
            let (hw, hh) = (
                (width / 2.0 - inset).max(0.0),
                (height / 2.0 - inset).max(0.0),
            );
            Vec2::new(l.x.clamp(-hw, hw), l.y.clamp(-hh, hh))
        }
        // The anchor is always copper; the rest of a custom or round pad's
        // outline is not worth chasing for a stub that stays on the pad.
        _ => return c,
    };
    let (s, co) = rot.sin_cos();
    Vec2::new(
        c.x + local.x * co - local.y * s,
        c.y + local.x * s + local.y * co,
    )
}

/// Whether via `v` has copper on `layer`.
fn via_on_layer(v: &Via, layer: PcbLayer) -> bool {
    let idx = crate::geometry::copper_layer_index;
    let (a, b) = (idx(v.start_layer), idx(v.end_layer));
    let l = idx(layer);
    a.min(b) <= l && l <= a.max(b)
}

/// Whether the end `q` of trace `ti` (on `layer`, net `net`) lies on same-net
/// copper the way KiCad joins it: another trace's width, a via, a pad's real
/// shape, or a same-net zone on the layer.
pub fn end_on_copper(pcb: &Pcb, ti: usize, q: Vec2, layer: PcbLayer, net: &str) -> bool {
    pcb.traces.iter().enumerate().any(|(j, u)| {
        j != ti
            && u.net == net
            && u.layer == layer
            && dist(q, closest_on_segment(q, u.start, u.end)) <= u.width / 2.0 + ON_EPS
    }) || pcb.vias.iter().any(|v| {
        v.net == net && via_on_layer(v, layer) && dist(q, v.position) <= v.diameter / 2.0 + ON_EPS
    }) || pcb.footprints.iter().any(|fp| {
        fp.pads.iter().any(|p| {
            p.net.as_deref() == Some(net) && p.layers.contains(&layer) && point_on_pad(fp, p, q)
        })
    }) || pcb
        .zones
        .iter()
        .any(|z| z.net == net && z.layer == layer && point_in_polygon(q, &z.outline))
}

/// Points on same-net copper that trace `ti`'s copper at end `q` touches
/// without its end landing there, nearest first.
fn landings(pcb: &Pcb, ti: usize, q: Vec2) -> Vec<Vec2> {
    let t = &pcb.traces[ti];
    let cap = CopperGeom::Disc {
        center: q,
        r: t.width / 2.0,
    };
    let mut out: Vec<Vec2> = Vec::new();
    for (j, u) in pcb.traces.iter().enumerate() {
        if j == ti || u.net != t.net || u.layer != t.layer {
            continue;
        }
        let p = closest_on_segment(q, u.start, u.end);
        if dist(q, p) <= (t.width + u.width) / 2.0 + ON_EPS {
            out.push(p);
        }
    }
    for v in &pcb.vias {
        if v.net == t.net
            && via_on_layer(v, t.layer)
            && dist(q, v.position) <= (t.width + v.diameter) / 2.0 + ON_EPS
        {
            out.push(v.position);
        }
    }
    for fp in &pcb.footprints {
        for p in &fp.pads {
            if p.net.as_deref() != Some(t.net.as_str()) || !p.layers.contains(&t.layer) {
                continue;
            }
            let c = crate::geometry::pad_world_position(fp, p);
            let rot = (fp.rotation + p.rotation).to_radians();
            if cap.distance_to(&pad_geom(p, c, rot)) <= ON_EPS {
                out.push(pad_landing(fp, p, q));
            }
        }
    }
    out.retain(|p| dist(*p, q) > ON_EPS);
    out.sort_by(|a, b| dist(*a, q).total_cmp(&dist(*b, q)));
    out
}

/// Land every trace end of `pcb` that touches same-net copper without lying
/// on it (see the module docs). `obstacles` supplies what the clearance probe
/// must respect beyond `pcb`'s own copper (keep-outs, footprint art); pass
/// `pcb` itself when there is nothing extra.
pub fn land_trace_ends(pcb: &mut Pcb, obstacles: &Pcb) -> LandReport {
    let mut report = LandReport::default();
    let mut work = obstacles.clone();
    work.traces = pcb.traces.clone();
    work.vias = pcb.vias.clone();
    let session = RouteSession::from_pcb(&work);
    let mut added: Vec<Trace> = Vec::new();
    // stubs placed this pass, which the session above has not seen
    let mut placed: Vec<(CopperGeom, PcbLayer, String)> = Vec::new();
    for ti in 0..pcb.traces.len() {
        let t = pcb.traces[ti].clone();
        for q in [t.start, t.end] {
            if end_on_copper(pcb, ti, q, t.layer, &t.net)
                || added
                    .iter()
                    .any(|s| s.net == t.net && s.layer == t.layer && dist(s.start, q) <= ON_EPS)
            {
                continue;
            }
            let targets = landings(pcb, ti, q);
            if targets.is_empty() {
                // touches nothing of its net: a real dead end, not a near miss
                continue;
            }
            let clr = session.clearance_for(&t.net);
            let stub = targets.into_iter().find_map(|p| {
                let geom = CopperGeom::Segment {
                    a: q,
                    b: p,
                    half_w: t.width / 2.0,
                };
                let clear_of_new = placed.iter().all(|(g, l, n)| {
                    *l != t.layer || *n == t.net || g.distance_to(&geom) >= clr - ON_EPS
                });
                (clear_of_new && session.probe(&geom, t.layer, &t.net, clr).legal)
                    .then_some((geom, p))
            });
            match stub {
                Some((geom, p)) => {
                    placed.push((geom, t.layer, t.net.clone()));
                    added.push(Trace {
                        start: q,
                        end: p,
                        width: t.width,
                        layer: t.layer,
                        net: t.net.clone(),
                        source: t.source,
                    });
                }
                None => report.stranded.push((q, t.net.clone(), t.layer)),
            }
        }
    }
    report.landed = added.len();
    pcb.traces.extend(added);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::ecad::PadType;

    fn trace(a: (f64, f64), b: (f64, f64), net: &str) -> Trace {
        Trace {
            start: Vec2::new(a.0, a.1),
            end: Vec2::new(b.0, b.1),
            width: 0.09,
            layer: PcbLayer::FCu,
            net: net.into(),
            source: None,
        }
    }

    fn board() -> Pcb {
        let mut pcb = super::super::legalize::tests::board();
        pcb.rules.default_rules.clearance = 0.09;
        pcb.rules.default_rules.trace_width = 0.09;
        pcb
    }

    /// hart-bms-hv's +3V3 T: the stem ends one trace width (0.09 mm) from the
    /// bar's centre line. The copper edges touch, so vcad called it joined;
    /// KiCad sees a dangling end. Landing adds the 0.09 mm stub onto the bar.
    #[test]
    fn tangent_t_junction_gets_a_stub_onto_the_centerline() {
        let mut pcb = board();
        pcb.traces
            .push(trace((24.99, 57.82), (24.99, 55.84), "+3V3"));
        pcb.traces
            .push(trace((27.18, 55.56), (25.08, 57.72), "+3V3"));
        assert!(!end_on_copper(
            &pcb,
            1,
            Vec2::new(25.08, 57.72),
            PcbLayer::FCu,
            "+3V3"
        ));
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.landed, 1, "{r:?}");
        assert!(r.stranded.is_empty());
        let stub = pcb.traces.last().unwrap();
        assert_eq!(stub.start, Vec2::new(25.08, 57.72));
        assert!((stub.end.x - 24.99).abs() < 1e-9 && (stub.end.y - 57.72).abs() < 1e-9);
        for (i, t) in pcb.traces.iter().enumerate() {
            for q in [t.start, t.end] {
                let on = end_on_copper(&pcb, i, q, t.layer, &t.net);
                // the bar's two ends and the stem's far end lead off the
                // fixture; only the junction must be on copper
                let free_end = [(24.99, 57.82), (24.99, 55.84), (27.18, 55.56)]
                    .iter()
                    .any(|&(x, y)| dist(q, Vec2::new(x, y)) < 1e-9);
                assert!(on || free_end, "end {q:?} of trace {i} still dangles");
            }
        }
    }

    /// Two nets: the stub would cross foreign copper, so it is not placed and
    /// the end is reported instead of being silently left.
    #[test]
    fn illegal_stub_is_reported_not_placed() {
        let mut pcb = board();
        pcb.traces.push(trace((0.0, 0.0), (0.0, 5.0), "A"));
        pcb.traces.push(trace((0.09, 2.5), (3.0, 2.5), "A"));
        // a foreign track hugging the gap between the stem end and the bar
        pcb.traces.push(trace((0.045, 1.0), (0.045, 4.0), "B"));
        let obstacles = pcb.clone();
        let n = pcb.traces.len();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(pcb.traces.len(), n, "no stub may be placed");
        assert_eq!(r.landed, 0);
        assert!(r
            .stranded
            .iter()
            .any(|(q, net, _)| net == "A" && dist(*q, Vec2::new(0.09, 2.5)) < 1e-9));
    }

    fn toll_drain_board() -> Pcb {
        // A TOLL drain: anchor 2.9 x 8.7 plus two tabs, as KiCad's
        // Infineon_PG-HSOF-8-1 pad "3" draws them (pad frame).
        let poly = vec![
            Vec2::new(-5.15, -4.85),
            Vec2::new(-1.45, -4.85),
            Vec2::new(-1.45, -4.35),
            Vec2::new(1.45, -4.35),
            Vec2::new(1.45, -5.05),
            Vec2::new(2.85, -5.05),
            Vec2::new(2.85, 5.05),
            Vec2::new(1.45, 5.05),
            Vec2::new(1.45, 4.35),
            Vec2::new(-1.45, 4.35),
            Vec2::new(-1.45, 4.85),
            Vec2::new(-5.15, 4.85),
        ];
        let pad = Pad {
            number: "3".into(),
            pad_type: PadType::SMD,
            shape: PadShape::Custom { vertices: poly },
            position: Vec2::new(0.0, 0.0),
            rotation: 0.0,
            layers: vec![PcbLayer::FCu],
            drill: None,
            net: Some("MID".into()),
        };
        let mut pcb = board();
        pcb.footprints.push(Footprint {
            reference: "Q1".into(),
            value: String::new(),
            footprint_name: "TOLL".into(),
            position: Vec2::new(13.8, 8.0),
            rotation: 0.0,
            front: true,
            pads: vec![pad],
            graphics: vec![],
            model_3d: None,
            properties: Default::default(),
        });
        pcb
    }

    /// The pad half of the hart repro: a track ending at (13.8, 13.04) is
    /// inside the TOLL drain's bounding box but 0.69 mm off its copper.
    #[test]
    fn end_in_custom_pad_bbox_lands_on_the_anchor() {
        let mut pcb = toll_drain_board();
        let (fp, pad) = (&pcb.footprints[0], &pcb.footprints[0].pads[0]);
        assert!(!point_on_pad(fp, pad, Vec2::new(13.8, 13.04)));
        assert!(point_on_pad(fp, pad, Vec2::new(13.8, 12.3)));
        assert!(point_on_pad(fp, pad, Vec2::new(16.6, 13.0)), "tab copper");
        pcb.traces.push(trace((13.8, 18.44), (13.8, 13.04), "MID"));
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.landed, 1, "{r:?}");
        let stub = pcb.traces.last().unwrap();
        assert_eq!(stub.end, Vec2::new(13.8, 8.0), "lands on the pad anchor");
        assert!(end_on_copper(
            &pcb,
            pcb.traces.len() - 1,
            stub.end,
            PcbLayer::FCu,
            "MID"
        ));
    }

    /// An end already on copper (end-to-end joint, T onto the centre line,
    /// inside a rect pad) is left alone.
    #[test]
    fn landed_ends_are_untouched() {
        let mut pcb = board();
        pcb.traces.push(trace((0.0, 0.0), (0.0, 5.0), "A"));
        pcb.traces.push(trace((0.0, 2.5), (3.0, 2.5), "A"));
        pcb.traces.push(trace((3.0, 2.5), (3.0, 4.0), "A"));
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.landed, 0);
        assert_eq!(pcb.traces.len(), 3);
    }
}
