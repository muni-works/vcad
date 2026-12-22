//! Zone fill (copper pour) algorithm.
//!
//! Generates filled zone polygons for PCB copper pours. A zone is a region
//! of copper connected to a net. The pour is the zone outline with exact
//! clearance voids knocked out around every other-net copper element (traces,
//! pads, vias) and thermal-relief spokes formed around same-net pads.
//!
//! Geometry is computed with the kernel-native [`poly2d`] polygon-boolean
//! engine — the same snap-rounded exact-arithmetic engine behind sheet-metal
//! flat patterns — so voids are real subtracted regions, not discarded intent.

use vcad_ir::ecad::{Pad, PadShape, Pcb, PcbLayer, ThermalReliefStyle, Zone};
use vcad_ir::Vec2;
use vcad_kernel_math::Point2;
use vcad_kernel_sheet::poly2d::{self, Poly};

/// Segments used to polygonize a full circle (via/round clearance).
const CIRCLE_SEG: usize = 32;
/// Segments used to polygonize each semicircular trace cap.
const CAP_SEG: usize = 10;
/// Fallback thermal-relief spoke width (mm) when the zone leaves it unset.
const DEFAULT_SPOKE_WIDTH: f64 = 0.5;

/// Filled zone result after copper pour calculation.
#[derive(Debug, Clone, serde::Serialize)]
pub struct FilledZone {
    /// Filled polygons. Each entry is a closed ring in board coordinates;
    /// outer rings (copper) are CCW and clearance voids (holes) are CW, so an
    /// even-odd or non-zero fill renders the pour with its cut-outs correctly.
    pub polygons: Vec<Vec<Vec2>>,
    /// Net this zone is assigned to.
    pub net: String,
    /// Layer this zone is on.
    pub layer: PcbLayer,
}

/// Fill all zones on a PCB.
///
/// For each zone, this computes filled copper polygons with exact clearance
/// voids around copper elements belonging to other nets and thermal relief
/// around same-net pads.
///
/// # Returns
///
/// A vector of [`FilledZone`] results, one per input zone.
#[tracing::instrument(level = "info", skip_all)]
pub fn fill_zones(pcb: &Pcb) -> Vec<FilledZone> {
    pcb.zones.iter().map(|zone| fill_zone(pcb, zone)).collect()
}

/// Fill a single zone by subtracting every clearance region from its outline.
pub(crate) fn fill_zone(pcb: &Pcb, zone: &Zone) -> FilledZone {
    // Subject: the zone outline (CCW) with its user-declared holes (CW).
    let subject = Poly {
        outer: ccw(ring_to_pts(&zone.outline)),
        holes: zone
            .holes
            .iter()
            .filter(|h| h.len() >= 3)
            .map(|h| cw(ring_to_pts(h)))
            .collect(),
    };

    // Clip: the union of every clearance void to remove from the pour.
    let mut clips = collect_clearance_regions(pcb, zone);

    // Copper ends before the board does: at its outer edge, and around cutouts
    // and slots, where it would lie bare on the milled wall.
    clips.extend(edge_regions(pcb, zone));

    // A keepout that forbids pours is left bare right up to its outline, like
    // KiCad does it.
    clips.extend(
        pcb.keepouts
            .iter()
            .filter(|k| k.no_pour && k.layers.contains(&zone.layer) && k.outline.len() >= 3)
            .map(|k| Poly::new(ccw(ring_to_pts(&k.outline)))),
    );

    let filled = if clips.is_empty() {
        vec![subject]
    } else {
        poly2d::difference(&[subject], &clips)
    };

    // Orphan removal: a fill can be cut by other-net copper into pieces, and a
    // piece that reaches none of its own net's copper is floating metal — it
    // carries no current, it is a DRC `NetIslands` error, and every EDA tool
    // drops it before plotting. Keep the largest piece unconditionally, so a
    // zone poured before its net has been routed or stitched still renders as
    // the plane the designer drew.
    let anchors = same_net_anchors(pcb, zone);
    let biggest = filled
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.area().total_cmp(&b.1.area()))
        .map(|(i, _)| i);

    // Emit outer + hole rings, dropping copper islands below the minimum area.
    let mut polygons = Vec::new();
    for (i, poly) in filled.iter().enumerate() {
        if zone.min_area > 0.0 && poly.area() < zone.min_area {
            continue;
        }
        if Some(i) != biggest
            && !anchors
                .iter()
                .any(|&a| poly2d::contains_point(poly, Point2::new(a.x, a.y)))
        {
            continue;
        }
        polygons.push(pts_to_ring(&poly.outer));
        for hole in &poly.holes {
            polygons.push(pts_to_ring(hole));
        }
    }

    FilledZone {
        polygons,
        net: zone.net.clone(),
        layer: zone.layer,
    }
}

/// One connected piece of poured copper: an outline and the gaps in it.
#[derive(Debug, Clone, PartialEq)]
pub struct PourPiece {
    /// Net the copper belongs to.
    pub net: String,
    /// Outer ring (CCW, not closed).
    pub outer: Vec<Vec2>,
    /// Gaps inside `outer` (CW, not closed).
    pub holes: Vec<Vec<Vec2>>,
}

/// Two pours of different nets touch or cover the same area.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error(
    "the copper pours of nets \"{a}\" and \"{b}\" on {layer:?} touch or overlap, which would short them. \
     vcad doesn't use zone priorities yet. If this board comes from KiCad, export its \
     fabrication files from KiCad; otherwise change the outlines so that there is a gap between them"
)]
pub struct PourOverlap {
    /// Net of one pour.
    pub a: String,
    /// Net of the other pour.
    pub b: String,
    /// Layer both are on.
    pub layer: PcbLayer,
}

/// The poured copper of one layer, in an order that is safe to paint.
///
/// Fab formats paint a piece by filling its outline and then clearing its gaps,
/// and clearing removes whatever was painted there before. So no two pieces may
/// share copper, and a piece has to come before those inside its gaps: a plane
/// before the island in it, and that before an island in the island.
///
/// Pours of one net, or of nets joined by a net tie, are merged where they meet.
/// Pours of other nets that meet are an error, even if they only share an edge.
pub fn pours_in_paint_order(pcb: &Pcb, layer: PcbLayer) -> Result<Vec<PourPiece>, PourOverlap> {
    // The pieces of each zone. Pieces of one zone never overlap.
    let zones: Vec<(&str, Vec<Poly>)> = pcb
        .zones
        .iter()
        .filter(|z| z.layer == layer)
        .map(|zone| (zone.net.as_str(), pieces_of(fill_zone(pcb, zone))))
        .collect();

    // Merge the zones that share copper; `group[i]` is the lowest zone in it.
    let mut group: Vec<usize> = (0..zones.len()).collect();
    for i in 0..zones.len() {
        for j in 0..i {
            if !pours_meet(&zones[i].1, &zones[j].1) {
                continue;
            }
            let (a, b) = (zones[j].0, zones[i].0);
            let tied = |t: &vcad_ir::ecad::NetTie| {
                t.nets.iter().any(|n| n == a) && t.nets.iter().any(|n| n == b)
            };
            if a != b && !pcb.net_ties.iter().any(tied) {
                return Err(PourOverlap {
                    a: a.to_string(),
                    b: b.to_string(),
                    layer,
                });
            }
            let (from, to) = (group[i].max(group[j]), group[i].min(group[j]));
            group
                .iter_mut()
                .filter(|g| **g == from)
                .for_each(|g| *g = to);
        }
    }

    let mut pieces: Vec<(&str, Poly)> = Vec::new();
    for g in 0..zones.len() {
        let members: Vec<usize> = (0..zones.len()).filter(|&i| group[i] == g).collect();
        let polys: Vec<Poly> = members.iter().flat_map(|&i| zones[i].1.clone()).collect();
        let polys = if members.len() > 1 {
            poly2d::union_all(&polys)
        } else {
            polys
        };
        pieces.extend(polys.into_iter().map(|p| (zones[g].0, p)));
    }

    // Nothing overlaps any more, so a piece inside a gap is smaller than the
    // outline around it.
    pieces.sort_by(|a, b| outline_area(&b.1).total_cmp(&outline_area(&a.1)));
    Ok(pieces
        .into_iter()
        .map(|(net, p)| PourPiece {
            net: net.to_string(),
            outer: pts_to_ring(&p.outer),
            holes: p.holes.iter().map(|h| pts_to_ring(h)).collect(),
        })
        .collect())
}

/// Area inside the outer ring, gaps included.
fn outline_area(piece: &Poly) -> f64 {
    poly2d::signed_area_f(&piece.outer).abs()
}

/// The pieces of a fill, which lists each outline followed by its own gaps.
fn pieces_of(fill: FilledZone) -> Vec<Poly> {
    let mut pieces: Vec<Poly> = Vec::new();
    for ring in fill.polygons.iter().filter(|r| r.len() >= 3) {
        let ring = ring_to_pts(ring);
        match pieces.last_mut() {
            Some(piece) if poly2d::signed_area_f(&ring) < 0.0 => piece.holes.push(ring),
            _ => pieces.push(Poly::new(ccw(ring))),
        }
    }
    pieces
}

/// Whether the copper of two fills overlaps or touches, on poly2d's 1 µm grid.
fn pours_meet(a: &[Poly], b: &[Poly]) -> bool {
    a.iter().any(|p| {
        let ((px0, py0), (px1, py1)) = p.bbox();
        let g = poly2d::GRID_MM;
        let near: Vec<&Poly> = b
            .iter()
            .filter(|q| {
                let ((qx0, qy0), (qx1, qy1)) = q.bbox();
                px0 <= qx1 + g && px1 + g >= qx0 && py0 <= qy1 + g && py1 + g >= qy0
            })
            .collect();
        // Pieces that overlap or share an edge come out of a union as one.
        // Corners that only touch stay apart there, so look for those as well.
        near.iter().any(|q| {
            poly2d::union_all(&[p.clone(), (*q).clone()]).len() < 2
                || corner_on_edge(p, q)
                || corner_on_edge(q, p)
        })
    })
}

/// Whether a corner of `p` lies on an edge of `q`.
fn corner_on_edge(p: &Poly, q: &Poly) -> bool {
    let g = poly2d::GRID_MM;
    let ((x0, y0), (x1, y1)) = q.bbox();
    let corners: Vec<Point2> = std::iter::once(&p.outer)
        .chain(&p.holes)
        .flatten()
        .filter(|c| c.x >= x0 - g && c.x <= x1 + g && c.y >= y0 - g && c.y <= y1 + g)
        .copied()
        .collect();
    std::iter::once(&q.outer).chain(&q.holes).any(|ring| {
        (0..ring.len()).any(|i| {
            let (s, e) = (ring[i], ring[(i + 1) % ring.len()]);
            let (dx, dy) = (e.x - s.x, e.y - s.y);
            let l2 = dx * dx + dy * dy;
            corners.iter().any(|c| {
                let t = if l2 > 0.0 {
                    (((c.x - s.x) * dx + (c.y - s.y) * dy) / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (c.x - s.x - t * dx).hypot(c.y - s.y - t * dy) <= g
            })
        })
    })
}

/// What a pour has to stay out of at the board's edge: everything outside the
/// outline, every cutout, and a band as wide as the edge distance along both.
fn edge_regions(pcb: &Pcb, zone: &Zone) -> Vec<Poly> {
    let distance = pcb.rules.pour_edge_distance();
    let (lo, hi) = bounds(&zone.outline);
    let mut regions = Vec::new();

    let outline = &pcb.outline.vertices;
    if outline.len() >= 3 {
        // A frame around the zone and the board, with the board as its hole.
        let (blo, bhi) = bounds(outline);
        let (x0, y0) = (lo.x.min(blo.x) - 1.0, lo.y.min(blo.y) - 1.0);
        let (x1, y1) = (hi.x.max(bhi.x) + 1.0, hi.y.max(bhi.y) + 1.0);
        regions.push(Poly {
            outer: vec![
                Point2::new(x0, y0),
                Point2::new(x1, y0),
                Point2::new(x1, y1),
                Point2::new(x0, y1),
            ],
            holes: vec![cw(ring_to_pts(outline))],
        });
    }
    let cutouts = pcb.outline.cutouts.iter().filter(|c| c.len() >= 3);
    for ring in cutouts.clone() {
        regions.push(Poly::new(ccw(ring_to_pts(ring))));
    }

    for ring in std::iter::once(outline)
        .filter(|o| o.len() >= 3)
        .chain(cutouts)
    {
        for (i, &a) in ring.iter().enumerate() {
            let b = ring[(i + 1) % ring.len()];
            let near = a.x.min(b.x) - distance <= hi.x
                && a.x.max(b.x) + distance >= lo.x
                && a.y.min(b.y) - distance <= hi.y
                && a.y.max(b.y) + distance >= lo.y;
            if near && (b.x - a.x).hypot(b.y - a.y) > 1e-9 {
                regions.push(band_poly(a, b, distance));
            }
        }
    }
    regions
}

/// Lower and upper corner of a ring's bounding box.
fn bounds(ring: &[Vec2]) -> (Vec2, Vec2) {
    let empty = (Vec2::new(f64::MAX, f64::MAX), Vec2::new(f64::MIN, f64::MIN));
    ring.iter().fold(empty, |(lo, hi), p| {
        (
            Vec2::new(lo.x.min(p.x), lo.y.min(p.y)),
            Vec2::new(hi.x.max(p.x), hi.y.max(p.y)),
        )
    })
}

/// Points where the zone's own net has copper that the pour can flood into: its
/// pads on this layer, its vias (a via floods every layer it spans), and its
/// traces on this layer — sampled along their length, since a trace can cross an
/// island without either endpoint being inside it.
///
/// A filled island containing none of these reaches nothing.
fn same_net_anchors(pcb: &Pcb, zone: &Zone) -> Vec<Vec2> {
    /// Spacing (mm) at which a same-net trace is sampled for anchor points.
    const TRACE_SAMPLE_MM: f64 = 1.0;

    let mut pts = Vec::new();
    for footprint in &pcb.footprints {
        for pad in &footprint.pads {
            if pad.net.as_deref() == Some(zone.net.as_str()) && pad.layers.contains(&zone.layer) {
                pts.push(crate::geometry::pad_world_position(footprint, pad));
            }
        }
    }
    for via in &pcb.vias {
        if via.net == zone.net {
            pts.push(via.position);
        }
    }
    for trace in &pcb.traces {
        if trace.net != zone.net || trace.layer != zone.layer {
            continue;
        }
        let (dx, dy) = (trace.end.x - trace.start.x, trace.end.y - trace.start.y);
        let len = (dx * dx + dy * dy).sqrt();
        let steps = (len / TRACE_SAMPLE_MM).ceil().max(1.0) as usize;
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            pts.push(Vec2::new(trace.start.x + dx * t, trace.start.y + dy * t));
        }
    }
    pts
}

/// Build the set of clearance regions to subtract from a zone's pour.
fn collect_clearance_regions(pcb: &Pcb, zone: &Zone) -> Vec<Poly> {
    let clearance = zone.clearance;
    let mut clips: Vec<Poly> = Vec::new();

    // A clip whose bounding box is disjoint from the zone outline's bbox can't
    // change the difference — skip it up front so a partial pour on a dense
    // board doesn't pay for every far-away element's capsule in the boolean.
    let mut zmin = Vec2::new(f64::MAX, f64::MAX);
    let mut zmax = Vec2::new(f64::MIN, f64::MIN);
    for v in &zone.outline {
        zmin.x = zmin.x.min(v.x);
        zmin.y = zmin.y.min(v.y);
        zmax.x = zmax.x.max(v.x);
        zmax.y = zmax.y.max(v.y);
    }
    let hits_zone = |min: Vec2, max: Vec2| -> bool {
        max.x >= zmin.x && min.x <= zmax.x && max.y >= zmin.y && min.y <= zmax.y
    };

    // Other-net traces on this layer: capsule (thick segment) clearance.
    for trace in &pcb.traces {
        if trace.net == zone.net || trace.layer != zone.layer {
            continue;
        }
        let r = trace.width / 2.0 + clearance;
        let min = Vec2::new(
            trace.start.x.min(trace.end.x) - r,
            trace.start.y.min(trace.end.y) - r,
        );
        let max = Vec2::new(
            trace.start.x.max(trace.end.x) + r,
            trace.start.y.max(trace.end.y) + r,
        );
        if !hits_zone(min, max) {
            continue;
        }
        clips.push(capsule_poly(trace.start, trace.end, r));
    }

    // Other-net vias: circular clearance. (Same-net vias flood into the pour.)
    for via in &pcb.vias {
        if via.net == zone.net {
            continue;
        }
        let r = via.diameter / 2.0 + clearance;
        let min = Vec2::new(via.position.x - r, via.position.y - r);
        let max = Vec2::new(via.position.x + r, via.position.y + r);
        if !hits_zone(min, max) {
            continue;
        }
        clips.push(circle_poly(via.position, r));
    }

    // Pads: other-net pads get a full clearance void; same-net pads get
    // thermal relief (or flood, or a void) per the zone's thermal style.
    let gap = zone.thermal_gap.unwrap_or(clearance);
    let spoke = zone.thermal_spoke_width.unwrap_or(DEFAULT_SPOKE_WIDTH);
    for footprint in &pcb.footprints {
        let fr = footprint.rotation.to_radians();
        for pad in &footprint.pads {
            if !pad.layers.contains(&zone.layer) {
                continue;
            }
            let world = crate::geometry::pad_world_position(footprint, pad);
            let ang = fr + pad.rotation.to_radians();
            let (hw, hh) = pad_half_extents(pad);
            let same_net = pad.net.as_deref() == Some(zone.net.as_str());
            // Covers the worst case: thermal-relief spokes reach
            // (max_half_extent + gap) * 2 from the pad center.
            let reach = (hw.max(hh) + clearance.max(gap)) * 2.0;
            if !hits_zone(
                Vec2::new(world.x - reach, world.y - reach),
                Vec2::new(world.x + reach, world.y + reach),
            ) {
                continue;
            }

            if !same_net {
                clips.push(oriented_rect_poly(
                    world,
                    hw + clearance,
                    hh + clearance,
                    ang,
                ));
                continue;
            }
            match zone.thermal_relief {
                // Solid copper to the pad — nothing knocked out.
                ThermalReliefStyle::Direct => {}
                // Full antipad — the pad is not tied to the pour.
                ThermalReliefStyle::None => {
                    clips.push(oriented_rect_poly(world, hw + gap, hh + gap, ang));
                }
                // Cross-spoke thermal relief: clear the ring but keep 4 spokes.
                ThermalReliefStyle::Relief => {
                    clips.extend(thermal_relief_regions(world, hw, hh, ang, gap, spoke));
                }
            }
        }
    }

    clips
}

/// The cleared region of a cross-spoke thermal relief: the annulus around a
/// same-net pad (pad expanded by `gap`, minus the pad) with four axis spokes
/// of width `spoke` left as copper so the pad still ties to the pour.
fn thermal_relief_regions(
    center: Vec2,
    hw: f64,
    hh: f64,
    ang: f64,
    gap: f64,
    spoke: f64,
) -> Vec<Poly> {
    let outer = oriented_rect_poly(center, hw + gap, hh + gap, ang);
    let pad = oriented_rect_poly(center, hw, hh, ang);
    let reach = (hw.max(hh) + gap) * 2.0;
    let spoke_h = oriented_rect_poly(center, reach, spoke / 2.0, ang);
    let spoke_v = oriented_rect_poly(center, spoke / 2.0, reach, ang);
    // annulus minus spokes = the copper-clear region to subtract from the pour.
    poly2d::difference(&[outer], &[pad, spoke_h, spoke_v])
}

// --- polygon construction helpers ------------------------------------------

pub(crate) fn ring_to_pts(ring: &[Vec2]) -> Vec<Point2> {
    ring.iter().map(|v| Point2::new(v.x, v.y)).collect()
}

pub(crate) fn pts_to_ring(ring: &[Point2]) -> Vec<Vec2> {
    ring.iter().map(|p| Vec2::new(p.x, p.y)).collect()
}

/// Force a ring counter-clockwise (poly2d outer-ring convention).
pub(crate) fn ccw(mut ring: Vec<Point2>) -> Vec<Point2> {
    if poly2d::signed_area_f(&ring) < 0.0 {
        ring.reverse();
    }
    ring
}

/// Force a ring clockwise (poly2d hole-ring convention).
pub(crate) fn cw(mut ring: Vec<Point2>) -> Vec<Point2> {
    if poly2d::signed_area_f(&ring) > 0.0 {
        ring.reverse();
    }
    ring
}

/// A regular polygon approximating a disc of radius `r` about `c`.
pub(crate) fn circle_poly(c: Vec2, r: f64) -> Poly {
    let mut pts = Vec::with_capacity(CIRCLE_SEG);
    for i in 0..CIRCLE_SEG {
        let a = std::f64::consts::TAU * (i as f64) / (CIRCLE_SEG as f64);
        pts.push(Point2::new(c.x + r * a.cos(), c.y + r * a.sin()));
    }
    Poly::new(ccw(pts))
}

/// A capsule (stadium) — the Minkowski sum of segment `a`–`b` with a disc of
/// radius `r` — approximated with `CAP_SEG`-segment semicircular caps.
pub(crate) fn capsule_poly(a: Vec2, b: Vec2, r: f64) -> Poly {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-9 {
        return circle_poly(a, r);
    }
    let (px, py) = (-dy / len * r, dx / len * r); // left normal * r
    let base = py.atan2(px); // angle of +normal
    let pi = std::f64::consts::PI;

    let mut pts = Vec::with_capacity(2 * CAP_SEG + 4);
    // Left offset edge a->b.
    pts.push(Point2::new(a.x + px, a.y + py));
    pts.push(Point2::new(b.x + px, b.y + py));
    // Cap around b, sweeping over the +direction front to the right side.
    for k in 1..CAP_SEG {
        let t = base - pi * (k as f64) / (CAP_SEG as f64);
        pts.push(Point2::new(b.x + r * t.cos(), b.y + r * t.sin()));
    }
    // Right offset edge b->a.
    pts.push(Point2::new(b.x - px, b.y - py));
    pts.push(Point2::new(a.x - px, a.y - py));
    // Cap around a, sweeping over the back to the left side.
    for k in 1..CAP_SEG {
        let t = base + pi - pi * (k as f64) / (CAP_SEG as f64);
        pts.push(Point2::new(a.x + r * t.cos(), a.y + r * t.sin()));
    }
    Poly::new(ccw(pts))
}

/// Everything within `r` of the segment `a`–`b`, like [`capsule_poly`], but with
/// round ends that lie outside the true circle instead of inside it: copper cut
/// back by this keeps the full distance everywhere.
fn band_poly(a: Vec2, b: Vec2, r: f64) -> Poly {
    let along = (b.y - a.y).atan2(b.x - a.x);
    let (half, quarter) = (
        std::f64::consts::PI / (2 * CAP_SEG) as f64,
        std::f64::consts::FRAC_PI_2,
    );
    let tip = r / half.cos();
    let mut pts = Vec::with_capacity(2 * CAP_SEG + 4);
    for (end, from) in [(b, along - quarter), (a, along + quarter)] {
        let at = |angle: f64, r: f64| Point2::new(end.x + r * angle.cos(), end.y + r * angle.sin());
        pts.push(at(from, r));
        pts.extend((0..CAP_SEG).map(|k| at(from + half * (2 * k + 1) as f64, tip)));
        pts.push(at(from + 2.0 * quarter, r));
    }
    Poly::new(ccw(pts))
}

/// An axis-or-rotated rectangle of half-extents `hw`,`hh` about `center`.
fn oriented_rect_poly(center: Vec2, hw: f64, hh: f64, ang: f64) -> Poly {
    let (ca, sa) = (ang.cos(), ang.sin());
    let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
    let pts = corners
        .iter()
        .map(|(x, y)| Point2::new(center.x + x * ca - y * sa, center.y + x * sa + y * ca))
        .collect();
    Poly::new(ccw(pts))
}

/// Get the half-width and half-height of a pad's bounding box.
pub(crate) fn pad_half_extents(pad: &Pad) -> (f64, f64) {
    match &pad.shape {
        PadShape::Circle { diameter } => {
            let r = diameter / 2.0;
            (r, r)
        }
        PadShape::Rect { width, height }
        | PadShape::Oval { width, height }
        | PadShape::RoundRect { width, height, .. } => (width / 2.0, height / 2.0),
        PadShape::Custom { vertices } => {
            if vertices.is_empty() {
                return (0.0, 0.0);
            }
            let mut max_x: f64 = 0.0;
            let mut max_y: f64 = 0.0;
            for v in vertices {
                max_x = max_x.max(v.x.abs());
                max_y = max_y.max(v.y.abs());
            }
            (max_x, max_y)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::ecad::*;

    /// Create a minimal test PCB.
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
                layers: vec![
                    StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: PcbLayer::FCu,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: Some(1.5),
                        dielectric_er: Some(4.5),
                        material: Some("FR4".to_string()),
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
            nets: vec![
                Net {
                    id: "1".to_string(),
                    name: "VCC".to_string(),
                },
                Net {
                    id: "2".to_string(),
                    name: "GND".to_string(),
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
                    name: "Default".to_string(),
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
                net_class_assignments: std::collections::HashMap::new(),
                edge_clearance: 0.5,
                hole_to_hole: 0.5,
                min_annular_ring: 0.15,
                min_drill: 0.2,
            },
            footprints: vec![],
            traces: vec![Trace {
                start: Vec2::new(10.0, 20.0),
                end: Vec2::new(30.0, 20.0),
                width: 0.25,
                layer: PcbLayer::FCu,
                net: "1".to_string(),
                source: None,
            }],
            trace_arcs: vec![],
            vias: vec![],
            zones: vec![Zone {
                outline: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(50.0, 0.0),
                    Vec2::new(50.0, 40.0),
                    Vec2::new(0.0, 40.0),
                ],
                holes: vec![],
                net: "2".to_string(),
                layer: PcbLayer::FCu,
                clearance: 0.3,
                min_area: 0.0,
                fill_type: ZoneFillType::Solid,
                thermal_relief: ThermalReliefStyle::Relief,
                thermal_gap: Some(0.5),
                thermal_spoke_width: Some(0.5),
                priority: 0,
            }],
            keepouts: vec![],
            net_ties: vec![],
        }
    }

    /// Net copper area: signed shoelace sum (CCW outer adds, CW hole subtracts).
    fn area_of(filled: &FilledZone) -> f64 {
        filled
            .polygons
            .iter()
            .map(|ring| {
                let n = ring.len();
                let mut s = 0.0;
                for i in 0..n {
                    let a = ring[i];
                    let b = ring[(i + 1) % n];
                    s += a.x * b.y - b.x * a.y;
                }
                0.5 * s
            })
            .sum()
    }

    fn gnd_pad_at(pos: Vec2) -> Footprint {
        Footprint {
            reference: "TP1".into(),
            value: String::new(),
            footprint_name: "pad".into(),
            position: pos,
            rotation: 0.0,
            front: true,
            pads: vec![Pad {
                number: "1".into(),
                pad_type: PadType::SMD,
                shape: PadShape::Rect {
                    width: 2.0,
                    height: 2.0,
                },
                position: Vec2::new(0.0, 0.0),
                rotation: 0.0,
                drill: None,
                net: Some("2".into()), // same as the zone net (GND)
                layers: vec![PcbLayer::FCu],
            }],
            graphics: vec![],
            model_3d: None,
            properties: Default::default(),
        }
    }

    #[test]
    fn pour_knocks_out_other_net_trace() {
        // test_pcb has an other-net trace (net "1") crossing the GND zone.
        let filled = fill_zones(&test_pcb());
        assert_eq!(filled.len(), 1);
        assert!(
            filled[0].polygons.len() >= 2,
            "other-net trace should carve a void (outer + hole), got {} rings",
            filled[0].polygons.len()
        );
        let area = area_of(&filled[0]);
        assert!(
            area > 0.0 && area < 2000.0,
            "pour area {area} should be below the 2000 mm^2 outline"
        );
    }

    #[test]
    fn thermal_relief_is_between_flood_and_antipad() {
        let mut pcb = test_pcb();
        pcb.traces.clear(); // isolate the same-net pad's effect
        pcb.footprints.push(gnd_pad_at(Vec2::new(25.0, 20.0)));

        let area_for = |style: ThermalReliefStyle| {
            let mut p = pcb.clone();
            p.zones[0].thermal_relief = style;
            area_of(&fill_zones(&p)[0])
        };
        let direct = area_for(ThermalReliefStyle::Direct);
        let relief = area_for(ThermalReliefStyle::Relief);
        let antipad = area_for(ThermalReliefStyle::None);

        // Flood floods fully; relief clears a spoked ring; antipad clears it all.
        assert!(
            direct > relief,
            "flood {direct} should exceed relief {relief}"
        );
        assert!(
            relief > antipad,
            "relief {relief} (spokes keep copper) should exceed antipad {antipad}"
        );
    }

    #[test]
    fn fill_zones_produces_output() {
        let pcb = test_pcb();
        let filled = fill_zones(&pcb);
        assert_eq!(filled.len(), 1);
        assert_eq!(filled[0].net, "2");
        assert_eq!(filled[0].layer, PcbLayer::FCu);
        assert!(!filled[0].polygons.is_empty());
        assert_eq!(filled[0].polygons[0].len(), 4); // zone outline
    }

    #[test]
    fn orphan_island_is_dropped_but_the_plane_survives() {
        // An other-net trace slices the GND pour clean across, leaving two
        // pieces. Only the lower one carries a GND pad; the upper one reaches
        // nothing and must not ship as floating copper.
        let mut pcb = test_pcb();
        pcb.traces[0] = Trace {
            start: Vec2::new(-1.0, 25.0),
            end: Vec2::new(51.0, 25.0),
            width: 0.5,
            layer: PcbLayer::FCu,
            net: "1".to_string(),
            source: None,
        };
        pcb.footprints.push(gnd_pad_at(Vec2::new(25.0, 10.0)));

        let filled = fill_zones(&pcb);
        let area = area_of(&filled[0]);
        // The pour keeps 0.5 mm off the edge. The lower piece is ~49 x 24.05
        // (minus the pad's thermal relief); the orphan upper piece is
        // ~49 x 14.05 and must be gone.
        assert!(
            (1160.0..1180.0).contains(&area),
            "only the pad-bearing piece should remain, got {area} mm^2"
        );

        // With no pad at all, the pour still renders: the largest piece is kept
        // rather than the zone vanishing from the Gerber.
        pcb.footprints.clear();
        let bare = area_of(&fill_zones(&pcb)[0]);
        assert!(
            (1170.0..1185.0).contains(&bare),
            "a zone with no same-net copper keeps its largest piece, got {bare} mm^2"
        );
    }

    #[test]
    fn a_trace_crossing_an_island_anchors_it() {
        // The pour is cut in two and the *upper* piece carries no pad — but a
        // same-net trace crosses it, so it is connected copper, not an orphan.
        let mut pcb = test_pcb();
        pcb.traces[0] = Trace {
            start: Vec2::new(-1.0, 25.0),
            end: Vec2::new(51.0, 25.0),
            width: 0.5,
            layer: PcbLayer::FCu,
            net: "1".to_string(),
            source: None,
        };
        pcb.footprints.push(gnd_pad_at(Vec2::new(25.0, 10.0)));
        // A GND trace across the upper piece, both endpoints inside it.
        pcb.traces.push(Trace {
            start: Vec2::new(5.0, 32.0),
            end: Vec2::new(45.0, 32.0),
            width: 0.5,
            layer: PcbLayer::FCu,
            net: "2".to_string(),
            source: None,
        });
        let area = area_of(&fill_zones(&pcb)[0]);
        assert!(
            area > 1800.0,
            "both pieces are anchored and should survive, got {area} mm^2"
        );
    }

    #[test]
    fn fill_zones_empty_pcb() {
        let mut pcb = test_pcb();
        pcb.zones.clear();
        let filled = fill_zones(&pcb);
        assert!(filled.is_empty());
    }

    #[test]
    fn pad_half_extents_circle() {
        let pad = Pad {
            number: "1".to_string(),
            pad_type: PadType::SMD,
            shape: PadShape::Circle { diameter: 2.0 },
            position: Vec2::new(0.0, 0.0),
            rotation: 0.0,
            drill: None,
            net: None,
            layers: vec![PcbLayer::FCu],
        };
        let (hw, hh) = pad_half_extents(&pad);
        assert!((hw - 1.0).abs() < 1e-10);
        assert!((hh - 1.0).abs() < 1e-10);
    }

    #[test]
    fn pad_half_extents_rect() {
        let pad = Pad {
            number: "1".to_string(),
            pad_type: PadType::SMD,
            shape: PadShape::Rect {
                width: 3.0,
                height: 2.0,
            },
            position: Vec2::new(0.0, 0.0),
            rotation: 0.0,
            drill: None,
            net: None,
            layers: vec![PcbLayer::FCu],
        };
        let (hw, hh) = pad_half_extents(&pad);
        assert!((hw - 1.5).abs() < 1e-10);
        assert!((hh - 1.0).abs() < 1e-10);
    }
}
