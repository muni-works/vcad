//! Cut-outs in any panel: round holes, and closed outlines that shape an edge
//! or open a window.
//!
//! A cut is given in its panel's own flat coordinates (mm). On the base flange
//! those are the coordinates its outline was drawn in. On a flange X runs along
//! the bend, from the start of the edge it was folded off, and Y away from the
//! bend, starting where the bend ends. The cut goes square through the sheet.
//!
//! A cut may take away anything of its panel except the edge at a bend.

use crate::model::{Panel, PanelId, SheetMetalModel};
use crate::poly2d::{self, signed_area_f, Poly};
use std::f64::consts::TAU;
use vcad_kernel_math::Point2;

/// How far a drawn arc may lie off its true shape once it is cut into straight
/// pieces (mm).
pub const ARC_TOL_MM: f64 = 0.005;

/// A hole with at least this many corners on one circle is a round hole.
const ROUND_CORNERS: usize = 24;

/// How far those corners may lie off the circle (mm).
const ROUND_TOL_MM: f64 = 0.005;

/// Two points nearer than this are the same one (mm).
const SAME_MM: f64 = 1e-3;

/// One piece of a cut's outline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CutSegment {
    /// A straight line.
    Line {
        /// Where it starts.
        start: Point2,
        /// Where it ends.
        end: Point2,
    },
    /// A circular arc.
    Arc {
        /// Where it starts.
        start: Point2,
        /// Where it ends.
        end: Point2,
        /// The circle's centre.
        center: Point2,
        /// Counter-clockwise from start to end.
        ccw: bool,
    },
}

/// What to cut out of a panel.
#[derive(Debug, Clone, PartialEq)]
pub enum CutShape {
    /// A round hole.
    Circle {
        /// Its centre.
        center: Point2,
        /// Its radius (mm).
        radius: f64,
    },
    /// A closed outline, piece by piece, in either direction.
    Outline(Vec<CutSegment>),
}

/// Why a cut was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum CutError {
    /// There is no such panel.
    UnknownPanel(PanelId),
    /// The shape itself is wrong; says how.
    BadShape(String),
    /// The cut lies beside the panel or in a hole it already has.
    Outside {
        /// The panel meant.
        panel: PanelId,
        /// The panel's box: smallest and largest corner.
        bbox: ((f64, f64), (f64, f64)),
    },
    /// The cut touches the edge at a bend.
    ReachesBend {
        /// The panel cut.
        panel: PanelId,
        /// The bend it reaches.
        bend: usize,
    },
    /// The panel would fall apart, or nothing would be left of it.
    Pieces {
        /// The panel cut.
        panel: PanelId,
        /// How many pieces are left.
        count: usize,
    },
}

impl std::fmt::Display for CutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPanel(p) => write!(f, "there is no panel {p}"),
            Self::BadShape(why) => f.write_str(why),
            Self::Outside {
                panel,
                bbox: (lo, hi),
            } => write!(
                f,
                "the cut takes nothing out of panel {panel}, which lies between ({:.2}, {:.2}) and \
                 ({:.2}, {:.2}) in its own coordinates (on a flange, X along the bend and Y away \
                 from it)",
                lo.0, lo.1, hi.0, hi.1
            ),
            Self::ReachesBend { panel, bend } => write!(
                f,
                "the cut in panel {panel} reaches into bend {bend}: keep it clear of the bend. \
                 For a narrower fold, shape the outline of the base"
            ),
            Self::Pieces { panel, count: 0 } => {
                write!(f, "the cut leaves nothing of panel {panel}")
            }
            Self::Pieces { panel, count } => {
                write!(f, "the cut divides panel {panel} into {count} pieces")
            }
        }
    }
}

impl std::error::Error for CutError {}

/// Corners of an arc of `sweep` radians, without its last point.
fn arc_points(center: Point2, radius: f64, from: f64, sweep: f64) -> Vec<Point2> {
    let step = 2.0 * (1.0 - (ARC_TOL_MM / radius).min(1.0)).acos();
    // Never coarser than a circle of 64 corners.
    let n = (sweep.abs() / step.min(TAU / 64.0)).ceil().max(1.0);
    (0..n as usize)
        .map(|i| {
            let a = from + sweep * i as f64 / n;
            Point2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect()
}

/// The shape as a closed ring of corners, counter-clockwise.
fn ring_of(shape: &CutShape) -> Result<Vec<Point2>, CutError> {
    let bad = |why: String| Err(CutError::BadShape(why));
    let segments = match shape {
        CutShape::Circle { center, radius } => {
            if !(center.x.is_finite() && center.y.is_finite() && radius.is_finite()) {
                return bad("the hole's numbers are not finite".into());
            }
            if *radius < SAME_MM {
                return bad(format!("the hole's radius {radius} must be above zero"));
            }
            return Ok(arc_points(*center, *radius, 0.0, TAU));
        }
        CutShape::Outline(segments) => segments,
    };
    let mut ring = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        let ends = |s: &CutSegment| match *s {
            CutSegment::Line { start, end } | CutSegment::Arc { start, end, .. } => (start, end),
        };
        let (start, end) = ends(segment);
        let next = ends(&segments[(i + 1) % segments.len()]).0;
        // Also false for a number that is not one.
        let joined = (next - end).norm() <= SAME_MM;
        if !joined {
            return bad(format!(
                "the cut's outline is not closed: piece {i} ends at ({}, {}) and the next one \
                 starts at ({}, {})",
                end.x, end.y, next.x, next.y
            ));
        }
        match *segment {
            CutSegment::Line { .. } => ring.push(start),
            CutSegment::Arc { center, ccw, .. } => {
                let (a, b) = (start - center, end - center);
                let radius = a.norm();
                let fits = radius >= SAME_MM && (radius - b.norm()).abs() <= 0.01;
                if !fits {
                    return bad(format!(
                        "piece {i} of the cut's outline is no arc: its ends are {radius:.3} and \
                         {:.3} mm from its centre",
                        b.norm()
                    ));
                }
                let from = a.y.atan2(a.x);
                let turn = (b.y.atan2(b.x) - from).rem_euclid(TAU);
                // Back at its start: a full circle.
                let turn = if (end - start).norm() <= SAME_MM {
                    if ccw {
                        TAU
                    } else {
                        0.0
                    }
                } else {
                    turn
                };
                let sweep = if ccw { turn } else { turn - TAU };
                ring.extend(arc_points(center, radius, from, sweep));
            }
        }
    }
    ring.dedup_by(|a, b| (*a - *b).norm() <= SAME_MM);
    while ring.len() > 1 && (ring[0] - ring[ring.len() - 1]).norm() <= SAME_MM {
        ring.pop();
    }
    if ring.len() < 3 || signed_area_f(&ring).abs() < SAME_MM {
        return bad("the cut's outline encloses nothing".into());
    }
    let n = ring.len();
    for i in 0..n {
        for j in i + 2..n {
            if (j + 1) % n != i && crosses(ring[i], ring[i + 1], ring[j], ring[(j + 1) % n]) {
                return bad(format!(
                    "the cut's outline crosses itself near ({:.2}, {:.2})",
                    ring[j].x, ring[j].y
                ));
            }
        }
    }
    if signed_area_f(&ring) < 0.0 {
        ring.reverse();
    }
    Ok(ring)
}

fn side(a: Point2, b: Point2, p: Point2) -> f64 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

fn crosses(a: Point2, b: Point2, c: Point2, d: Point2) -> bool {
    side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
}

fn distance_to_segment(p: Point2, a: Point2, b: Point2) -> f64 {
    let d = b - a;
    let t = ((p - a).dot(d) / d.dot(d)).clamp(0.0, 1.0);
    (p - (a + d * t)).norm()
}

/// Whether the ring touches or crosses the segment, or encloses it. Meeting
/// one of its ends from outside does not count: that is a relief notch.
fn meets(ring: &[Point2], a: Point2, b: Point2) -> bool {
    let d = b - a;
    let inset = d * (2.0 * SAME_MM / d.norm()).min(0.4);
    let (a, b) = (a + inset, b - inset);
    let inside = poly2d::contains_point(&Poly::new(ring.to_vec()), a);
    inside
        || (0..ring.len()).any(|i| {
            let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
            crosses(p, q, a, b)
                || distance_to_segment(p, a, b) <= SAME_MM
                || distance_to_segment(a, p, q) <= SAME_MM
                || distance_to_segment(b, p, q) <= SAME_MM
        })
}

/// The bends at a panel, with the edge each one takes in the panel's own
/// coordinates.
fn bend_edges(model: &SheetMetalModel, panel: PanelId) -> Vec<(usize, Point2, Point2)> {
    let frame = &model.panels[panel].frame_bent;
    let local = |p: vcad_kernel_math::Point3| {
        let d = p - frame.origin;
        Point2::new(d.dot(frame.x_dir), d.dot(frame.y_dir))
    };
    model
        .bends
        .iter()
        .enumerate()
        .filter_map(|(i, bend)| {
            let (a, b) = bend.edge_parent;
            if bend.parent == panel {
                return Some((i, a, b));
            }
            // Both panels lie at the hinge until the bend is given its radius.
            let parent = &model.panels[bend.parent].frame_bent;
            (bend.child == panel).then(|| (i, local(parent.to_world(a)), local(parent.to_world(b))))
        })
        .collect()
}

/// Cut `shape` out of `panel`.
pub fn cut_panel(
    model: &mut SheetMetalModel,
    panel: PanelId,
    shape: &CutShape,
) -> Result<(), CutError> {
    if panel >= model.panels.len() {
        return Err(CutError::UnknownPanel(panel));
    }
    let ring = ring_of(shape)?;
    if let Some((bend, ..)) = bend_edges(model, panel)
        .into_iter()
        .find(|&(_, a, b)| meets(&ring, a, b))
    {
        return Err(CutError::ReachesBend { panel, bend });
    }

    let Panel {
        outline,
        holes,
        outline_cut,
        ..
    } = &mut model.panels[panel];
    let clear = |other: &[Point2]| {
        let shape = Poly::new(ring.clone());
        (0..other.len()).all(|i| {
            let (a, b) = (other[i], other[(i + 1) % other.len()]);
            !poly2d::contains_point(&shape, a) && !touches(&ring, a, b)
        })
    };
    // The 2D cut rounds to its grid, so it gets only the holes it is to change.
    let (mut apart, met): (Vec<_>, Vec<_>) = holes.iter().cloned().partition(|h| clear(h));
    let whole_sheet = Poly {
        outer: outline.clone(),
        holes: apart.clone(),
    };
    // Well inside the sheet it is just one more hole.
    if met.is_empty() && clear(outline) && poly2d::contains_point(&whole_sheet, ring[0]) {
        holes.push(ring.into_iter().rev().collect());
        return Ok(());
    }
    let sheet = Poly {
        outer: outline.clone(),
        holes: met,
    };
    let bbox = sheet.bbox();
    if apart
        .iter()
        .any(|h| poly2d::contains_point(&Poly::new(h.clone()), ring[0]))
    {
        return Err(CutError::Outside { panel, bbox });
    }
    let before = sheet.area();
    let mut left = poly2d::difference(&[sheet], &[Poly::new(ring)]);
    if left.len() != 1 {
        return Err(CutError::Pieces {
            panel,
            count: left.len(),
        });
    }
    let left = left.remove(0);
    // Less than the grid of the 2D cut can tell apart.
    if before - left.area() < SAME_MM {
        return Err(CutError::Outside { panel, bbox });
    }
    let whole = |a: &[Point2], b: &[Point2]| {
        (signed_area_f(a).abs() - signed_area_f(b).abs()).abs() < SAME_MM
    };
    if !whole(outline, &left.outer) {
        *outline_cut = true;
        *outline = left.outer;
    }
    apart.extend(left.holes);
    *holes = apart;
    Ok(())
}

fn touches(ring: &[Point2], a: Point2, b: Point2) -> bool {
    (0..ring.len()).any(|i| {
        let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
        crosses(p, q, a, b)
            || distance_to_segment(p, a, b) <= SAME_MM
            || distance_to_segment(a, p, q) <= SAME_MM
    })
}

/// Centre and radius if the ring is a round hole: at least 24 corners, all on
/// one circle and spread around it.
pub fn round_hole(ring: &[Point2]) -> Option<(Point2, f64)> {
    let n = ring.len();
    if n < ROUND_CORNERS {
        return None;
    }
    // Least-squares circle x² + y² = 2ux + 2vy + w, about the mean corner.
    let mean = ring.iter().fold(Point2::new(0.0, 0.0), |m, p| {
        Point2::new(m.x + p.x / n as f64, m.y + p.y / n as f64)
    });
    let [mut xx, mut xy, mut yy, mut xr, mut yr, mut rr] = [0.0; 6];
    for p in ring {
        let (x, y) = (p.x - mean.x, p.y - mean.y);
        let r = x * x + y * y;
        xx += x * x;
        xy += x * y;
        yy += y * y;
        xr += x * r;
        yr += y * r;
        rr += r;
    }
    let det = xx * yy - xy * xy;
    if det <= 1e-9 * xx * yy {
        return None;
    }
    let u = 0.5 * (xr * yy - yr * xy) / det;
    let v = 0.5 * (yr * xx - xr * xy) / det;
    let center = Point2::new(mean.x + u, mean.y + v);
    let radius = (rr / n as f64 + u * u + v * v).sqrt();
    let widest = TAU / ROUND_CORNERS as f64 * 1.5;
    let round = (0..n).all(|i| {
        let (a, b) = (ring[i] - center, ring[(i + 1) % n] - center);
        let turn = (a.x * b.y - a.y * b.x).atan2(a.dot(b)).abs();
        (a.norm() - radius).abs() <= ROUND_TOL_MM && turn <= widest
    });
    round.then_some((center, radius))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base_flange::base_flange_rect;
    use crate::bend_table::BendTable;
    use crate::edge_flange::{add_edge_flange, EdgeFlangeError, EdgeFlangeParams, FlangePosition};
    use crate::model::BendDirection;
    use std::f64::consts::{FRAC_PI_2, PI};

    fn flange(panel: usize, edge_index: usize) -> EdgeFlangeParams {
        EdgeFlangeParams {
            panel,
            edge_index,
            length: 30.0,
            angle: FRAC_PI_2,
            radius: 2.0,
            direction: BendDirection::Down,
            position: FlangePosition::MaterialInside,
            material: "steel".into(),
            manual_k: Some(0.44),
        }
    }

    /// 80 × 50 with a flange of 30 on the edge at y = 50.
    fn bracket() -> SheetMetalModel {
        let mut m = base_flange_rect(80.0, 50.0, 2.0).unwrap();
        add_edge_flange(&mut m, &BendTable::builtin(), flange(0, 2)).unwrap();
        m
    }

    fn circle(x: f64, y: f64, radius: f64) -> CutShape {
        CutShape::Circle {
            center: Point2::new(x, y),
            radius,
        }
    }

    fn outline(points: &[(f64, f64)]) -> CutShape {
        let p = |i: usize| {
            let (x, y) = points[i % points.len()];
            Point2::new(x, y)
        };
        CutShape::Outline(
            (0..points.len())
                .map(|i| CutSegment::Line {
                    start: p(i),
                    end: p(i + 1),
                })
                .collect(),
        )
    }

    fn area(m: &SheetMetalModel, panel: usize) -> f64 {
        Poly {
            outer: m.panels[panel].outline.clone(),
            holes: m.panels[panel].holes.clone(),
        }
        .area()
    }

    #[test]
    fn a_round_hole_stays_round() {
        for r in [0.6, 2.15, 21.0] {
            let mut m = base_flange_rect(80.0, 50.0, 2.0).unwrap();
            cut_panel(&mut m, 0, &circle(40.1234567, 25.0, r)).unwrap();
            assert_eq!(m.panels[0].outline.len(), 4);
            let (c, is) = round_hole(&m.panels[0].holes[0]).unwrap();
            assert!((c - Point2::new(40.1234567, 25.0)).norm() < 1e-9 && (is - r).abs() < 1e-9);
        }
    }

    #[test]
    fn a_polygon_is_not_a_round_hole() {
        let ring = |n: usize, from: f64, to: f64| -> Vec<Point2> {
            (0..n)
                .map(|i| from + (to - from) * i as f64 / n as f64)
                .map(|a| Point2::new(10.0 * a.cos(), 10.0 * a.sin()))
                .collect()
        };
        assert!(round_hole(&ring(24, 0.0, TAU)).is_some());
        assert!(round_hole(&ring(12, 0.0, TAU)).is_none());
        // A D-shaped hole: all its corners are on the circle.
        assert!(round_hole(&ring(48, 0.0, 1.5 * PI)).is_none());
        // A slot.
        let slot = ring(48, 0.0, TAU)
            .into_iter()
            .map(|p| Point2::new(p.x + if p.x > 0.0 { 0.1 } else { 0.0 }, p.y))
            .collect::<Vec<_>>();
        assert!(round_hole(&slot).is_none());
    }

    #[test]
    fn an_outline_shapes_a_flange() {
        // A 10 mm corner off, and a half round of r 6 out of the free edge.
        let mut m = bracket();
        let whole = area(&m, 1);
        cut_panel(
            &mut m,
            1,
            &outline(&[(-1.0, 31.0), (-1.0, 19.0), (11.0, 31.0)]),
        )
        .unwrap();
        cut_panel(&mut m, 1, &circle(50.0, 30.0, 6.0)).unwrap();
        let gone = 50.0 + 0.5 * PI * 36.0;
        assert!((whole - area(&m, 1) - gone).abs() < 0.2, "{}", area(&m, 1));
        assert!(m.panels[1].holes.is_empty());
    }

    #[test]
    fn a_full_circle_of_arcs_is_a_round_hole_in_either_direction() {
        for ccw in [true, false] {
            let mut m = bracket();
            let (a, b) = (Point2::new(16.0, 15.0), Point2::new(24.0, 15.0));
            let arc = |start, end| CutSegment::Arc {
                start,
                end,
                center: Point2::new(20.0, 15.0),
                ccw,
            };
            for shape in [vec![arc(a, b), arc(b, a)], vec![arc(a, a)]] {
                let mut m = m.clone();
                cut_panel(&mut m, 1, &CutShape::Outline(shape)).unwrap();
                let (_, r) = round_hole(&m.panels[1].holes[0]).unwrap();
                assert!((r - 4.0).abs() < 1e-9);
            }
            cut_panel(&mut m, 1, &circle(20.0, 15.0, 4.0)).unwrap();
        }
    }

    #[test]
    fn a_cut_into_a_bend_is_refused() {
        let reaches = |m: &SheetMetalModel, panel, shape: CutShape| {
            matches!(
                cut_panel(&mut m.clone(), panel, &shape),
                Err(CutError::ReachesBend { bend: 0, .. })
            )
        };
        let m = bracket();
        // From either side of the bend, touching it, and across all of it.
        assert!(reaches(&m, 0, circle(40.0, 48.0, 3.0)));
        assert!(reaches(&m, 1, circle(40.0, 2.0, 3.0)));
        assert!(reaches(&m, 1, circle(40.0, 3.0, 3.0)));
        assert!(reaches(
            &m,
            1,
            outline(&[(-5.0, -5.0), (85.0, -5.0), (85.0, 9.0), (-5.0, 9.0)])
        ));
        // Just clear of it.
        assert!(!reaches(&m, 1, circle(40.0, 3.1, 3.0)));
    }

    #[test]
    fn a_relief_notch_beside_a_bend_is_no_cut_into_it() {
        // The flange takes the middle 40 mm of the edge.
        let p = |x: f64, y: f64| Point2::new(x, y);
        let mut m = crate::base_flange::base_flange_polygon(
            vec![
                p(0.0, 0.0),
                p(20.0, 0.0),
                p(60.0, 0.0),
                p(80.0, 0.0),
                p(80.0, 50.0),
                p(0.0, 50.0),
            ],
            2.0,
        )
        .unwrap();
        add_edge_flange(&mut m, &BendTable::builtin(), flange(0, 1)).unwrap();
        cut_panel(
            &mut m,
            0,
            &outline(&[(17.0, -1.0), (20.0, -1.0), (20.0, 4.0), (17.0, 4.0)]),
        )
        .unwrap();
        assert!((area(&m, 0) - (4000.0 - 12.0)).abs() < 0.01);
    }

    #[test]
    fn a_cut_that_can_not_be_meant_is_refused() {
        let cut = |shape| cut_panel(&mut bracket(), 1, &shape);
        assert!(matches!(
            cut(circle(40.0, 60.0, 3.0)),
            Err(CutError::Outside { .. })
        ));
        assert!(matches!(
            cut(outline(&[
                (30.0, 5.0),
                (40.0, 5.0),
                (40.0, 40.0),
                (30.0, 40.0)
            ])),
            Ok(())
        ));
        // In a hole that is already there.
        let mut m = bracket();
        cut_panel(&mut m, 1, &circle(40.0, 15.0, 8.0)).unwrap();
        assert!(matches!(
            cut_panel(&mut m, 1, &circle(41.0, 15.0, 3.0)),
            Err(CutError::Outside { .. })
        ));
        assert_eq!(m.panels[1].holes.len(), 1);
        // Over its rim is fine, and all around it too.
        cut_panel(&mut m, 1, &circle(48.0, 15.0, 3.0)).unwrap();
        assert!(round_hole(&m.panels[1].holes[0]).is_none());
        cut_panel(&mut m, 1, &circle(42.0, 15.0, 12.0)).unwrap();
        assert!(round_hole(&m.panels[1].holes[0]).is_some() && m.panels[1].holes.len() == 1);
        // The strip from side to side leaves the free edge hanging on nothing.
        assert!(matches!(
            cut(outline(&[
                (-1.0, 5.0),
                (81.0, 5.0),
                (81.0, 10.0),
                (-1.0, 10.0)
            ])),
            Err(CutError::Pieces { count: 2, .. })
        ));
        for bad in [
            circle(40.0, 15.0, 0.0),
            circle(40.0, f64::NAN, 3.0),
            outline(&[(10.0, 5.0), (20.0, 15.0), (20.0, 5.0), (10.0, 15.0)]),
            outline(&[(10.0, 5.0), (20.0, 5.0)]),
            CutShape::Outline(vec![]),
            CutShape::Outline(vec![
                CutSegment::Line {
                    start: Point2::new(10.0, 5.0),
                    end: Point2::new(20.0, 5.0),
                },
                CutSegment::Line {
                    start: Point2::new(20.0, 6.0),
                    end: Point2::new(10.0, 5.0),
                },
            ]),
            CutShape::Outline(vec![
                CutSegment::Arc {
                    start: Point2::new(10.0, 5.0),
                    end: Point2::new(20.0, 5.0),
                    center: Point2::new(14.0, 5.0),
                    ccw: true,
                },
                CutSegment::Line {
                    start: Point2::new(20.0, 5.0),
                    end: Point2::new(10.0, 5.0),
                },
            ]),
        ] {
            assert!(matches!(cut(bad), Err(CutError::BadShape(_))));
        }
        assert!(matches!(
            cut_panel(&mut bracket(), 2, &circle(1.0, 1.0, 1.0)),
            Err(CutError::UnknownPanel(2))
        ));
    }

    /// Cutting the outline renumbers its edges, so a flange asked for after it
    /// could land on another edge than the one meant.
    #[test]
    fn a_flange_after_a_cut_outline_is_refused() {
        let mut m = base_flange_rect(80.0, 50.0, 2.0).unwrap();
        cut_panel(&mut m, 0, &circle(40.0, 25.0, 5.0)).unwrap();
        add_edge_flange(&mut m, &BendTable::builtin(), flange(0, 2)).unwrap();
        cut_panel(&mut m, 0, &circle(0.0, 0.0, 5.0)).unwrap();
        let again = add_edge_flange(&mut m, &BendTable::builtin(), flange(0, 0));
        assert!(matches!(again, Err(EdgeFlangeError::OutlineCut(0))));
    }
}
