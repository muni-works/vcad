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
//! against the board's clearance and no-track areas first. One that would not
//! be legal is left out and its end is reported instead.

use vcad_ir::ecad::{Footprint, Pad, PadShape, Pcb, PcbLayer, Trace, Via};
use vcad_ir::Vec2;

use crate::session::RouteSession;
use crate::spatial::{pad_geom, point_in_polygon, segment_polygon_intersects, CopperGeom};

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
    /// Dead ends trimmed back to where they cross same-net copper: a track
    /// that runs over another of its net mid-span and stops short of
    /// anything is joined only at the crossing, which KiCad does not count.
    pub trimmed: usize,
    /// Input-copper ends it would have trimmed back, and kept
    /// ([`crate::input_copper`]).
    pub kept_input: Vec<crate::input_copper::InputNote>,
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

/// Where segment `a`–`b` crosses segment `c`–`d`, as the parameter along
/// `a`–`b` (0..=1), or `None` if they do not cross (parallel included).
fn crossing(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> Option<f64> {
    let (r, s) = (
        Vec2::new(b.x - a.x, b.y - a.y),
        Vec2::new(d.x - c.x, d.y - c.y),
    );
    let den = r.x * s.y - r.y * s.x;
    if den.abs() <= f64::EPSILON {
        return None;
    }
    let (qx, qy) = (c.x - a.x, c.y - a.y);
    let t = (qx * s.y - qy * s.x) / den;
    let u = (qx * r.y - qy * r.x) / den;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some(t)
}

/// `q` in the pad's own frame (origin at the pad anchor, axes along the pad).
fn pad_local(fp: &Footprint, pad: &Pad, q: Vec2) -> (Vec2, Vec2, f64) {
    let c = crate::geometry::pad_world_position(fp, pad);
    let rot = (fp.rotation + pad.rotation).to_radians();
    let (s, co) = rot.sin_cos();
    let (dx, dy) = (q.x - c.x, q.y - c.y);
    (Vec2::new(dx * co + dy * s, -dx * s + dy * co), c, rot)
}

/// The pad as a box swept by a radius: the box's half extents, and the radius.
/// Exact for every shape but a custom outline, which only gets its bound. A
/// rounded corner's radius is its ratio of the shorter side, as KiCad writes it.
fn pad_core(shape: &PadShape) -> (Vec2, f64) {
    let (w, h) = crate::geometry::pad_dimensions(shape);
    let ratio = match shape {
        PadShape::Rect { .. } | PadShape::Custom { .. } => 0.0,
        PadShape::RoundRect { corner_ratio, .. } => corner_ratio.clamp(0.0, 0.5),
        PadShape::Circle { .. } | PadShape::Oval { .. } => 0.5,
    };
    let r = ratio * w.min(h);
    (Vec2::new(w / 2.0 - r, h / 2.0 - r), r)
}

/// The point of the box of half extents `half` nearest to `p`.
fn clamp_to(p: Vec2, half: Vec2) -> Vec2 {
    Vec2::new(p.x.clamp(-half.x, half.x), p.y.clamp(-half.y, half.y))
}

/// Whether `q` lies on the pad's real copper (its exact shape, not a bound).
pub fn point_on_pad(fp: &Footprint, pad: &Pad, q: Vec2) -> bool {
    let (l, _, _) = pad_local(fp, pad, q);
    match &pad.shape {
        PadShape::Custom { vertices } => vertices.len() >= 3 && point_in_polygon(l, vertices),
        shape => {
            let (core, r) = pad_core(shape);
            dist(l, clamp_to(l, core)) <= r + ON_EPS
        }
    }
}

/// A point of the pad's real copper to land a stub on, near `q`.
fn pad_landing(fp: &Footprint, pad: &Pad, q: Vec2) -> Vec2 {
    let (l, c, rot) = pad_local(fp, pad, q);
    let inset = 1e-4;
    let local = match &pad.shape {
        // A custom pad's anchor is always copper; its outline is only known
        // as a hull, so land on the anchor.
        PadShape::Custom { .. } => return c,
        // the nearest point of the copper, pulled in from its rim
        shape => {
            let (core, r) = pad_core(shape);
            let core = Vec2::new((core.x - inset).max(0.0), (core.y - inset).max(0.0));
            let k = clamp_to(l, core);
            let (dx, dy) = (l.x - k.x, l.y - k.y);
            let (n, r) = (dx.hypot(dy), (r - inset).max(0.0));
            if n <= r {
                l
            } else {
                Vec2::new(k.x + dx * r / n, k.y + dy * r / n)
            }
        }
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
    on_copper(pcb, ti, q, layer, net, 1.0)
}

/// How far from a via's centre, as a fraction of its radius, an end must lie
/// for the landing pass to leave it alone. KiCad joins an end anywhere inside
/// the via, but one a micron inside the rim is an open after any rounding, so
/// the pass snaps such ends to the centre.
const VIA_FIRM: f64 = 0.5;

/// [`end_on_copper`] with vias counted only within `via_reach` × radius.
fn on_copper(pcb: &Pcb, ti: usize, q: Vec2, layer: PcbLayer, net: &str, via_reach: f64) -> bool {
    pcb.traces.iter().enumerate().any(|(j, u)| {
        j != ti
            && u.net == net
            && u.layer == layer
            && dist(q, closest_on_segment(q, u.start, u.end)) <= u.width / 2.0 + ON_EPS
    }) || pcb.vias.iter().any(|v| {
        v.net == net
            && via_on_layer(v, layer)
            && dist(q, v.position) <= via_reach * v.diameter / 2.0 + ON_EPS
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
    // (trace, which end: false = start, new end point)
    let mut trims: Vec<(usize, bool, Vec2)> = Vec::new();
    for ti in 0..pcb.traces.len() {
        let t = pcb.traces[ti].clone();
        for (is_end, q) in [(false, t.start), (true, t.end)] {
            if on_copper(pcb, ti, q, t.layer, &t.net, VIA_FIRM)
                || added
                    .iter()
                    .any(|s| s.net == t.net && s.layer == t.layer && dist(s.start, q) <= ON_EPS)
            {
                continue;
            }
            let targets = landings(pcb, ti, q);
            if targets.is_empty() {
                // Touches nothing of its net. If the track crosses same-net
                // copper on the way, it is joined only there, mid-span, which
                // KiCad does not count: end it at the nearest such crossing.
                // Trimming only removes copper, so no clearance can break.
                // Only when the other end is anchored: a track free at both
                // ends is not a near miss, and trimming it could collapse it.
                let far = if is_end { t.start } else { t.end };
                if !end_on_copper(pcb, ti, far, t.layer, &t.net) {
                    continue;
                }
                let cut = pcb
                    .traces
                    .iter()
                    .enumerate()
                    .filter(|(j, u)| *j != ti && u.net == t.net && u.layer == t.layer)
                    .filter_map(|(_, u)| crossing(q, far, u.start, u.end))
                    .filter(|&p| p > ON_EPS && p < 1.0 - ON_EPS)
                    .min_by(|a, b| a.total_cmp(b));
                if let Some(p) = cut {
                    if crate::input_copper::is_input(t.source) {
                        report
                            .kept_input
                            .push(crate::input_copper::InputNote::trace(
                                "land",
                                &t,
                                "would trim it back to where it crosses its net's copper",
                            ));
                        continue;
                    }
                    let x = Vec2::new(q.x + (far.x - q.x) * p, q.y + (far.y - q.y) * p);
                    trims.push((ti, is_end, x));
                }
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
                // the probe only sees a no-track area's boundary, not a stub inside
                let fenced = obstacles.keepouts.iter().any(|k| {
                    k.no_tracks
                        && k.layers.contains(&t.layer)
                        && segment_polygon_intersects(q, p, &k.outline)
                });
                (clear_of_new && !fenced && session.probe(&geom, t.layer, &t.net, clr).legal)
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
                        // a stub is ours even when it lands input copper
                        source: if crate::input_copper::is_input(t.source) {
                            Some(vcad_ir::ecad::CopperSource::Autoroute)
                        } else {
                            t.source
                        },
                    });
                }
                None => report.stranded.push((q, t.net.clone(), t.layer)),
            }
        }
    }
    report.landed = added.len();
    report.trimmed = trims.len();
    for (ti, is_end, x) in trims {
        let t = &mut pcb.traces[ti];
        if is_end {
            t.end = x;
        } else {
            t.start = x;
        }
    }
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
    /// the end is reported instead of being silently left. Without the foreign
    /// track the same stub is placed, so nothing else is what refuses it.
    #[test]
    fn illegal_stub_is_reported_not_placed() {
        let land = |foreign: bool| {
            let mut pcb = board();
            pcb.traces.push(trace((20.0, 5.0), (20.0, 10.0), "A"));
            pcb.traces.push(trace((20.09, 7.5), (23.0, 7.5), "A"));
            if foreign {
                // hugging the gap between the stem end and the bar
                pcb.traces.push(trace((20.045, 6.0), (20.045, 9.0), "B"));
            }
            let obstacles = pcb.clone();
            let n = pcb.traces.len();
            let r = land_trace_ends(&mut pcb, &obstacles);
            let reported = r
                .stranded
                .iter()
                .any(|(q, net, _)| net == "A" && dist(*q, Vec2::new(20.09, 7.5)) < 1e-9);
            (pcb.traces.len() - n, r.landed, reported)
        };
        assert_eq!(land(true), (0, 0, true), "no stub may be placed");
        assert_eq!(land(false), (1, 1, false));
    }

    /// The stub would lie wholly inside a no-track area: same treatment. The
    /// area on another layer, or one that allows tracks, is no obstacle.
    #[test]
    fn no_stub_is_added_inside_a_no_track_area() {
        let landed = |layer: PcbLayer, no_tracks: bool| {
            let mut pcb = board();
            pcb.traces.push(trace((20.0, 5.0), (20.0, 10.0), "A"));
            pcb.traces.push(trace((20.09, 7.5), (23.0, 7.5), "A"));
            pcb.keepouts = vec![vcad_ir::ecad::Keepout {
                outline: [(19.0, 6.0), (24.0, 6.0), (24.0, 9.0), (19.0, 9.0)]
                    .map(|(x, y)| Vec2::new(x, y))
                    .to_vec(),
                layers: vec![layer],
                no_tracks,
                no_vias: false,
                no_pour: false,
                no_components: false,
                part: None,
            }];
            let obstacles = pcb.clone();
            let r = land_trace_ends(&mut pcb, &obstacles);
            let reported = r
                .stranded
                .iter()
                .any(|(q, _, _)| dist(*q, Vec2::new(20.09, 7.5)) < 1e-9);
            (r.landed, reported)
        };
        assert_eq!(landed(PcbLayer::FCu, true), (0, true));
        assert_eq!(landed(PcbLayer::BCu, true), (1, false));
        assert_eq!(landed(PcbLayer::FCu, false), (1, false));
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

    /// hart's QSPI_SS: a track crosses a same-net track mid-span and dead-ends
    /// 0.16 mm past it. KiCad does not join a mid-span crossing, so the
    /// overshoot is trimmed and the end lands on the crossing.
    #[test]
    fn dead_end_past_a_crossing_is_trimmed_to_it() {
        let mut pcb = board();
        pcb.traces.push(trace(
            (18.037651, 53.803125),
            (24.337651, 53.803125),
            "QSPI_SS",
        ));
        pcb.traces
            .push(trace((20.9, 51.85), (20.9, 54.01), "QSPI_SS"));
        // the rest of the net, so only the stem's far end is a dead end
        pcb.traces
            .push(trace((18.037651, 53.803125), (18.037651, 50.0), "QSPI_SS"));
        pcb.traces
            .push(trace((24.337651, 53.803125), (24.337651, 50.0), "QSPI_SS"));
        pcb.traces
            .push(trace((20.9, 51.85), (20.9, 48.0), "QSPI_SS"));
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.trimmed, 1, "{r:?}");
        let stem = &pcb.traces[1];
        assert_eq!(stem.start, Vec2::new(20.9, 51.85));
        assert!((stem.end.x - 20.9).abs() < 1e-9 && (stem.end.y - 53.803125).abs() < 1e-9);
        assert!(end_on_copper(&pcb, 1, stem.end, PcbLayer::FCu, "QSPI_SS"));
    }

    /// The same overshoot drawn by the board source is kept as drawn, and noted.
    #[test]
    fn an_input_dead_end_is_kept_and_noted() {
        let mut pcb = board();
        pcb.traces
            .push(trace((18.037651, 53.803125), (24.337651, 53.803125), "SIG"));
        let mut stem = trace((20.9, 51.85), (20.9, 54.01), "SIG");
        stem.source = Some(vcad_ir::ecad::CopperSource::Input);
        pcb.traces.push(stem.clone());
        pcb.traces
            .push(trace((18.037651, 53.803125), (18.037651, 50.0), "SIG"));
        pcb.traces
            .push(trace((24.337651, 53.803125), (24.337651, 50.0), "SIG"));
        pcb.traces.push(trace((20.9, 51.85), (20.9, 48.0), "SIG"));
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.trimmed, 0, "{r:?}");
        assert_eq!(pcb.traces[1], stem);
        assert_eq!(r.kept_input.len(), 1);
        assert_eq!(r.kept_input[0].step, "land");
    }

    /// hart's PACK_NEG: an end 0.0147 mm outside a 10 mm round THT pad lands
    /// on the nearest point of the disc, not a 5 mm stub to its centre.
    #[test]
    fn end_just_outside_a_round_pad_lands_on_its_rim() {
        let mut pcb = board();
        let pad = Pad {
            number: "2".into(),
            pad_type: PadType::THT,
            shape: PadShape::Circle { diameter: 10.0 },
            position: Vec2::new(0.0, 0.0),
            rotation: 0.0,
            layers: vec![PcbLayer::FCu, PcbLayer::BCu],
            drill: None,
            net: Some("PACK_NEG".into()),
        };
        pcb.footprints.push(Footprint {
            reference: "J5".into(),
            value: String::new(),
            footprint_name: "lug".into(),
            position: Vec2::new(104.0, 41.0),
            rotation: 0.0,
            front: true,
            pads: vec![pad],
            graphics: vec![],
            model_3d: None,
            properties: Default::default(),
        });
        // on the ray from the pad centre, 5.0147 mm out
        let dir = Vec2::new(102.14 - 104.0, 36.343 - 41.0);
        let n = dir.x.hypot(dir.y);
        let q = Vec2::new(104.0 + dir.x / n * 5.0147, 41.0 + dir.y / n * 5.0147);
        pcb.traces
            .push(trace((q.x - 3.0, q.y), (q.x, q.y), "PACK_NEG"));
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.landed, 1, "{r:?}");
        let stub = pcb.traces.last().unwrap();
        assert!(
            dist(stub.start, stub.end) < 0.02,
            "short stub, not to the centre: {stub:?}"
        );
        assert!(end_on_copper(
            &pcb,
            pcb.traces.len() - 1,
            stub.end,
            PcbLayer::FCu,
            "PACK_NEG"
        ));
    }

    /// An end already on copper (end-to-end joint, T onto the centre line,
    /// inside a rect pad) is left alone.
    /// hart's +3V3: an F.Cu end 0.199 mm off the centre of a 0.4 mm via is
    /// joined by KiCad, but only by a micron; it is snapped to the centre.
    #[test]
    fn end_on_a_via_rim_is_snapped_to_its_centre() {
        let mut pcb = board();
        pcb.traces
            .push(trace((10.0, 55.44), (13.57, 55.44), "+3V3"));
        pcb.vias.push(Via {
            position: Vec2::new(13.547574, 55.242426),
            diameter: 0.4,
            drill: 0.2,
            start_layer: PcbLayer::FCu,
            end_layer: PcbLayer::BCu,
            net: "+3V3".into(),
            source: None,
            via_type: None,
        });
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.landed, 1, "{r:?}");
        let stub = pcb.traces.last().unwrap();
        assert!(
            dist(stub.end, Vec2::new(13.547574, 55.242426)) < 1e-9
                || dist(stub.start, Vec2::new(13.547574, 55.242426)) < 1e-9
        );
    }

    /// Ends that KiCad already joins get no stub: a T onto the centre line, one
    /// inside the bar's width but off its centre line, and end-to-end joints.
    #[test]
    fn landed_ends_are_untouched() {
        let mut pcb = board();
        pcb.traces.push(trace((20.0, 5.0), (20.0, 10.0), "A"));
        pcb.traces.push(trace((20.0, 7.5), (23.0, 7.5), "A"));
        pcb.traces.push(trace((23.0, 7.5), (23.0, 9.0), "A"));
        pcb.traces.push(trace((20.03, 9.0), (23.0, 9.0), "A"));
        let obstacles = pcb.clone();
        let r = land_trace_ends(&mut pcb, &obstacles);
        assert_eq!(r.landed, 0, "{r:?}");
        assert!(r.stranded.is_empty(), "{r:?}");
        assert_eq!(pcb.traces.len(), 4);
    }

    /// One 2 x 1 mm pad at (10, 10), in the given shape and turned by `rot`.
    fn pad_board(shape: PadShape, rot: f64) -> Pcb {
        let mut pcb = board();
        pcb.footprints.push(Footprint {
            reference: "R1".into(),
            value: String::new(),
            footprint_name: "r".into(),
            position: Vec2::new(10.0, 10.0),
            rotation: rot,
            front: true,
            pads: vec![Pad {
                number: "1".into(),
                pad_type: PadType::SMD,
                shape,
                position: Vec2::new(0.0, 0.0),
                rotation: 0.0,
                layers: vec![PcbLayer::FCu],
                drill: None,
                net: Some("A".into()),
            }],
            graphics: vec![],
            model_3d: None,
            properties: Default::default(),
        });
        pcb
    }

    /// The corner a rounded pad does not have is not its copper: an end there is
    /// inside the bounding rectangle, but off the pad's copper.
    #[test]
    fn end_in_a_rounded_pads_missing_corner_is_landed_on_its_copper() {
        // (ratio, corner radius); 0.5 rounds the short side fully
        for (corner_ratio, r) in [(0.25, 0.25), (0.5, 0.5)] {
            for rot in [0.0, 30.0, 90.0] {
                let shape = PadShape::RoundRect {
                    width: 2.0,
                    height: 1.0,
                    corner_ratio,
                };
                let mut pcb = pad_board(shape, rot);
                // `d` out from the corner arc's centre along its diagonal
                let at = |d: f64| {
                    let k = d * std::f64::consts::FRAC_1_SQRT_2;
                    let (x, y) = (1.0 - r + k, 0.5 - r + k);
                    let (s, c) = f64::to_radians(rot).sin_cos();
                    Vec2::new(10.0 + x * c - y * s, 10.0 + x * s + y * c)
                };
                let (fp, pad) = (&pcb.footprints[0], &pcb.footprints[0].pads[0]);
                let case = format!("ratio {corner_ratio}, turned {rot}");
                assert!(point_on_pad(fp, pad, at(r - 0.002)), "inside, {case}");
                assert!(!point_on_pad(fp, pad, at(r + 0.002)), "outside, {case}");

                // still inside the rectangle, whose corner is at r * sqrt(2)
                let q = at(r + 0.05);
                let far = at(r + 3.0);
                pcb.traces.push(trace((far.x, far.y), (q.x, q.y), "A"));
                let obstacles = pcb.clone();
                let landed = land_trace_ends(&mut pcb, &obstacles);
                assert_eq!(landed.landed, 1, "{case}: {landed:?}");
                let stub = pcb.traces.last().unwrap();
                assert!(dist(stub.start, stub.end) < 0.06, "{case}: {stub:?}");
                let (fp, pad) = (&pcb.footprints[0], &pcb.footprints[0].pads[0]);
                assert!(
                    point_on_pad(fp, pad, stub.end) || point_on_pad(fp, pad, stub.start),
                    "{case}: {stub:?}"
                );
            }
        }
    }

    /// A square-cornered pad keeps its corners.
    #[test]
    fn a_rect_pad_reaches_its_corners() {
        let shape = PadShape::Rect {
            width: 2.0,
            height: 1.0,
        };
        let pcb = pad_board(shape, 0.0);
        let (fp, pad) = (&pcb.footprints[0], &pcb.footprints[0].pads[0]);
        assert!(point_on_pad(fp, pad, Vec2::new(10.998, 10.498)));
        assert!(!point_on_pad(fp, pad, Vec2::new(11.002, 10.498)));
    }
}
