//! B-rep boolean pipeline - face splitting, classification, and sewing.

use vcad_kernel_math::hash::HashMap;

use rayon::prelude::*;
use vcad_kernel_math::Point3;
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_tessellate::tessellate_brep;
use vcad_kernel_topo::FaceId;

use crate::api::{BooleanError, BooleanOp, BooleanResult};
use crate::classify::FaceClassification;
use crate::flush::Flats;
use crate::mesh::empty_brep;
use crate::{bbox, classify, sew, split, ssi, trim};

/// Per-face split data: intersection curve with entry/exit points.
type FaceSplits = Vec<(ssi::IntersectionCurve, Point3, Point3)>;

/// Result of computing SSI for one face pair: splits for face A and face B,
/// plus whether the pair *really* crosses — i.e. the trimmed curve intervals
/// of both faces overlap on the same intersection curve. Splits are also
/// recorded when the carrier curve crosses only one face of the pair
/// (phantom splits from nearby-but-disjoint faces); those must not block
/// the no-crossing fast path.
type SsiPairResult = (FaceId, FaceSplits, FaceId, FaceSplits, bool);

/// Debug logging macro - only prints when debug-boolean feature is enabled
#[allow(unused_macros)]
#[cfg(feature = "debug-boolean")]
macro_rules! debug_bool {
    ($($arg:tt)*) => {
        eprintln!($($arg)*)
    };
}

/// No-op version when debug-boolean feature is disabled
#[allow(unused_macros)]
#[cfg(not(feature = "debug-boolean"))]
macro_rules! debug_bool {
    ($($arg:tt)*) => {};
}

/// Shortest interior arc (mm) that counts as a circle genuinely CROSSING a
/// planar face rather than grazing it.
///
/// Sits three orders of magnitude above the sewing merge tolerance (1e-6),
/// so an accepted crossing can never collapse to a degenerate face, and
/// well below the smallest real crossing measured in the corpus (a 0.5mm
/// arc where a torr blade crosses the r30 trim circle; the tangency graze
/// it has to reject is 4e-7mm).
const MIN_CROSSING_ARC: f64 = 1e-3;

/// Handle boolean operations on non-overlapping solids.
pub(crate) fn non_overlapping_boolean(
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    _segments: u32,
) -> BooleanResult {
    match op {
        BooleanOp::Union => {
            // Union of non-overlapping = both solids combined
            let faces_a: Vec<_> = solid_a.topology.faces.keys().collect();
            let faces_b: Vec<_> = solid_b.topology.faces.keys().collect();
            let result = sew::sew_faces(solid_a, &faces_a, solid_b, &faces_b, false, 1e-6);
            BooleanResult::BRep(Box::new(result))
        }
        BooleanOp::Difference => {
            // Difference with non-overlapping = just A (nothing to subtract)
            let faces_a: Vec<_> = solid_a.topology.faces.keys().collect();
            let result = sew::sew_faces(solid_a, &faces_a, solid_b, &[], false, 1e-6);
            BooleanResult::BRep(Box::new(result))
        }
        BooleanOp::Intersection => {
            // Intersection of non-overlapping = empty B-rep.
            BooleanResult::BRep(Box::new(empty_brep()))
        }
    }
}

/// Snap a value to 0 if it's within epsilon of 0.
/// This prevents floating point errors like -0.0000001 from affecting classification.
fn snap_to_zero(v: f64, eps: f64) -> f64 {
    if v.abs() < eps {
        0.0
    } else {
        v
    }
}

/// Snap a point's coordinates to 0 if they're very close to 0.
fn snap_point(p: Point3) -> Point3 {
    const EPS: f64 = 1e-9;
    Point3::new(
        snap_to_zero(p.x, EPS),
        snap_to_zero(p.y, EPS),
        snap_to_zero(p.z, EPS),
    )
}

/// Evaluate a point on an intersection curve at parameter t.
fn evaluate_curve(curve: &ssi::IntersectionCurve, t: f64) -> Point3 {
    let p = match curve {
        ssi::IntersectionCurve::Line(line) => line.origin + t * line.direction,
        ssi::IntersectionCurve::TwoLines(line1, _line2) => {
            // For TwoLines, evaluate on the first line by default
            // Caller should expand TwoLines before calling this
            line1.origin + t * line1.direction
        }
        // TwoCircles is expanded before evaluation; first circle by default.
        ssi::IntersectionCurve::Circle(c)
        | ssi::IntersectionCurve::Ring(c, _)
        | ssi::IntersectionCurve::TwoCircles(c, _) => {
            let (sin_t, cos_t) = t.sin_cos();
            c.center + c.radius * (cos_t * c.x_dir.into_inner() + sin_t * c.y_dir.into_inner())
        }
        ssi::IntersectionCurve::Point(p) => *p,
        ssi::IntersectionCurve::Sampled(points) => {
            if points.is_empty() {
                return Point3::origin();
            }
            // A degenerate one-sample curve has no segment to interpolate;
            // `len - 2` below would underflow.
            if points.len() == 1 {
                return snap_point(points[0]);
            }
            // Linear interpolation along sampled curve
            let idx = ((t * (points.len() - 1) as f64).floor() as usize).min(points.len() - 2);
            let frac = t * (points.len() - 1) as f64 - idx as f64;
            let p0 = points[idx];
            let p1 = points[idx + 1];
            Point3::new(
                p0.x + frac * (p1.x - p0.x),
                p0.y + frac * (p1.y - p0.y),
                p0.z + frac * (p1.z - p0.z),
            )
        }
        ssi::IntersectionCurve::TwoSampled(points, _) => {
            // TwoSampled should be expanded before calling this function;
            // evaluate on the first curve as a defensive fallback.
            if points.is_empty() {
                return Point3::origin();
            }
            if points.len() == 1 {
                return snap_point(points[0]);
            }
            let idx = ((t * (points.len() - 1) as f64).floor() as usize).min(points.len() - 2);
            let frac = t * (points.len() - 1) as f64 - idx as f64;
            let p0 = points[idx];
            let p1 = points[idx + 1];
            Point3::new(
                p0.x + frac * (p1.x - p0.x),
                p0.y + frac * (p1.y - p0.y),
                p0.z + frac * (p1.z - p0.z),
            )
        }
        ssi::IntersectionCurve::Empty => Point3::origin(),
    };
    // Snap small values to exactly 0 to avoid floating point classification issues
    snap_point(p)
}

/// The outline (unique samples, closing duplicate dropped) of a closed
/// sampled `curve` that lies wholly inside planar face `face_id`, or `None`.
///
/// "Wholly inside" means every sample is in the face AND no sample comes
/// within `TOUCH` of the face's boundary: a loop that touches an edge is a
/// crossing the entry/exit splitter handles (or a graze it rightly
/// ignores), not an island.
///
/// The loop is the section of the partner's infinite carrier surface, so
/// part of it may run past the partner FACE (a tilted plane through a
/// cylinder's wall that also clips a cap). Cutting the whole loop out is
/// still right: the partner's other faces cut this face too (the cap plane
/// contributes its chord), and those later splits separate the overhang,
/// which classification then discards. Without the outline the face kept
/// no cut at all — every cap-clipping tilted plane came back with ~170
/// open edges and the wrong volume. (A clip of a micron or less is the
/// exception: its chord is too short to split cleanly — see
/// `near_cap_planes` in `tests/closed_section_loop.rs`.)
fn closed_loop_inside_planar_face(
    solid: &BRepSolid,
    face_id: FaceId,
    curve: &ssi::IntersectionCurve,
) -> Option<Vec<Point3>> {
    const TOUCH: f64 = 1e-6;
    let ssi::IntersectionCurve::Sampled(pts) = curve else {
        return None;
    };
    if pts.len() < 4 || (pts[0] - pts[pts.len() - 1]).norm() > 1e-9 {
        return None;
    }
    if !split::is_planar_face(solid, face_id) {
        return None;
    }
    let outline = &pts[..pts.len() - 1];
    let edges = |lp| loop_edges_of(solid, lp);
    let touches = |rim: &[(Point3, Point3)], p: &Point3| {
        rim.iter().any(|(r, s)| point_to_segment(p, r, s) < TOUCH)
    };
    let face = &solid.topology.faces[face_id];
    let holes: Segments = face.inner_loops.iter().copied().flat_map(edges).collect();
    let rim = edges(face.outer_loop);
    // It may touch the outer boundary from inside in a single point.
    let mut touching = outline.iter().filter(|p| touches(&rim, p));
    let at_rim = touching.next();
    let probe = trim::FaceProbe::new(solid, face_id);
    let inside = touching.next().is_none()
        && outline
            .iter()
            .all(|p| at_rim.is_some_and(|q| p == q) || probe.contains(p) && !touches(&holes, p));
    inside.then(|| outline.to_vec())
}

/// Length of the stretch of `curve` between parameters `lo` and `hi`.
///
/// For a sampled polyline this is the ARC length, not the chord between the
/// two ends. The two differ exactly when it matters: plane × cylinder SSI
/// returns its ellipse as an explicitly closed polyline (last sample ==
/// first), so a section lying wholly inside one side wall trims to
/// `[0, 1]` on both faces with coincident ends. Measured by its chord, the
/// whole ellipse had length zero, every face pair read as "no real
/// crossing", and the boolean took the no-crossing fast path — a tilted
/// plane through a cylinder's wall returned an empty solid.
fn span_length(curve: &ssi::IntersectionCurve, lo: f64, hi: f64) -> f64 {
    let chord = (evaluate_curve(curve, hi) - evaluate_curve(curve, lo)).norm();
    let ssi::IntersectionCurve::Sampled(points) = curve else {
        return chord;
    };
    if points.len() < 2 || hi <= lo {
        return chord;
    }
    let last = (points.len() - 1) as f64;
    // Interior samples strictly inside (lo, hi), bracketed by the two ends.
    let first_i = (lo * last).floor() as usize + 1;
    let last_i = ((hi * last).ceil() as usize).min(points.len() - 1);
    let mut prev = evaluate_curve(curve, lo);
    let mut len = 0.0;
    for p in points.iter().take(last_i).skip(first_i) {
        len += (*p - prev).norm();
        prev = *p;
    }
    len + (evaluate_curve(curve, hi) - prev).norm()
}

/// Would splitting planar `face` along its intersection with planar
/// `cutter` accomplish nothing but fragmentation? Only meaningful for a
/// UNION — see the call site.
///
/// True when two conditions hold together:
///
/// 1. `cutter` does not CROSS `face`'s plane — it ends on it, flush. A wall
///    that stops at the plane removes nothing from the face below it; a wall
///    that passes through does, and that cut is real.
/// 2. The cutter's solid presents a face coplanar with `face`, overlapping
///    it, facing the SAME way, and SMALLER than it. That pair is already
///    resolved by the coplanar tie-break in `classify` — `OnSameInner` drops
///    the smaller and keeps the larger whole — so cutting the larger one
///    only breaks it into pieces the tie-break can no longer recognise as
///    one region. The same-direction test is what keeps this off an ordinary
///    stack (a boss sitting ON a plate): there the two coplanar faces OPPOSE,
///    both are dropped, and the chords are what carve the boss's footprint
///    out of the plate's top face. Suppressing them there leaves the boss's
///    walls landing mid-face — 313 T-junctions on `bore_breaking_out_through
///    _faces`.
///
/// Measured on the rana-60 stator: the ring's r 24..28.75 cap took a
/// full-width chord from every side and end plane of every post (four each,
/// 48 in all) even though a post reaches only 0.5 mm into the wall. Two
/// posts 30° apart are enough — their end planes cross at r 25.36, inside
/// the cap — to turn `ring ∪ posts` into a 7556 mm³ answer to a 5170 mm³
/// question with 647 unpaired edges, and twelve posts lose 9.3% of the
/// solid. With the chords suppressed the same union is exact to 0.001% and
/// closed.
fn flush_wall_phantom_cut(
    solid: &BRepSolid,
    face: FaceId,
    other: &BRepSolid,
    cutter: FaceId,
) -> bool {
    use vcad_kernel_geom::{Plane, SurfaceKind};
    const TOL: f64 = 1e-6;

    let plane_of = |s: &BRepSolid, f: FaceId| -> Option<Plane> {
        let surf = &s.geometry.surfaces[s.topology.faces[f].surface_index];
        (surf.surface_type() == SurfaceKind::Plane)
            .then(|| surf.as_any().downcast_ref::<Plane>().cloned())
            .flatten()
    };
    let (Some(face_plane), Some(_)) = (plane_of(solid, face), plane_of(other, cutter)) else {
        return false;
    };
    let normal = *face_plane.normal_dir.as_ref();
    let dist = |p: &Point3| (*p - face_plane.origin).dot(normal);

    // 1. Does the cutter straddle the plane?
    let cutter_verts: Vec<Point3> = other
        .topology
        .loop_half_edges(other.topology.faces[cutter].outer_loop)
        .map(|he| other.topology.vertices[other.topology.half_edges[he].origin].point)
        .collect();
    if cutter_verts.len() < 3 {
        return false;
    }
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for v in &cutter_verts {
        let d = dist(v);
        lo = lo.min(d);
        hi = hi.max(d);
    }
    if lo < -TOL && hi > TOL {
        return false; // a real crossing
    }

    // 2. Is there a smaller, same-facing coplanar partner over this face?
    let oriented = |s: &BRepSolid, f: FaceId, n: vcad_kernel_math::Vec3| match s.topology.faces[f]
        .orientation
    {
        vcad_kernel_topo::Orientation::Forward => n,
        vcad_kernel_topo::Orientation::Reversed => -n,
    };
    let face_normal = oriented(solid, face, normal);
    let face_area = planar_loop_area(solid, solid.topology.faces[face].outer_loop)
        - solid.topology.faces[face]
            .inner_loops
            .iter()
            .map(|&lp| planar_loop_area(solid, lp))
            .sum::<f64>();
    if face_area <= 0.0 {
        return false;
    }
    let face_box = bbox::face_aabb(solid, face);
    other.topology.faces.iter().any(|(fid, f)| {
        let Some(p) = plane_of(other, fid) else {
            return false;
        };
        if (*p.normal_dir.as_ref()).cross(normal).norm() > TOL
            || (p.origin - face_plane.origin).dot(normal).abs() > TOL
        {
            return false;
        }
        if oriented(other, fid, *p.normal_dir.as_ref()).dot(face_normal) <= 0.0 {
            return false;
        }
        if !bbox::face_aabb(other, fid).overlaps(&face_box) {
            return false;
        }
        let area = planar_loop_area(other, f.outer_loop)
            - f.inner_loops
                .iter()
                .map(|&lp| planar_loop_area(other, lp))
                .sum::<f64>();
        if area <= 0.0 || area >= face_area * (1.0 - 1e-3) {
            return false;
        }
        // Smaller is not enough — it must be CONTAINED, which is the exact
        // precondition `OnSameInner` needs to drop it. A partially
        // overlapping coplanar pair (a sheet-metal flange reaching past the
        // plate it folds off) is coincident to neither classifier, so both
        // faces survive and the chords are the only thing separating them:
        // suppressing them there costs `loon_sheet_metal` 0.05-1.7% of the
        // fold.
        let verts: Vec<Point3> = other
            .topology
            .loop_half_edges(f.outer_loop)
            .map(|he| other.topology.vertices[other.topology.half_edges[he].origin].point)
            .collect();
        if verts.len() < 3 {
            return false;
        }
        let n = verts.len();
        let c = Point3::new(
            verts.iter().map(|v| v.x).sum::<f64>() / n as f64,
            verts.iter().map(|v| v.y).sum::<f64>() / n as f64,
            verts.iter().map(|v| v.z).sum::<f64>() / n as f64,
        );
        // Stride the loop: a frozen rim carries hundreds of vertices and each
        // probe is a point-in-face walk. 32 points around a boundary is
        // plenty to catch a face that hangs over the edge.
        let step = n.div_ceil(32).max(1);
        (0..n).step_by(step).all(|i| {
            // Pull in from the boundary: a contained face often shares an
            // edge with its container, where point-in-face is a coin flip.
            let p = verts[i] + (c - verts[i]) * 0.05;
            trim::point_in_face(solid, face, &p)
        })
    })
}

/// Area of one planar loop.
fn planar_loop_area(solid: &BRepSolid, lp: vcad_kernel_topo::LoopId) -> f64 {
    let pts: Vec<Point3> = solid
        .topology
        .loop_half_edges(lp)
        .map(|he| solid.topology.vertices[solid.topology.half_edges[he].origin].point)
        .collect();
    if pts.len() < 3 {
        return 0.0;
    }
    let mut total = vcad_kernel_math::Vec3::zeros();
    for i in 1..pts.len() - 1 {
        total += (pts[i] - pts[0]).cross(pts[i + 1] - pts[0]);
    }
    0.5 * total.norm()
}

/// Whether a planar face's cuts are the section of one tool wall that mixes
/// straight and curved faces: every line cut is tangent to one of the
/// circles. Such a wall can't be applied curve by curve. Each partial
/// cylinder contributes its full circle and the lines end mid-face, so the
/// straight parts of the outline never reach the face.
fn is_section_outline(splits: &FaceSplits) -> bool {
    let circles: Vec<&vcad_kernel_geom::Circle3d> = splits
        .iter()
        .filter_map(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Circle(c) => Some(c),
            _ => None,
        })
        .collect();
    let tangent_to_a_circle = |line: &vcad_kernel_geom::Line3d| {
        let dir = line.direction.normalize();
        circles.iter().any(|c| {
            let d = c.center - line.origin;
            ((d - dir * d.dot(dir)).norm() - c.radius).abs() < 1e-4
        })
    };
    let mut lines = 0;
    for (curve, _, _) in splits {
        match curve {
            ssi::IntersectionCurve::Circle(_) => {}
            ssi::IntersectionCurve::Line(l) if tangent_to_a_circle(l) => lines += 1,
            _ => return false,
        }
    }
    lines > 0 && !circles.is_empty()
}

/// Whether a planar face is cut by circles that cross: round walls that run
/// into each other, like two joined posts. Each round wall gives its full
/// circle, also the part inside the other wall where there is none, so the cut
/// has to follow the outline of them all.
fn is_crossing_walls(splits: &FaceSplits) -> bool {
    let mut circles = Vec::new();
    for (curve, _, _) in splits {
        match curve {
            ssi::IntersectionCurve::Circle(c) => circles.push(c),
            ssi::IntersectionCurve::Line(_) => {}
            _ => return false,
        }
    }
    circles.iter().enumerate().any(|(i, a)| {
        circles[..i].iter().any(|b| {
            let apart = (a.center - b.center).norm();
            apart < a.radius + b.radius - 1e-6 && apart > (a.radius - b.radius).abs() + 1e-6
        })
    })
}

/// Whether flat and round walls of one tool run into each other on a planar
/// face: a wall's cut then starts or ends on a round wall's circle.
fn is_mixed_outline(
    solid: &BRepSolid,
    face_id: FaceId,
    splits: &FaceSplits,
    other: &BRepSolid,
) -> bool {
    let mut circles: Vec<&vcad_kernel_geom::Circle3d> = Vec::new();
    let mut lines = 0;
    for (curve, _, _) in splits {
        match curve {
            ssi::IntersectionCurve::Circle(c) => circles.push(c),
            ssi::IntersectionCurve::Line(_) => lines += 1,
            _ => return false,
        }
    }
    if circles.is_empty() || lines == 0 {
        return false;
    }
    let Some((origin, normal)) = face_plane(solid, face_id) else {
        return false;
    };
    let (segments, _) = flat_wall_segments(other, origin, normal);
    let on_circle = |p: &Point3| {
        circles
            .iter()
            .any(|c| ((*p - c.center).norm() - c.radius).abs() < 1e-5)
    };
    // A wall that runs on past the point only touches the circle there.
    let runs_on = |p: &Point3, from: &Point3| {
        let way = (*p - *from).normalize();
        segments
            .iter()
            .flat_map(|(r, s)| [(r, s), (s, r)])
            .any(|(r, s)| (*r - *p).norm() < 1e-6 && (*s - *r).normalize().dot(way) > 1.0 - 1e-9)
    };
    segments
        .iter()
        .any(|(p, q)| (on_circle(p) && !runs_on(p, q)) || (on_circle(q) && !runs_on(q, p)))
}

/// A point on a planar face's plane and its unit normal.
fn face_plane(solid: &BRepSolid, face_id: FaceId) -> Option<(Point3, vcad_kernel_math::Vec3)> {
    let face = &solid.topology.faces[face_id];
    let verts: Vec<Point3> = solid
        .topology
        .loop_half_edges(face.outer_loop)
        .map(|he| solid.topology.vertices[solid.topology.half_edges[he].origin].point)
        .collect();
    if verts.len() < 3 {
        return None;
    }
    let normal = (1..verts.len() - 1)
        .map(|i| (verts[i] - verts[0]).cross(verts[i + 1] - verts[0]))
        .fold(vcad_kernel_math::Vec3::zeros(), |sum, n| sum + n);
    (normal.norm() >= 1e-12).then(|| (verts[0], normal.normalize()))
}

/// Whether a face cut only by circles sits where a tool's mixed wall ends
/// flush: the tool already has an outline in this plane, and part of it is
/// off every circle. Its flat walls cross no face here, so no line cuts exist.
fn ends_on_section_outline(
    solid: &BRepSolid,
    face_id: FaceId,
    splits: &FaceSplits,
    other: &BRepSolid,
) -> bool {
    let Some((origin, normal)) = face_plane(solid, face_id) else {
        return false;
    };
    let loops = section_loops(other, origin, normal);
    let circles: Vec<_> = splits
        .iter()
        .filter_map(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Circle(c) => Some(c),
            _ => None,
        })
        .collect();
    let on_circle = |c: &vcad_kernel_geom::Circle3d, p: &Point3| {
        ((*p - c.center).norm() - c.radius).abs() < 1e-4
    };
    !circles.is_empty()
        && splits.iter().all(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Circle(_) => true,
            ssi::IntersectionCurve::Line(l) => line_runs_along(l, &loops),
            _ => false,
        })
        && loops.iter().any(|l| {
            (0..l.len()).any(|i| {
                let (p, q) = (l[i], l[(i + 1) % l.len()]);
                // A straight wall runs from one cut circle to another.
                !circles.iter().any(|c| on_circle(c, &p) && on_circle(c, &q))
                    && circles.iter().any(|c| on_circle(c, &p))
                    && circles.iter().any(|c| on_circle(c, &q))
            })
        })
}

/// Whether at least two outline vertices lie on a cut line.
fn line_runs_along(line: &vcad_kernel_geom::Line3d, loops: &[Vec<Point3>]) -> bool {
    let dir = line.direction.normalize();
    loops
        .iter()
        .flatten()
        .filter(|p| {
            let d = **p - line.origin;
            (d - dir * d.dot(dir)).norm() < 1e-4
        })
        .count()
        >= 2
}

/// Where `other`'s flat walls cross a plane, as closed loops. Empty unless
/// every wall reaching the plane is flat and contributes exactly one segment:
/// the outline of a curved or re-entrant wall isn't readable from corners.
fn planar_wall_crossings(
    other: &BRepSolid,
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> Vec<Vec<Point3>> {
    let (segments, all_flat) = flat_wall_segments(other, origin, normal);
    if all_flat {
        chain_into_loops(&segments)
    } else {
        Vec::new()
    }
}

/// The distinct points where a face's boundary meets a plane, given the
/// height above it.
fn plane_crossings(edges: &[(Point3, Point3)], height: impl Fn(&Point3) -> f64) -> Vec<Point3> {
    const TOL: f64 = 1e-6;
    let mut crossings: Vec<Point3> = Vec::new();
    for (p, q) in edges {
        let (hp, hq) = (height(p), height(q));
        let hit = if hp.abs() < TOL {
            *p
        } else if hq.abs() >= TOL && hp * hq < 0.0 {
            *p + (*q - *p) * (hp / (hp - hq))
        } else {
            continue;
        };
        if !crossings.iter().any(|c| (*c - hit).norm() < TOL) {
            crossings.push(hit);
        }
    }
    crossings
}

/// Whether a cut is a straight line, as flat walls make.
fn is_line(cut: &(ssi::IntersectionCurve, Point3, Point3)) -> bool {
    matches!(cut.0, ssi::IntersectionCurve::Line(_))
}

/// A face's boundary, and a ball around it.
struct Outline {
    edges: Segments,
    flat: bool,
    middle: Point3,
    reach: f64,
}

/// The outlines of all faces, for when many planes are held against them.
fn outlines(solid: &BRepSolid) -> Vec<Outline> {
    let faces = solid.topology.faces.keys();
    faces
        .filter_map(|fid| {
            let edges = face_boundary(solid, fid);
            let middle = edges.first()?.0;
            let reach = edges.iter().map(|(p, _)| (*p - middle).norm());
            Some(Outline {
                reach: reach.fold(0.0, f64::max),
                flat: split::is_planar_face(solid, fid),
                middle,
                edges,
            })
        })
        .collect()
}

/// Those of `outlines` that can touch a plane.
fn outlines_near(
    outlines: &[Outline],
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> impl Iterator<Item = &Outline> {
    outlines
        .iter()
        .filter(move |o| (o.middle - origin).dot(normal).abs() < o.reach + 1e-5)
}

/// The segments in which `other`'s flat walls cross a plane, and whether
/// that is every wall reaching it. A curved or re-entrant wall is left out.
fn flat_wall_segments(
    other: &BRepSolid,
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> (Vec<(Point3, Point3)>, bool) {
    flat_wall_segments_of(&outlines(other), origin, normal)
}

/// [`flat_wall_segments`], given the other part's outlines.
fn flat_wall_segments_of(
    other: &[Outline],
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> (Vec<(Point3, Point3)>, bool) {
    const TOL: f64 = 1e-6;
    let height = |p: &Point3| (*p - origin).dot(normal);
    let mut segments = Vec::new();
    let mut all_flat = true;
    for Outline { edges, flat, .. } in outlines_near(other, origin, normal) {
        let flat = *flat;
        let crossings = plane_crossings(edges, height);
        if crossings.is_empty() || edges.iter().all(|(p, _)| height(p).abs() < TOL) {
            continue;
        }
        if flat && crossings.len() == 2 {
            segments.push((crossings[0], crossings[1]));
            continue;
        }
        // A wall standing on the plane with corners of its neighbours along its
        // foot.
        let on = |p: &Point3| height(p).abs() < TOL;
        let foot: Vec<_> = edges.iter().filter(|(p, q)| on(p) && on(q)).collect();
        let one_side = edges.iter().all(|(p, _)| height(p) > -TOL)
            || edges.iter().all(|(p, _)| height(p) < TOL);
        if flat && one_side && !foot.is_empty() && foot.len() + 1 == crossings.len() {
            segments.extend(foot);
        } else {
            all_flat = false;
        }
    }
    (segments, all_flat)
}

/// Where `other`'s flat walls run through a plane, split at it or not.
fn walls_through(other: &BRepSolid, origin: Point3, normal: vcad_kernel_math::Vec3) -> Segments {
    let height = |p: &Point3| (*p - origin).dot(normal);
    let mut through = uncut_wall_segments(other, origin, normal);
    let mut ending: [Segments; 2] = Default::default();
    for fid in other.topology.faces.keys() {
        let edges = face_boundary(other, fid);
        let far = edges
            .iter()
            .map(|(p, _)| height(p))
            .fold(0.0, |far: f64, h| if h.abs() > far.abs() { h } else { far });
        if far.abs() > 1e-6 {
            let level = edges
                .iter()
                .filter(|(p, q)| height(p).abs() < 1e-6 && height(q).abs() < 1e-6);
            ending[usize::from(far > 0.0)].extend(level);
        }
    }
    let [below, above] = ending;
    through.extend(
        below
            .into_iter()
            .filter(|s| above.iter().any(|o| same_segment(s, o))),
    );
    through
}

/// The spans of the walls [`flat_wall_segments`] leaves out, corner to corner.
fn unread_wall_corners(
    other: &[Outline],
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> Vec<(Point3, Point3)> {
    let height = |p: &Point3| (*p - origin).dot(normal);
    let mut spans = Vec::new();
    for Outline { edges, flat, .. } in outlines_near(other, origin, normal) {
        let crossings = plane_crossings(edges, height);
        if *flat && crossings.len() == 2 {
            continue;
        }
        spans.extend(
            crossings
                .iter()
                .skip(1)
                .map(|corner| (crossings[0], *corner)),
        );
    }
    spans
}

/// Whether `p`..`q` and `r`..`s`, in a common plane, come within `tol`.
pub(crate) fn segments_touch(p: Point3, q: Point3, r: Point3, s: Point3, tol: f64) -> bool {
    let (u, v, w) = (q - p, s - r, p - r);
    let (a, b, c, d, e) = (u.dot(u), u.dot(v), v.dot(v), u.dot(w), v.dot(w));
    let det = a * c - b * b;
    let closest = |t: f64, k: f64| ((w + u * t) - v * k).norm();
    let clamp = |x: f64| x.clamp(0.0, 1.0);
    let mut best = closest(0.0, clamp(e / c))
        .min(closest(1.0, clamp((b + e) / c)))
        .min(closest(clamp(-d / a), 0.0))
        .min(closest(clamp((b - d) / a), 1.0));
    if det > 1e-18 {
        best = best.min(closest(
            clamp((b * e - c * d) / det),
            clamp((a * e - b * d) / det),
        ));
    }
    best < tol
}

/// Whether a planar face's cuts are a flat-walled tool's outline lying wholly
/// inside it, clear of its boundary and holes.
///
/// Such a section is a hole, and is cut as one. Applied chord by chord, each
/// wall's line runs on to the face boundary and the cap shatters into the
/// lines' full arrangement. Those pieces persist in the result, so the next
/// cut meets chords the last one left, and a sliver tooth it fails to part
/// from its fragment leaves with that fragment, as open edges.
fn is_interior_polygon_section(
    solid: &BRepSolid,
    face_id: FaceId,
    splits: &FaceSplits,
    other: &BRepSolid,
) -> bool {
    if splits.len() < 3
        || !splits
            .iter()
            .all(|(curve, _, _)| matches!(curve, ssi::IntersectionCurve::Line(_)))
    {
        return false;
    }
    let Some((origin, normal)) = face_plane(solid, face_id) else {
        return false;
    };
    let inside = clear_of_boundary(solid, face_id, planar_wall_crossings(other, origin, normal));
    !inside.is_empty()
        && splits.iter().all(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Line(l) => line_runs_along(l, &inside),
            _ => false,
        })
}

/// The `loops` lying inside a planar face, clear of its boundary and holes. One
/// may touch the outer boundary with a single corner.
fn clear_of_boundary(
    solid: &BRepSolid,
    face_id: FaceId,
    loops: Vec<Vec<Point3>>,
) -> Vec<Vec<Point3>> {
    let face = &solid.topology.faces[face_id];
    let probe = trim::FaceProbe::new(solid, face_id);
    let rim = loop_edges_of(solid, face.outer_loop);
    let holes: Segments = (face.inner_loops.iter())
        .flat_map(|&lp| loop_edges_of(solid, lp))
        .collect();
    let touches = |edges: &[(Point3, Point3)], p: Point3, q: Point3| {
        edges
            .iter()
            .any(|(r, s)| segments_touch(p, q, *r, *s, 1e-5))
    };
    loops
        .into_iter()
        .filter(|l| {
            let corner = |i: usize| l[i % l.len()];
            let at_rim: Vec<usize> = (0..l.len())
                .filter(|&i| touches(&rim, corner(i), corner(i + 1)))
                .collect();
            // The corner between the two edges that touch.
            let single = match at_rim[..] {
                [] => None,
                [i, j] if j == i + 1 => Some(j),
                [0, j] if j == l.len() - 1 => Some(0),
                _ => return false,
            };
            single.is_none_or(|k| {
                rim.iter()
                    .any(|(r, s)| point_to_segment(&l[k], r, s) < 1e-6)
            }) && (0..l.len()).all(|i| {
                (single == Some(i) || probe.contains(&l[i]))
                    && !touches(&holes, corner(i), corner(i + 1))
            })
        })
        .collect()
}

/// Whether one of the segments lies on a cut line.
fn line_carries_one_of(
    line: &vcad_kernel_geom::Line3d,
    mut segments: impl Iterator<Item = (Point3, Point3)>,
) -> bool {
    let dir = line.direction.normalize();
    let on_line = |p: &Point3| {
        let d = *p - line.origin;
        (d - dir * d.dot(dir)).norm() < 1e-4
    };
    segments.any(|(p, q)| on_line(&p) && on_line(&q))
}

/// The edges of closed vertex loops.
fn loop_edges(loops: &[Vec<Point3>]) -> impl Iterator<Item = (Point3, Point3)> + '_ {
    loops
        .iter()
        .flat_map(|l| (0..l.len()).map(move |i| (l[i], l[(i + 1) % l.len()])))
}

/// The edges of open vertex chains.
fn chain_edges(
    chains: &[(vcad_kernel_topo::LoopId, Vec<Point3>)],
) -> impl Iterator<Item = (Point3, Point3)> + '_ {
    chains
        .iter()
        .flat_map(|(_, c)| c.windows(2).map(|w| (w[0], w[1])))
}

/// Whether two segments have the same ends.
fn same_segment(a: &(Point3, Point3), b: &(Point3, Point3)) -> bool {
    let same = |p: &Point3, q: &Point3| (*p - *q).norm() < 1e-6;
    (same(&a.0, &b.0) && same(&a.1, &b.1)) || (same(&a.0, &b.1) && same(&a.1, &b.0))
}

/// The edges of one loop of a face.
fn loop_edges_of(solid: &BRepSolid, lp: vcad_kernel_topo::LoopId) -> Vec<(Point3, Point3)> {
    let verts: Vec<Point3> = solid
        .topology
        .loop_half_edges(lp)
        .map(|he| solid.topology.vertices[solid.topology.half_edges[he].origin].point)
        .collect();
    loop_edges(&[verts]).collect()
}

/// The edges of a face's boundary and holes.
fn face_boundary(solid: &BRepSolid, face_id: FaceId) -> Vec<(Point3, Point3)> {
    let face = &solid.topology.faces[face_id];
    std::iter::once(face.outer_loop)
        .chain(face.inner_loops.iter().copied())
        .flat_map(|lp| loop_edges_of(solid, lp))
        .collect()
}

/// Give the closed loop where two cylinders of different size meet a corner
/// on every straight side of their walls.
///
/// A wall is split along the loop, and where the loop crosses the wall's side
/// (its seam, or the line it shares with the next wall of the same cylinder)
/// the pieces get a corner. The other cylinder's wall is split along the same
/// loop and needs that corner too: without it one side of the cut has a
/// corner the other lacks.
fn corner_loop_at_wall_sides(
    points: &mut Vec<Point3>,
    a: (&BRepSolid, FaceId),
    b: (&BRepSolid, FaceId),
) {
    const TOL: f64 = 1e-6;
    let cylinder = |solid: &BRepSolid, face: FaceId| {
        solid.geometry.surfaces[solid.topology.faces[face].surface_index]
            .as_any()
            .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
            .cloned()
    };
    let (Some(ca), Some(cb)) = (cylinder(a.0, a.1), cylinder(b.0, b.1)) else {
        return;
    };
    if (ca.radius - cb.radius).abs() < TOL {
        return;
    }
    let radial = |cyl: &vcad_kernel_geom::CylinderSurface, d: vcad_kernel_math::Vec3| {
        let axis = *cyl.axis.as_ref();
        d - axis * d.dot(axis)
    };
    for (solid, wall, other) in [(a.0, &ca, &cb), (b.0, &cb, &ca)] {
        let axis = *wall.axis.as_ref();
        // Every wall of this cylinder counts, not only the one at hand: each
        // of them has to see the same loop.
        let mut sides: Vec<Point3> = Vec::new();
        let mut corners: Vec<Point3> = Vec::new();
        for (id, face) in &solid.topology.faces {
            let same = cylinder(solid, id).is_some_and(|c| {
                (c.radius - wall.radius).abs() < TOL
                    && c.axis.as_ref().cross(axis).norm() < 1e-9
                    && radial(wall, c.center - wall.center).norm() < TOL
            });
            if !same {
                continue;
            }
            for he in solid.topology.loop_half_edges(face.outer_loop) {
                let half_edge = &solid.topology.half_edges[he];
                let Some(next) = half_edge.next else { continue };
                let from = solid.topology.vertices[half_edge.origin].point;
                let to = solid.topology.vertices[solid.topology.half_edges[next].origin].point;
                if (radial(other, from - other.center).norm() - other.radius).abs() < 1e-9 {
                    corners.push(from);
                }
                let along = to - from;
                if along.norm() > TOL
                    && radial(wall, along).norm() < TOL
                    && !sides.iter().any(|s| radial(wall, *s - from).norm() < TOL)
                {
                    sides.push(from);
                }
            }
        }
        // Corners its edges got where the other wall cuts them.
        for corner in corners {
            insert_corner(points, corner);
        }
        for side in sides {
            // The side's line against the other cylinder.
            let (dir, start) = (radial(other, axis), radial(other, side - other.center));
            let (qa, qb) = (dir.norm_squared(), start.dot(dir));
            let disc = qb * qb - qa * (start.norm_squared() - other.radius * other.radius);
            if qa < 1e-12 || disc <= 0.0 {
                continue;
            }
            for t in [-1.0, 1.0].map(|sign| (sign * disc.sqrt() - qb) / qa) {
                let corner = side + t * axis;
                insert_corner(points, corner);
            }
        }
        corner_loop_at_rims(points, solid, wall, other, &cylinder);
    }
}

/// Put a corner between the two points of a polyline it lies between, unless
/// the polyline has it already or doesn't pass there.
fn insert_corner(points: &mut Vec<Point3>, corner: Point3) {
    const TOL: f64 = 1e-6;
    let near = (0..points.len().saturating_sub(1))
        .map(|i| (point_to_segment(&corner, &points[i], &points[i + 1]), i))
        .min_by(|x, y| x.0.total_cmp(&y.0));
    let Some((dist, i)) = near else { return };
    let (from, to) = (points[i], points[i + 1]);
    if dist > 0.1 * (to - from).norm() || (corner - from).norm() < TOL || (corner - to).norm() < TOL
    {
        return;
    }
    points.insert(i + 1, corner);
}

/// Give the loop where two cylinders meet a corner where it crosses the end of
/// one of them, on both walls and in the plane of that end.
fn corner_loop_at_rims(
    points: &mut Vec<Point3>,
    solid: &BRepSolid,
    wall: &vcad_kernel_geom::CylinderSurface,
    other: &vcad_kernel_geom::CylinderSurface,
    cylinder: &impl Fn(&BRepSolid, FaceId) -> Option<vcad_kernel_geom::CylinderSurface>,
) {
    const TOL: f64 = 1e-6;
    let axis = *wall.axis.as_ref();
    let height = |p: &Point3| (*p - wall.center).dot(axis);
    let radial = |cyl: &vcad_kernel_geom::CylinderSurface, p: &Point3| {
        let d = *p - cyl.center;
        d - *cyl.axis.as_ref() * d.dot(*cyl.axis.as_ref())
    };
    let mut ends: Vec<f64> = Vec::new();
    for (id, face) in &solid.topology.faces {
        let same = cylinder(solid, id).is_some_and(|c| {
            (c.radius - wall.radius).abs() < TOL
                && c.axis.as_ref().cross(axis).norm() < 1e-9
                && radial(wall, &c.center).norm() < TOL
        });
        if !same {
            continue;
        }
        for (from, to) in loop_edges_of(solid, face.outer_loop) {
            let h = height(&from);
            if (h - height(&to)).abs() < TOL && !ends.iter().any(|e| (e - h).abs() < TOL) {
                ends.push(h);
            }
        }
    }
    for end in ends {
        let mut i = 0;
        while i + 1 < points.len() {
            let (from, to) = (points[i], points[i + 1]);
            let (below, above) = (height(&from) - end, height(&to) - end);
            i += 1;
            if below * above >= 0.0 || below.abs() < TOL || above.abs() < TOL {
                continue;
            }
            // Onto both walls within the plane of the end.
            let mut p = from + (to - from) * (below / (below - above));
            for _ in 0..20 {
                let (own, far) = (radial(wall, &p), radial(other, &p));
                let miss = [
                    own.norm_squared() - wall.radius * wall.radius,
                    far.norm_squared() - other.radius * other.radius,
                ];
                let far = far - axis * far.dot(axis);
                let (u, v) = (own * 2.0, far * 2.0);
                let (uu, uv, vv) = (u.dot(u), u.dot(v), v.dot(v));
                let det = uu * vv - uv * uv;
                if det < 1e-9 * uu * vv {
                    break;
                }
                let (s, t) = (
                    (miss[0] * vv - miss[1] * uv) / det,
                    (miss[1] * uu - miss[0] * uv) / det,
                );
                p = p - u * s - v * t;
            }
            let on = (radial(wall, &p).norm() - wall.radius).abs() < 1e-9
                && (radial(other, &p).norm() - other.radius).abs() < 1e-9;
            if on && point_to_segment(&p, &from, &to) < 0.1 * (to - from).norm() {
                points.insert(i, p);
                i += 1;
            }
        }
    }
}

/// Distance from a point to a segment.
fn point_to_segment(p: &Point3, r: &Point3, s: &Point3) -> f64 {
    let v = *s - *r;
    let t = ((*p - *r).dot(v) / v.norm_squared().max(1e-18)).clamp(0.0, 1.0);
    (*p - (*r + v * t)).norm()
}

/// The parts of `segments` running through a planar face, cut off where they
/// meet its boundary or a hole. A stretch along the boundary is left out.
fn clip_to_face(
    solid: &BRepSolid,
    face_id: FaceId,
    segments: &[(Point3, Point3)],
) -> Vec<(Point3, Point3)> {
    const TOL: f64 = 1e-6;
    let probe = trim::FaceProbe::new(solid, face_id);
    let boundary = face_boundary(solid, face_id);
    let Some((_, normal)) = face_plane(solid, face_id) else {
        return Vec::new();
    };
    let Some(&(middle, _)) = boundary.first() else {
        return Vec::new();
    };
    let reach = boundary.iter().map(|(p, _)| (*p - middle).norm());
    let reach = reach.fold(0.0, f64::max) + 1e-3;
    let mut inside = Vec::new();
    for (p, q) in segments {
        if point_to_segment(&middle, p, q) > reach {
            continue;
        }
        let u = *q - *p;
        let len = u.norm();
        if len < TOL {
            continue;
        }
        let mut stops: Vec<(f64, Point3)> = vec![(0.0, *p), (1.0, *q)];
        for (r, s) in &boundary {
            for end in [r, s] {
                let t = (*end - *p).dot(u) / (len * len);
                if (*end - (*p + u * t)).norm() < TOL {
                    stops.push((t, *end));
                }
            }
            let v = *s - *r;
            let det = u.cross(v).dot(normal);
            if det.abs() < 1e-9 * len * v.norm() {
                continue;
            }
            let t = (*r - *p).cross(v).dot(normal) / det;
            let k = (*r - *p).cross(u).dot(normal) / det;
            if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&k) {
                stops.push((t, *p + u * t));
            }
        }
        stops.retain(|(t, _)| (-TOL / len..=1.0 + TOL / len).contains(t));
        stops.sort_by(|x, y| x.0.total_cmp(&y.0));
        stops.dedup_by(|x, y| (x.1 - y.1).norm() < TOL);
        for w in stops.windows(2) {
            let (from, to) = (w[0].1, w[1].1);
            let mid = from + (to - from) * 0.5;
            if boundary
                .iter()
                .all(|(r, s)| point_to_segment(&mid, r, s) > TOL)
                && probe.contains(&mid)
            {
                inside.push((from, to));
            }
        }
    }
    inside
}

/// Where `segments` cross a planar face with at least one corner on the way,
/// starting and ending on its outer boundary or on the same hole. Each comes
/// with that loop.
fn chains_across(
    solid: &BRepSolid,
    face_id: FaceId,
    segments: &[(Point3, Point3)],
) -> Vec<(vcad_kernel_topo::LoopId, Vec<Point3>)> {
    const TOL: f64 = 1e-5;
    let (position, neighbors) = vertex_graph(segments);
    let face = &solid.topology.faces[face_id];
    let rims: Vec<_> = std::iter::once(face.outer_loop)
        .chain(face.inner_loops.iter().copied())
        .map(|lp| (lp, loop_edges_of(solid, lp)))
        .collect();
    let mut ends: Vec<([i64; 3], vcad_kernel_topo::LoopId)> = position
        .iter()
        .filter_map(|(k, p)| {
            rims.iter()
                .find(|(_, edges)| edges.iter().any(|(r, s)| point_to_segment(p, r, s) < TOL))
                .map(|(lp, _)| (*k, *lp))
        })
        .collect();
    ends.sort_by_key(|(k, _)| *k);
    let rim_of: HashMap<_, _> = ends.iter().copied().collect();
    let mut chains = Vec::new();
    for (start, rim) in &ends {
        for first in &neighbors[start] {
            let mut chain = vec![position[start]];
            let (mut prev, mut at) = (*start, *first);
            while !rim_of.contains_key(&at) && neighbors[&at].len() == 2 {
                chain.push(position[&at]);
                let n = &neighbors[&at];
                let next = if n[0] != prev { n[0] } else { n[1] };
                prev = at;
                at = next;
            }
            // Every chain is met from both of its ends.
            if chain.len() > 1 && at > *start && rim_of.get(&at) == Some(rim) {
                chain.push(position[&at]);
                chains.push((*rim, chain));
            }
        }
    }
    chains
}

/// Shortest ways along `segments` between two points of the same loop of a
/// planar face, each with that loop. Unlike [`chains_across`] they may be
/// straight, and may pass corners where more than two segments meet.
fn paths_across(
    solid: &BRepSolid,
    face_id: FaceId,
    segments: &[(Point3, Point3)],
) -> Vec<(vcad_kernel_topo::LoopId, Vec<Point3>)> {
    let (position, neighbors) = vertex_graph(segments);
    let face = &solid.topology.faces[face_id];
    let rims: Vec<_> = std::iter::once(face.outer_loop)
        .chain(face.inner_loops.iter().copied())
        .map(|lp| (lp, loop_edges_of(solid, lp)))
        .collect();
    let mut rim_of: Vec<([i64; 3], vcad_kernel_topo::LoopId)> = position
        .iter()
        .filter_map(|(k, p)| {
            rims.iter()
                .find(|(_, edges)| edges.iter().any(|(r, s)| point_to_segment(p, r, s) < 1e-6))
                .map(|(lp, _)| (*k, *lp))
        })
        .collect();
    rim_of.sort_by_key(|(k, _)| *k);
    let on_rim: HashMap<_, _> = rim_of.iter().copied().collect();
    let mut paths = Vec::new();
    for (start, rim) in &rim_of {
        let path = shortest_path(&neighbors, *start, |at, _| {
            on_rim.get(&at).map(|other| other == rim)
        });
        // Every path is met from both of its ends.
        if let Some(path) = path.filter(|path| path[0] > *start) {
            paths.push((*rim, path.iter().map(|k| position[k]).collect()));
        }
    }
    paths
}

/// The segments of a way from corner to corner.
fn edges_along(way: &[Point3]) -> impl Iterator<Item = (Point3, Point3)> + '_ {
    way.windows(2).map(|w| (w[0], w[1]))
}

/// Two ways along `segments` from the outer boundary of a planar face to the
/// same hole that don't touch each other, with that hole.
#[allow(clippy::type_complexity)]
fn ways_to_hole(
    solid: &BRepSolid,
    face_id: FaceId,
    segments: &[(Point3, Point3)],
) -> Option<(vcad_kernel_topo::LoopId, [Vec<Point3>; 2])> {
    let face = &solid.topology.faces[face_id];
    if face.inner_loops.is_empty() {
        return None;
    }
    let (position, neighbors) = vertex_graph(segments);
    let on = |lp: vcad_kernel_topo::LoopId| {
        let edges = loop_edges_of(solid, lp);
        let touches = |p: &Point3| edges.iter().any(|(r, s)| point_to_segment(p, r, s) < 1e-6);
        let mut found: Vec<[i64; 3]> = position
            .iter()
            .filter(|(_, p)| touches(p))
            .map(|(k, _)| *k)
            .collect();
        found.sort();
        found
    };
    let outside = on(face.outer_loop);
    let holes: Vec<_> = face.inner_loops.iter().map(|&lp| (lp, on(lp))).collect();
    holes.iter().find_map(|(hole, rim)| {
        let mut ways: Vec<Vec<[i64; 3]>> = Vec::new();
        for start in &outside {
            let way = shortest_path(&neighbors, *start, |at, _| {
                let taken = outside.contains(&at)
                    || ways.iter().any(|w| w.contains(&at))
                    || holes.iter().any(|(lp, r)| lp != hole && r.contains(&at));
                (taken || rim.contains(&at)).then_some(!taken)
            });
            ways.extend(way);
            if let [first, second] = ways.as_slice() {
                let points = |way: &Vec<[i64; 3]>| way.iter().rev().map(|k| position[k]).collect();
                return Some((*hole, [points(first), points(second)]));
            }
        }
        None
    })
}

/// The shortest closed way round along `segments`, if there is one.
fn shortest_loop(segments: &[(Point3, Point3)]) -> Option<Vec<Point3>> {
    let (position, neighbors) = vertex_graph(segments);
    let mut starts: Vec<_> = neighbors.keys().copied().collect();
    starts.sort();
    let first = starts.iter().find_map(|start| {
        neighbors[start].iter().find_map(|end| {
            shortest_path(&neighbors, *start, |at, from| {
                (at == *end).then_some(from != *start)
            })
        })
    })?;
    Some(first.iter().map(|k| position[k]).collect())
}

/// From `start` to the nearest corner `stop` says yes to, listed from its end.
/// The way doesn't lead on through one it says no to.
fn shortest_path(
    neighbors: &HashMap<[i64; 3], Vec<[i64; 3]>>,
    start: [i64; 3],
    stop: impl Fn([i64; 3], [i64; 3]) -> Option<bool>,
) -> Option<Vec<[i64; 3]>> {
    let mut from = HashMap::from_iter([(start, start)]);
    let mut queue = std::collections::VecDeque::from([start]);
    while let Some(at) = queue.pop_front() {
        for next in &neighbors[&at] {
            if from.contains_key(next) {
                continue;
            }
            match stop(*next, at) {
                Some(true) => {
                    let mut path = vec![*next, at];
                    while path[path.len() - 1] != start {
                        path.push(from[&path[path.len() - 1]]);
                    }
                    return Some(path);
                }
                Some(false) => {}
                None => {
                    from.insert(*next, at);
                    queue.push_back(*next);
                }
            }
        }
    }
    None
}

/// Cut a planar face along every one of `segments` that runs through it,
/// however many of them meet in a corner. Gives back the pieces and whether
/// all of the segments ended up between two of them.
///
/// Every cut uses up a stretch of a segment, so there are only so many. A
/// segment that runs a hair beside a round rim can part the same sliver over and
/// over; then it stops, and they have not.
fn cut_along_all(
    solid: &mut BRepSolid,
    face_id: FaceId,
    segments: &[(Point3, Point3)],
) -> (Vec<FaceId>, bool) {
    let mut open = vec![face_id];
    let mut pieces = Vec::new();
    let mut all = true;
    let most = 8 * segments.len() + 16;
    while let Some(piece) = open.pop() {
        if open.len() + pieces.len() > most {
            return (pieces, false);
        }
        let clipped = clip_to_face(solid, piece, segments);
        let mut parts = paths_across(solid, piece, &clipped)
            .into_iter()
            .map(|(rim, path)| split::split_planar_face_along(solid, piece, rim, path).sub_faces)
            .find(|faces| faces.len() > 1);
        if parts.is_none() {
            let loops = shortest_loop(&clipped).into_iter().collect();
            parts = clear_of_boundary(solid, piece, loops)
                .first()
                .map(|l| split::split_planar_face_by_closed_loop(solid, piece, l).sub_faces)
                .filter(|faces| faces.len() > 1);
        }
        if parts.is_none() {
            parts = ways_to_hole(solid, piece, &clipped)
                .map(|(hole, [one, other])| {
                    split::split_planar_face_through_hole(solid, piece, hole, [&one, &other])
                        .sub_faces
                })
                .filter(|faces| faces.len() > 1);
        }
        match parts {
            Some(faces) => open.extend(faces),
            None => {
                all &= clipped.is_empty();
                pieces.push(piece);
            }
        }
    }
    (pieces, all)
}

/// Move the planar faces out of `splits` on which the walls of a flat-walled
/// tool meet three or more in a corner. No one outline describes such a cut,
/// and the walls' whole lines would shatter the face.
fn take_tangles(
    solid: &BRepSolid,
    tool: &BRepSolid,
    splits: &mut HashMap<FaceId, FaceSplits>,
) -> Vec<(FaceId, FaceSplits)> {
    let other = std::cell::OnceCell::<Vec<Outline>>::new();
    let walls = || other.get_or_init(|| outlines(tool));
    let mut faces: Vec<FaceId> = splits
        .iter()
        .filter(|(fid, list)| {
            let lines = list
                .iter()
                .all(|(c, _, _)| matches!(c, ssi::IntersectionCurve::Line(_)));
            if list.len() < 3 || !lines {
                return false;
            }
            let Some((origin, normal)) = face_plane(solid, **fid) else {
                return false;
            };
            let (segments, _) = flat_wall_segments_of(walls(), origin, normal);
            let clipped = clip_to_face(solid, **fid, &segments);
            vertex_graph(&clipped).1.values().any(|n| n.len() > 2)
        })
        .map(|(fid, _)| *fid)
        .collect();
    faces.sort();
    faces
        .into_iter()
        .map(|fid| (fid, splits.remove(&fid).expect("key was just read")))
        .collect()
}

/// Cut a face taken by [`take_tangles`] along the tool's own edges. False,
/// leaving the solid alone, unless they all part it.
fn imprint_tangle(solid: &mut BRepSolid, face_id: FaceId, other: &BRepSolid) -> bool {
    let Some((origin, normal)) = face_plane(solid, face_id) else {
        return false;
    };
    let mut segments = section_segments(other, origin, normal);
    segments.extend(uncut_wall_segments(other, origin, normal));
    let before = solid.clone();
    let (pieces, all) = cut_along_all(solid, face_id, &segments);

    if !all || pieces.len() < 2 {
        *solid = before;
        return false;
    }
    true
}

/// Drop the cuts a tool to be taken away makes in a flat face its walls stand
/// on from outside. The body is not touched there and the face stays whole.
fn drop_cuts_of_walls_outside(
    solid: &BRepSolid,
    tool: &BRepSolid,
    splits: &mut HashMap<FaceId, FaceSplits>,
) {
    for (fid, list) in splits.iter_mut() {
        if !split::is_planar_face(solid, *fid) {
            continue;
        }
        let Some((origin, normal)) = face_plane(solid, *fid) else {
            continue;
        };
        let outward = match solid.topology.faces[*fid].orientation {
            vcad_kernel_topo::Orientation::Forward => normal,
            vcad_kernel_topo::Orientation::Reversed => -normal,
        };
        let height = |p: &Point3| (*p - origin).dot(outward);
        let (mut standing, mut reaching) = (Segments::new(), Segments::new());
        for wall in tool.topology.faces.keys() {
            let edges = face_boundary(tool, wall);
            let within =
                |range: std::ops::Range<f64>| edges.iter().all(|(p, _)| range.contains(&height(p)));
            if within(-1e-6..1e-6) {
                continue;
            }
            if within(-1e-6..f64::INFINITY) {
                let foot = |(p, q): &&(Point3, Point3)| height(p) < 1e-6 && height(q) < 1e-6;
                standing.extend(edges.iter().filter(foot).copied());
            } else {
                let crossings = plane_crossings(&edges, height);
                let corners = crossings.iter().skip(1);
                reaching.extend(corners.map(|corner| (crossings[0], *corner)));
            }
        }

        list.retain(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Line(l) => {
                !line_carries_one_of(l, standing.iter().copied())
                    || line_carries_one_of(l, reaching.iter().copied())
            }
            _ => true,
        });
    }
}

/// Drop the cuts of flat walls that stay off the planar face they are for.
///
/// A wall's cut is the whole line it lies on, so it also runs across parts of
/// a face the wall never reaches.
fn drop_cuts_off_face(
    solid: &BRepSolid,
    other: &BRepSolid,
    splits: &mut HashMap<FaceId, FaceSplits>,
) {
    let other = outlines(other);
    for (fid, list) in splits.iter_mut() {
        if list.len() < 2 || !list.iter().any(is_line) || !split::is_planar_face(solid, *fid) {
            continue;
        }
        let Some((origin, normal)) = face_plane(solid, *fid) else {
            continue;
        };
        let (segments, _) = flat_wall_segments_of(&other, origin, normal);
        let clipped = clip_to_face(solid, *fid, &segments);
        let unread = unread_wall_corners(&other, origin, normal);
        // Flush faces have to come out in the same pieces, so a seam in the
        // other one cuts this one as well.
        let flush: Segments = outlines_near(&other, origin, normal)
            .map(|o| &o.edges)
            .filter(|edges| {
                edges
                    .iter()
                    .all(|(p, _)| (*p - origin).dot(normal).abs() < 1e-6)
            })
            .flatten()
            .copied()
            .collect();
        let seams = clip_to_face(solid, *fid, &flush);
        list.retain(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Line(l) => {
                line_carries_one_of(l, clipped.iter().chain(&seams).copied())
                    || !line_carries_one_of(l, segments.iter().copied())
                    || line_carries_one_of(l, unread.iter().copied())
            }
            _ => true,
        });
    }
}

/// Move the cuts that are outlines on a planar face out of `splits`: holes
/// lying wholly inside it, where other cuts cross the same face, and
/// notches running around a corner from the boundary, or from a hole, back to
/// where they came from.
///
/// One tool can do both at once: a window through a plate's edge and, beside
/// it, a flat-walled hole. Cut chord by chord either one shatters the face,
/// see [`is_interior_polygon_section`].
fn take_partial_sections(
    solid: &BRepSolid,
    other: &BRepSolid,
    splits: &mut HashMap<FaceId, FaceSplits>,
) -> Vec<(FaceId, FaceSplits)> {
    let mut faces: Vec<FaceId> = splits
        .iter()
        .filter(|(fid, list)| {
            list.len() > 1 && list.iter().any(is_line) && split::is_planar_face(solid, **fid)
        })
        .map(|(fid, _)| *fid)
        .collect();
    faces.sort();
    let mut taken = Vec::new();
    if faces.is_empty() {
        return taken;
    }
    let other = outlines(other);
    for fid in faces {
        let Some((origin, normal)) = face_plane(solid, fid) else {
            continue;
        };
        let (segments, _) = flat_wall_segments_of(&other, origin, normal);
        let clipped = clip_to_face(solid, fid, &segments);
        let holes = clear_of_boundary(solid, fid, simple_loops(&clipped).0);
        let chains = chains_across(solid, fid, &clipped);
        let mut outlines: Vec<(Point3, Point3)> =
            loop_edges(&holes).chain(chain_edges(&chains)).collect();
        // An outline crossing a hole ends there, and so may others beside it.
        if ways_to_hole(solid, fid, &clipped).is_some() {
            outlines.clone_from(&clipped);
        }

        if outlines.is_empty() {
            continue;
        }
        let rest: Vec<(Point3, Point3)> = clipped
            .into_iter()
            .filter(|s| !outlines.iter().any(|o| same_segment(s, o)))
            .collect();
        // A line that also carries a wall of something else splits the face.
        let list = splits.remove(&fid).expect("key was just read");
        let (partial, others): (FaceSplits, FaceSplits) =
            list.into_iter().partition(|(curve, _, _)| match curve {
                ssi::IntersectionCurve::Line(l) => {
                    line_carries_one_of(l, outlines.iter().copied())
                        && !line_carries_one_of(l, rest.iter().copied())
                }
                _ => false,
            });
        splits.insert(fid, others);
        if !partial.is_empty() {
            taken.push((fid, partial));
        }
    }
    taken
}

/// Segments of a cut.
type Segments = Vec<(Point3, Point3)>;

/// Cut planar faces along the polylines `segments` form on them, one after
/// the other. Gives back the pieces, the segments that were cut along and
/// those that run through a piece and found no way across.
fn cut_along(
    solid: &mut BRepSolid,
    mut open: Vec<FaceId>,
    segments: &[(Point3, Point3)],
) -> (Vec<FaceId>, Segments, Segments) {
    let mut pieces = Vec::new();
    let mut done: Vec<(Point3, Point3)> = Vec::new();
    let mut missed: Vec<(Point3, Point3)> = Vec::new();
    while let Some(piece) = open.pop() {
        let clipped = clip_to_face(solid, piece, segments);
        let mut parts = None;

        for (rim, chain) in chains_across(solid, piece, &clipped) {
            let edges: Vec<_> = chain.windows(2).map(|w| (w[0], w[1])).collect();
            let faces = split::split_planar_face_along(solid, piece, rim, chain).sub_faces;
            if faces.len() > 1 {
                done.extend(edges);
                parts = Some(faces);
                break;
            }
        }
        if parts.is_none() {
            let holes = clear_of_boundary(solid, piece, simple_loops(&clipped).0);
            if let Some(outline) = holes.first() {
                done.extend(loop_edges(std::slice::from_ref(outline)));
                parts =
                    Some(split::split_planar_face_by_closed_loop(solid, piece, outline).sub_faces);
            }
        }
        if parts.is_none() {
            if let Some((hole, [one, other])) = ways_to_hole(solid, piece, &clipped) {
                let faces =
                    split::split_planar_face_through_hole(solid, piece, hole, [&one, &other])
                        .sub_faces;
                if faces.len() > 1 {
                    done.extend(edges_along(&one).chain(edges_along(&other)));
                    parts = Some(faces);
                }
            }
        }
        match parts {
            Some(faces) => open.extend(faces),
            None => {
                missed.extend(clipped);
                pieces.push(piece);
            }
        }
    }
    (pieces, done, missed)
}

/// Cut the faces that are flush with the other solid for a part only and run on
/// inside it, or the other way round. One verdict can't be right for both parts.
/// Whether any was cut.
///
/// A wall a hair wide ends at a flush face without cutting it. The larger of
/// two flush faces outside the other solid stays whole, see
/// [`FaceClassification::OnSameInner`], unless the other one's walls run
/// through it as well.
fn cut_half_flush_faces(
    op: BooleanOp,
    a: &mut BRepSolid,
    classes_a: &[(FaceId, FaceClassification)],
    b: &mut BRepSolid,
    classes_b: &[(FaceId, FaceClassification)],
) -> bool {
    let flats = (Flats::of(a), Flats::of(b));
    let half_flush = |solid: &BRepSolid,
                      ours: &Flats,
                      classes: &[(FaceId, FaceClassification)],
                      other: &BRepSolid,
                      theirs: &Flats| {
        let cuts = classes.iter().filter_map(|&(id, class)| {
            let whole = match class {
                FaceClassification::Outside => op == BooleanOp::Union,
                FaceClassification::Inside => op == BooleanOp::Intersection,
                _ => return None,
            };
            let (same, mut outline) = crate::flush::partly_covered(ours, id, theirs)?;
            let (origin, normal) = face_plane(solid, id)?;
            let through = walls_through(other, origin, normal);

            if whole && same && clip_to_face(solid, id, &through).is_empty() {
                return None;
            }
            outline.extend(through);
            Some((id, outline))
        });
        cuts.collect::<Vec<_>>()
    };
    let cuts = (
        half_flush(a, &flats.0, classes_a, b, &flats.1),
        half_flush(b, &flats.1, classes_b, a, &flats.0),
    );
    let mut any = false;
    for (solid, cuts) in [(a, cuts.0), (b, cuts.1)] {
        for (id, outline) in cuts {
            let (pieces, _) = cut_along_all(solid, id, &outline);
            any |= pieces.len() > 1;
        }
    }
    any
}

/// Cut the outlines taken by [`take_partial_sections`] out of the pieces the
/// other cuts left of their face. `before` are the solid's faces before any
/// cut. Gives back the pieces of the face with the cuts that found no outline.
fn imprint_partial_sections(
    solid: &mut BRepSolid,
    face_id: FaceId,
    surface_index: usize,
    before: &vcad_kernel_math::hash::HashSet<FaceId>,
    cuts: FaceSplits,
    other: &BRepSolid,
) -> Vec<(FaceId, FaceSplits)> {
    let mut open: Vec<FaceId> = solid
        .topology
        .faces
        .iter()
        .filter(|(fid, f)| {
            f.surface_index == surface_index && (*fid == face_id || !before.contains(fid))
        })
        .map(|(fid, _)| fid)
        .collect();
    open.sort();
    let Some((origin, normal)) = open.iter().find_map(|&f| face_plane(solid, f)) else {
        return Vec::new();
    };
    let mut segments = section_segments(other, origin, normal);
    segments.extend(uncut_wall_segments(other, origin, normal));
    segments.retain(|s| {
        cuts.iter().any(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Line(l) => line_carries_one_of(l, std::iter::once(*s)),
            _ => false,
        })
    });
    let (pieces, done, missed) = cut_along(solid, open, &segments);
    let left: FaceSplits = cuts
        .into_iter()
        .filter(|(curve, _, _)| match curve {
            ssi::IntersectionCurve::Line(l) => {
                !line_carries_one_of(l, done.iter().copied())
                    || line_carries_one_of(l, missed.iter().copied())
            }
            _ => true,
        })
        .collect();

    if left.is_empty() {
        return Vec::new();
    }
    pieces.into_iter().map(|f| (f, left.clone())).collect()
}

/// Move the faces whose cuts are a tool section out of `splits`.
fn take_section_outlines(
    solid: &BRepSolid,
    other: &BRepSolid,
    splits: &mut HashMap<FaceId, FaceSplits>,
) -> Vec<(FaceId, FaceSplits)> {
    let mut faces: Vec<FaceId> = splits
        .iter()
        .filter(|(fid, list)| {
            split::is_planar_face(solid, **fid)
                && (is_section_outline(list)
                    || is_crossing_walls(list)
                    || is_mixed_outline(solid, **fid, list, other)
                    || ends_on_section_outline(solid, **fid, list, other)
                    || is_interior_polygon_section(solid, **fid, list, other))
        })
        .map(|(fid, _)| *fid)
        .collect();
    faces.sort();
    faces
        .into_iter()
        .map(|fid| (fid, splits.remove(&fid).expect("key was just read")))
        .collect()
}

/// Closed loops of `other`'s wall edges lying in a plane, as vertex lists.
/// Empty when the edges there don't form simple loops.
fn section_loops(
    other: &BRepSolid,
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> Vec<Vec<Point3>> {
    chain_into_loops(&section_segments(other, origin, normal))
}

/// `other`'s wall edges lying in a plane.
fn section_segments(
    other: &BRepSolid,
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> Vec<(Point3, Point3)> {
    const TOL: f64 = 1e-6;
    let on_plane = |p: &Point3| (*p - origin).dot(normal).abs() < TOL;
    let mut segments = Vec::new();
    for (_, face) in &other.topology.faces {
        for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let verts: Vec<Point3> = other
                .topology
                .loop_half_edges(lp)
                .map(|he| other.topology.vertices[other.topology.half_edges[he].origin].point)
                .collect();
            if verts.len() < 2 || verts.iter().all(&on_plane) {
                continue;
            }
            for i in 0..verts.len() {
                let (p, q) = (verts[i], verts[(i + 1) % verts.len()]);
                if on_plane(&p) && on_plane(&q) {
                    segments.push((p, q));
                }
            }
        }
    }
    join_loose_ends(&mut segments);
    segments
}

/// Make one point of two loose ends a hair apart.
///
/// Where two walls that are all but in one plane meet, each has its own idea of
/// where their common edge passes through a third plane.
fn join_loose_ends(segments: &mut Segments) {
    const HAIR: f64 = 1e-5;
    let (position, neighbors) = vertex_graph(segments);
    let mut loose: Vec<_> = neighbors
        .iter()
        .filter(|(_, around)| around.len() == 1)
        .map(|(k, _)| (*k, position[k]))
        .collect();
    loose.sort_by_key(|(k, _)| *k);
    while let Some((_, p)) = loose.pop() {
        let Some(i) = loose.iter().position(|(_, q)| (p - *q).norm() < HAIR) else {
            continue;
        };
        let (_, q) = loose.remove(i);
        for end in segments.iter_mut().flat_map(|(r, s)| [r, s]) {
            if (*end - q).norm() < 1e-6 {
                *end = p;
            }
        }
    }
}

/// Where `other`'s flat walls run through a plane without having been split
/// at it.
fn uncut_wall_segments(
    other: &BRepSolid,
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> Vec<(Point3, Point3)> {
    let height = |p: &Point3| (*p - origin).dot(normal);
    let mut segments = Vec::new();
    for fid in other.topology.faces.keys() {
        let edges = face_boundary(other, fid);
        let (lo, hi) = edges
            .iter()
            .map(|(p, _)| height(p))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), h| {
                (lo.min(h), hi.max(h))
            });
        if lo > -1e-6 || hi < 1e-6 || !split::is_planar_face(other, fid) {
            continue;
        }
        if let [p, q] = plane_crossings(&edges, height)[..] {
            segments.push((p, q));
        }
    }
    segments
}

/// The surfaces of `other`'s curved walls that run through a plane without
/// having been split at it.
fn uncut_round_walls(
    other: &BRepSolid,
    origin: Point3,
    normal: vcad_kernel_math::Vec3,
) -> Vec<&dyn vcad_kernel_geom::Surface> {
    other
        .topology
        .faces
        .iter()
        .filter(|(fid, _)| !split::is_planar_face(other, *fid))
        .filter(|(fid, _)| {
            let edges = face_boundary(other, *fid);
            let side = |s: f64| {
                edges
                    .iter()
                    .any(|(p, _)| s * (*p - origin).dot(normal) > 1e-6)
            };
            side(1.0) && side(-1.0)
        })
        .map(|(_, face)| other.geometry.surfaces[face.surface_index].as_ref())
        .collect()
}

/// How far a point is off a cylinder or cone, zero for any other surface.
fn off_round_wall(surface: &dyn vcad_kernel_geom::Surface, p: &Point3) -> f64 {
    outside_round_wall(surface, p).abs()
}

/// [`off_round_wall`], negative inside.
fn outside_round_wall(surface: &dyn vcad_kernel_geom::Surface, p: &Point3) -> f64 {
    let any = surface.as_any();
    let (start, axis, radius, slope) =
        if let Some(c) = any.downcast_ref::<vcad_kernel_geom::CylinderSurface>() {
            (c.center, c.axis.into_inner(), c.radius, 0.0)
        } else if let Some(c) = any.downcast_ref::<vcad_kernel_geom::ConeSurface>() {
            (c.apex, c.axis.into_inner(), 0.0, c.half_angle.tan())
        } else {
            return 0.0;
        };
    let d = *p - start;
    let h = d.dot(axis);
    (d - axis * h).norm() - (radius + slope * h).abs()
}

/// Chain segments into closed vertex loops. Empty unless they form simple
/// loops, every vertex meeting exactly two distinct neighbours.
fn chain_into_loops(segments: &[(Point3, Point3)]) -> Vec<Vec<Point3>> {
    let (loops, all_simple) = simple_loops(segments);
    if all_simple {
        loops
    } else {
        Vec::new()
    }
}

/// The distinct ends of `segments`, and which of them are joined.
#[allow(clippy::type_complexity)]
fn vertex_graph(
    segments: &[(Point3, Point3)],
) -> (HashMap<[i64; 3], Point3>, HashMap<[i64; 3], Vec<[i64; 3]>>) {
    const TOL: f64 = 1e-6;
    type Key = [i64; 3];
    let key = |p: &Point3| -> Key {
        [
            (p.x / TOL).round() as i64,
            (p.y / TOL).round() as i64,
            (p.z / TOL).round() as i64,
        ]
    };
    let mut position: HashMap<Key, Point3> = HashMap::default();
    let mut neighbors: HashMap<Key, Vec<Key>> = HashMap::default();
    for (p, q) in segments {
        let (kp, kq) = (key(p), key(q));
        if kp == kq {
            continue;
        }
        position.insert(kp, *p);
        position.insert(kq, *q);
        let around_p = neighbors.entry(kp).or_default();
        if !around_p.contains(&kq) {
            around_p.push(kq);
        }
        let around_q = neighbors.entry(kq).or_default();
        if !around_q.contains(&kp) {
            around_q.push(kp);
        }
    }
    (position, neighbors)
}

/// The simple closed loops among `segments`, and whether that is all of them.
/// Whatever is connected to an open end or a branch is left out.
fn simple_loops(segments: &[(Point3, Point3)]) -> (Vec<Vec<Point3>>, bool) {
    let (position, neighbors) = vertex_graph(segments);
    let mut starts: Vec<[i64; 3]> = neighbors.keys().copied().collect();
    starts.sort();
    let mut visited = vcad_kernel_math::hash::HashSet::default();
    // Everything reachable from an open end or a branch.
    let mut spoiled: Vec<[i64; 3]> = starts
        .iter()
        .copied()
        .filter(|k| neighbors[k].len() != 2)
        .collect();
    let all_simple = spoiled.is_empty();
    while let Some(k) = spoiled.pop() {
        if visited.insert(k) {
            spoiled.extend(&neighbors[&k]);
        }
    }
    let mut loops = Vec::new();
    for start in starts {
        if visited.contains(&start) {
            continue;
        }
        let mut outline = Vec::new();
        let (mut prev, mut at) = (start, start);
        loop {
            visited.insert(at);
            outline.push(position[&at]);
            let n = &neighbors[&at];
            let next = if n[0] != prev { n[0] } else { n[1] };
            prev = at;
            at = next;
            if at == start {
                break;
            }
        }
        loops.push(outline);
    }
    (loops, all_simple)
}

/// Split curved walls crossing the planes where `other` takes a section
/// outline along their own rulings, removing those cuts from `splits`. The
/// circle splitter would give them a denser rim than their caps carry.
fn split_walls_at_outline_planes(
    solid: &mut BRepSolid,
    splits: &mut HashMap<FaceId, FaceSplits>,
    planes: &[(Point3, vcad_kernel_math::Vec3)],
) {
    let mut walls: Vec<FaceId> = splits
        .keys()
        .copied()
        .filter(|&fid| split::is_cylindrical_face(solid, fid))
        .collect();
    walls.sort();
    for wall in walls {
        let matched: Vec<(Point3, vcad_kernel_math::Vec3)> = splits[&wall]
            .iter()
            .filter_map(|(curve, _, _)| match curve {
                ssi::IntersectionCurve::Circle(c) => planes
                    .iter()
                    .find(|(origin, normal)| {
                        (c.center - origin).dot(normal).abs() < 1e-6
                            && c.normal.as_ref().cross(normal).norm() < 1e-6
                    })
                    .copied(),
                _ => None,
            })
            .collect();
        if matched.is_empty() || matched.len() != splits[&wall].len() {
            continue;
        }
        let mut pieces = vec![wall];
        let mut done = true;
        for (origin, normal) in matched {
            let mut next = Vec::new();
            for piece in pieces {
                match split::split_ruled_wall_at_plane(solid, piece, origin, normal) {
                    Some(parts) => next.extend(parts),
                    None => {
                        // A wall ending on the plane has no cut to make there.
                        let (lo, hi) = face_boundary(solid, piece)
                            .iter()
                            .map(|(p, _)| (*p - origin).dot(normal))
                            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), h| {
                                (lo.min(h), hi.max(h))
                            });
                        let ends_here = lo.abs() < 1e-6 || hi.abs() < 1e-6;
                        done = done && ends_here;
                        next.push(piece);
                    }
                }
            }
            pieces = next;
        }
        if done {
            splits.remove(&wall);
        }
    }
}

/// Cut the tool's real outline out of a planar face, using the tool's own
/// (already split) wall vertices so the two sides sew. False, leaving the
/// face alone, unless the outline accounts for every cut on the face.
fn imprint_section_outline(
    solid: &mut BRepSolid,
    face_id: FaceId,
    cuts: &FaceSplits,
    other: &BRepSolid,
) -> bool {
    let Some((origin, normal)) = face_plane(solid, face_id) else {
        return false;
    };
    let segments = section_segments(other, origin, normal);
    let mut loops = chain_into_loops(&segments);
    let whole = |l: &Vec<Point3>| l.iter().all(|p| trim::point_in_face(solid, face_id, p));

    let runs_out = is_crossing_walls(cuts) || is_mixed_outline(solid, face_id, cuts, other);
    if runs_out && (loops.is_empty() || !loops.iter().all(whole)) {
        let mut segments = segments;
        segments.extend(uncut_wall_segments(other, origin, normal));
        let uncut = uncut_round_walls(other, origin, normal);
        return imprint_outline_running_out(solid, face_id, cuts, &segments, &uncut);
    }
    loops.retain(whole);
    if loops.is_empty() {
        return false;
    }
    let covered = cuts.iter().all(|(curve, _, _)| match curve {
        ssi::IntersectionCurve::Line(l) => line_runs_along(l, &loops),
        ssi::IntersectionCurve::Circle(c) => runs_along_circle(c, loops.iter().flatten()),
        _ => false,
    });
    if !covered {
        return false;
    }
    let mut remaining = vec![face_id];
    for outline in &loops {
        let target = remaining
            .iter()
            .copied()
            .find(|&f| outline.iter().all(|p| trim::point_in_face(solid, f, p)));
        let Some(target) = target else {
            continue;
        };
        let result = split::split_planar_face_by_closed_loop(solid, target, outline);
        remaining.retain(|&f| f != target);
        remaining.extend(result.sub_faces);
    }
    true
}

/// Whether the cuts on a round wall come from the many small facets of a
/// curved tool. Each is the whole ellipse its facet's plane makes, so one by
/// one they would shatter the wall.
fn is_faceted_section(cuts: &FaceSplits) -> bool {
    const FACETS: usize = 24;
    let facets = if ALONG_OUTLINES.with(std::cell::Cell::get) {
        FEW_FACETS
    } else {
        FACETS + 1
    };
    sampled_cuts(cuts) >= facets
}

/// The fewest facets whose outline is looked for on a second try.
const FEW_FACETS: usize = 3;

fn sampled_cuts(cuts: &FaceSplits) -> usize {
    cuts.iter()
        .filter(|(curve, _, _)| matches!(curve, ssi::IntersectionCurve::Sampled(_)))
        .count()
}

/// More facets than the 32 sides of an ordinary round tool. Cutting the wall one
/// facet after the other then runs away.
fn is_finely_faceted_section(cuts: &FaceSplits) -> bool {
    sampled_cuts(cuts) > 32
}

/// Whether one of the cuts on a round wall is a stretch of a cone's section that
/// ends where the cone does.
fn is_open_cone_section(cuts: &FaceSplits, other: &BRepSolid) -> bool {
    let cones: Vec<_> = other
        .geometry
        .surfaces
        .iter()
        .filter_map(|s| s.as_any().downcast_ref::<vcad_kernel_geom::ConeSurface>())
        .collect();
    let on = |cone: &vcad_kernel_geom::ConeSurface, p: &Point3| {
        let (v, axis) = (*p - cone.apex, cone.axis.into_inner());
        let up = v.dot(axis);
        ((v - axis * up).norm() - up * cone.half_angle.tan()).abs() < 1e-6
    };
    cuts.iter().any(|(curve, _, _)| {
        let ssi::IntersectionCurve::Sampled(points) = curve else {
            return false;
        };
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return false;
        };
        (*first - *last).norm() > 1e-9
            && cones.iter().any(|cone| {
                [first, &points[points.len() / 2], last]
                    .iter()
                    .all(|p| on(cone, p))
            })
    })
}

/// Move the round walls whose cuts have to be made along the tool's real
/// outline out of `splits`: those two overlapping round tools pass through,
/// those a finely faceted one does, and those a cone does with its rim.
fn take_crossing_ovals(
    solid: &BRepSolid,
    other: &BRepSolid,
    splits: &mut HashMap<FaceId, FaceSplits>,
) -> Vec<(FaceId, FaceSplits)> {
    let mut faces: Vec<FaceId> = splits
        .iter()
        .filter(|(fid, cuts)| {
            crate::cyl_band::has_crossing_ovals(solid, **fid, cuts)
                || (split::is_cylindrical_face(solid, **fid)
                    && (is_faceted_section(cuts) || is_open_cone_section(cuts, other)))
        })
        .map(|(fid, _)| *fid)
        .collect();
    faces.sort();
    faces
        .into_iter()
        .map(|fid| (fid, splits.remove(&fid).expect("key was just read")))
        .collect()
}

/// Whether a round wall is crossed by several facets that are cut into it one
/// by one.
fn meets_few_facets(solid: &BRepSolid, splits: &HashMap<FaceId, FaceSplits>) -> bool {
    splits.iter().any(|(&fid, cuts)| {
        split::is_cylindrical_face(solid, fid)
            && sampled_cuts(cuts) >= FEW_FACETS
            && !is_faceted_section(cuts)
    })
}

/// Move the corners a tool's flat facets have on a round wall onto it.
///
/// A facet's cut is stored as short chords, and its corner is where the edge to
/// the next facet crosses one of them: off the wall by up to the rise of a
/// chord. The corner slides along that edge.
fn settle_facet_corners(tool: &mut BRepSolid, wall: &dyn vcad_kernel_geom::Surface) {
    use vcad_kernel_topo::VertexId;
    /// The rise of a chord.
    const RISE: f64 = 2e-3;
    let topo = &tool.topology;
    let off = |v: VertexId| off_round_wall(wall, &topo.vertices[v].point);
    let near: vcad_kernel_math::hash::HashSet<VertexId> = topo
        .vertices
        .keys()
        .filter(|&v| (1e-6..RISE).contains(&off(v)))
        .collect();
    if near.is_empty() {
        gather_twins(tool, wall);
        return;
    }
    // The ends of the edges leaving the wall there, and the corners with a
    // face that is not flat.
    let mut away: HashMap<VertexId, Vec<Point3>> = HashMap::default();
    let mut curved = vcad_kernel_math::hash::HashSet::default();
    // Where another cut has already put the exact corner right beside it.
    let mut beside: HashMap<VertexId, Point3> = HashMap::default();
    for (fid, face) in &topo.faces {
        let flat = split::is_planar_face(tool, fid);
        for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for he in topo.loop_half_edges(lp) {
                let (v, next) = (topo.half_edges[he].origin, topo.half_edge_dest(he));
                for (at, end) in [(v, next), (next, v)] {
                    if !near.contains(&at) {
                        continue;
                    }
                    if !flat {
                        curved.insert(at);
                    }
                    if off(end) >= RISE {
                        away.entry(at).or_default().push(topo.vertices[end].point);
                    }
                    let (p, q) = (topo.vertices[at].point, topo.vertices[end].point);
                    if off(end) < 1e-6 && (q - p).norm() < 1.5 * RISE {
                        beside.insert(at, q);
                    }
                }
            }
        }
    }
    let mut moves: Vec<(VertexId, Point3)> = Vec::new();
    // A corner that can't slide belongs to the exact one right next to it, if
    // there is one, though no edge joins the two.
    let on_wall: Vec<Point3> = topo
        .vertices
        .iter()
        .filter(|(_, v)| off_round_wall(wall, &v.point) < 1e-6)
        .map(|(_, v)| v.point)
        .collect();
    let next_to = |p: &Point3| {
        on_wall
            .iter()
            .map(|q| ((*q - *p).norm(), *q))
            .filter(|(d, _)| *d < 1.5 * RISE)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, q)| q)
    };
    for &v in near.iter().filter(|v| !away.contains_key(v)) {
        moves.extend(next_to(&topo.vertices[v].point).map(|q| (v, q)));
    }
    for (v, ends) in away {
        if beside.contains_key(&v) {
            continue;
        }
        let start = topo.vertices[v].point;
        let along = (ends[0] - start).normalize();
        let one_edge = ends
            .iter()
            .all(|e| (e - start).normalize().cross(along).norm() < 1e-4);

        if curved.contains(&v) || !one_edge {
            moves.extend(next_to(&start).map(|q| (v, q)));
            continue;
        }
        let miss = |t: f64| outside_round_wall(wall, &(start + along * t));
        // Along the edge the distance is all but straight this close by.
        let slope = (miss(1e-4) - miss(-1e-4)) / 2e-4;
        if slope.abs() < 0.05 {
            moves.extend(next_to(&start).map(|q| (v, q)));
            continue;
        }
        let mut t = 0.0;
        for _ in 0..30 {
            t -= miss(t) / slope;
        }
        if miss(t).abs() < 1e-9 {
            moves.push((v, start + along * t));
        }
    }
    for (v, p) in moves.into_iter().chain(beside) {
        tool.topology.vertices[v].point = p;
    }
    gather_twins(tool, wall);
}

/// Move a tool's corners that sit on a round wall a hair off one of its ends
/// onto that end. A cut that runs out right beside a corner ends in the corner,
/// so the outline would reach past the wall by that much.
fn settle_on_rims(tool: &mut BRepSolid, solid: &BRepSolid, face_id: FaceId) {
    const HAIR: f64 = 1e-3;
    let surface = &solid.geometry.surfaces[solid.topology.faces[face_id].surface_index];
    let Some(wall) = surface
        .as_any()
        .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
    else {
        return;
    };
    let axis = *wall.axis.as_ref();
    let height = |p: &Point3| (*p - wall.center).dot(axis);
    let (low, high) = face_boundary(solid, face_id)
        .iter()
        .map(|(p, _)| height(p))
        .fold((f64::MAX, f64::MIN), |(lo, hi), h| (lo.min(h), hi.max(h)));
    for (_, v) in &mut tool.topology.vertices {
        if off_round_wall(surface.as_ref(), &v.point) > 1e-6 {
            continue;
        }
        for end in [low, high] {
            let off = end - height(&v.point);
            // Rounding apart is there already: its neighbours have it like this.
            if (1e-9..HAIR).contains(&off.abs()) {
                v.point += axis * off;
            }
        }
    }
}

/// Give a tool a corner where an edge of its on a round wall crosses a seam: the
/// line between two pieces of that same wall.
///
/// No face of the solid runs along a seam, so nothing has cut the tool there. The
/// two pieces are cut one by one, and each cut ends at the seam.
fn corners_on_seams(tool: &mut BRepSolid, solid: &BRepSolid, face_id: FaceId) {
    let surface = &solid.geometry.surfaces[solid.topology.faces[face_id].surface_index];
    let Some(wall) = surface
        .as_any()
        .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
    else {
        return;
    };
    let on_wall = |p: &Point3| off_round_wall(wall, p) < 1e-6;
    let next_pieces: Segments = solid
        .topology
        .faces
        .keys()
        .filter(|&f| f != face_id && split::is_cylindrical_face(solid, f))
        .map(|f| face_boundary(solid, f))
        .filter(|edges| edges.iter().all(|(p, _)| on_wall(p)))
        .flatten()
        .collect();
    let same = |p: &Point3, q: &Point3| (*p - *q).norm() < 1e-6;
    // One side can have corners the other lacks, off its chord by the rise.
    let seams: Segments = face_boundary(solid, face_id)
        .into_iter()
        .filter(|(p, q)| {
            next_pieces.iter().any(|(r, s)| {
                [*p, *p + 0.5 * (*q - *p), *q]
                    .iter()
                    .all(|p| point_to_segment(p, r, s) < 2e-3)
                    || [*r, *r + 0.5 * (*s - *r), *s]
                        .iter()
                        .all(|r| point_to_segment(r, p, q) < 2e-3)
            })
        })
        .collect();
    if seams.is_empty() {
        return;
    }
    let (axis, x) = (*wall.axis.as_ref(), *wall.ref_dir.as_ref());
    let y = axis.cross(x);
    // Unrolled, going round from `from` the short way.
    let unrolled = |p: &Point3, from: f64| {
        use std::f64::consts::{PI, TAU};
        let d = *p - wall.center;
        let angle = d.dot(y).atan2(d.dot(x));
        let turn = (angle - from + PI).rem_euclid(TAU) - PI;
        (turn * wall.radius, d.dot(axis))
    };
    let crossing = |p: &Point3, q: &Point3, normal: &vcad_kernel_math::Vec3| {
        let d = *p - wall.center;
        let from = d.dot(y).atan2(d.dot(x));
        let (a, b) = (unrolled(p, from), unrolled(q, from));
        let along = (b.0 - a.0, b.1 - a.1);
        let length = along.0.hypot(along.1);
        seams.iter().find_map(|(r, s)| {
            let (r, s) = (unrolled(r, from), unrolled(s, from));
            let seam = (s.0 - r.0, s.1 - r.1);
            let across = along.0 * seam.1 - along.1 * seam.0;
            if across.abs() < 1e-9 * length * seam.0.hypot(seam.1) {
                return None;
            }
            let to = (r.0 - a.0, r.1 - a.1);
            let t = (to.0 * seam.1 - to.1 * seam.0) / across;
            let u = (to.0 * along.1 - to.1 * along.0) / across;
            let margin = 1e-5 / length;
            if !(margin..=1.0 - margin).contains(&t) || !(0.0..=1.0).contains(&u) {
                return None;
            }
            // Onto the wall and the plane of the facet.
            let mut at = *p + t * (*q - *p);
            for _ in 0..8 {
                at = at - (at - *p).dot(*normal) * *normal;
                let d = at - wall.center;
                let height = d.dot(axis);
                let out = d - height * axis;
                at = wall.center + height * axis + (wall.radius / out.norm()) * out;
            }
            Some(at)
        })
    };
    let mut corners: Vec<(Point3, Point3, Point3)> = Vec::new();
    for (fid, _) in &tool.topology.faces {
        let Some((_, normal)) = face_plane(tool, fid) else {
            continue;
        };
        for (p, q) in face_boundary(tool, fid) {
            let known = |c: &(Point3, Point3, Point3)| {
                same(&c.0, &p) && same(&c.1, &q) || same(&c.0, &q) && same(&c.1, &p)
            };
            if on_wall(&p) && on_wall(&q) && !same(&p, &q) && !corners.iter().any(known) {
                let middle = p + 0.5 * (q - p);
                if off_round_wall(wall, &middle) < 5e-3 {
                    corners.extend(crossing(&p, &q, &normal).map(|at| (p, q, at)));
                }
            }
        }
    }
    for (p, q, at) in corners {
        crate::repair::add_corner(&mut tool.topology, &p, &q, at);
    }
}

/// Put corners on a round wall that are a rounding error apart in one place,
/// and corners one above the other on one upright line. An outline through them
/// would double back otherwise.
fn gather_twins(tool: &mut BRepSolid, wall: &dyn vcad_kernel_geom::Surface) {
    const TWINS: f64 = 5e-6;
    let mut on_wall: Vec<_> = tool
        .topology
        .vertices
        .iter()
        .filter(|(_, v)| off_round_wall(wall, &v.point) < 1e-6)
        .map(|(id, v)| (id, v.point))
        .collect();
    let mut gather = |along: vcad_kernel_math::Vec3| {
        let flat = |p: &Point3| {
            let d = *p - Point3::origin();
            d - along * d.dot(along)
        };
        on_wall.sort_by(|a, b| flat(&a.1).x.total_cmp(&flat(&b.1).x));
        for i in 0..on_wall.len() {
            let p = on_wall[i].1;
            let near = on_wall[..i]
                .iter()
                .rev()
                .take_while(|(_, q)| flat(&p).x - flat(q).x < TWINS)
                .find(|(_, q)| (flat(&p) - flat(q)).norm() < TWINS);
            if let Some((_, q)) = near {
                on_wall[i].1 = p + (flat(q) - flat(&p));
            }
        }
    };
    if let Some(c) = wall
        .as_any()
        .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
    {
        gather(*c.axis.as_ref());
    }
    gather(vcad_kernel_math::Vec3::new(0.0, 0.0, 0.0));
    for (v, p) in on_wall {
        tool.topology.vertices[v].point = p;
    }
}

/// The outlines of a tool on a round wall that run out over the wall's ends,
/// closed along those ends.
///
/// Every open end has to lie on one of the wall's two ends. Going round such an
/// end, the tool covers every other stretch between them. Which stretches is
/// free as long as both ends of the wall agree: the outlines of what is left cut
/// the wall in the same places. All choices are returned, shortest first.
fn outlines_over_rims(
    solid: &BRepSolid,
    face_id: FaceId,
    edges: &[(Point3, Point3)],
) -> Option<Vec<Vec<Vec<Point3>>>> {
    use std::f64::consts::TAU;
    let surface = &solid.geometry.surfaces[solid.topology.faces[face_id].surface_index];
    let wall = surface
        .as_any()
        .downcast_ref::<vcad_kernel_geom::CylinderSurface>()?;
    let axis = *wall.axis.as_ref();
    let x = *wall.ref_dir.as_ref();
    let y = axis.cross(x);
    let place = |p: &Point3| {
        let d = *p - wall.center;
        (d.dot(axis), d.dot(y).atan2(d.dot(x)))
    };
    let (position, neighbors) = vertex_graph(edges);
    if neighbors.values().any(|n| n.len() > 2) {
        return None;
    }
    let boundary = face_boundary(solid, face_id);
    let heights = || boundary.iter().map(|(p, _)| place(p).0);
    let ends = [
        heights().fold(f64::INFINITY, f64::min),
        heights().fold(f64::NEG_INFINITY, f64::max),
    ];
    // Where the outlines run out, going round each end of the wall.
    let mut out: [Vec<([i64; 3], f64)>; 2] = Default::default();
    for (k, _) in neighbors.iter().filter(|(_, n)| n.len() == 1) {
        let (height, angle) = place(&position[k]);
        let end = ends.iter().position(|e| (height - e).abs() < 1e-6)?;
        out[end].push((*k, angle));
    }
    if out.iter().all(Vec::is_empty) || out.iter().any(|o| o.len() % 2 == 1) {
        return None;
    }
    for o in &mut out {
        o.sort_by(|a, b| a.1.total_cmp(&b.1));
    }
    let across = |start: [i64; 3]| {
        let (mut before, mut at) = (start, start);
        while let Some(next) = neighbors[&at].iter().find(|n| **n != before) {
            (before, at) = (at, *next);
        }
        at
    };
    // An outline from one end of the wall to the other has the tool on the same
    // side at both.
    let linked = out[0].iter().enumerate().find_map(|(i, (k, _))| {
        let far = across(*k);
        Some((i + out[1].iter().position(|(q, _)| *q == far)?) % 2)
    });
    let rims = ends.map(|end| {
        let mut rim: Vec<(f64, Point3)> = boundary
            .iter()
            .map(|(p, _)| (place(p), *p))
            .filter(|((height, _), _)| (height - end).abs() < 1e-6)
            .map(|((_, angle), p)| (angle, p))
            .collect();
        rim.sort_by(|a, b| a.0.total_cmp(&b.0));
        rim
    });
    // The stretches from every other open end to the next, and their length.
    let stretches = |end: usize, first: usize| -> Option<(f64, Segments)> {
        let (o, rim) = (&out[end], &rims[end]);
        let widest = TAU / rim.len().max(3) as f64 * 1.5;
        let mut total = 0.0;
        let mut path = Segments::new();
        for i in (first..o.len()).step_by(2) {
            let ((from, a), (to, b)) = (o[i], o[(i + 1) % o.len()]);
            let length = (b - a).rem_euclid(TAU);
            total += length;
            let mut points: Vec<(f64, Point3)> = rim
                .iter()
                .map(|(angle, p)| ((angle - a).rem_euclid(TAU), *p))
                .filter(|(t, _)| *t > 1e-7 && *t < length - 1e-7)
                .collect();
            points.push((0.0, position[&from]));
            points.push((length, position[&to]));
            points.sort_by(|p, q| p.0.total_cmp(&q.0));
            // The wall may not go all the way round.
            if points.windows(2).any(|w| w[1].0 - w[0].0 > widest) {
                return None;
            }
            path.extend(points.windows(2).map(|w| (w[0].1, w[1].1)));
        }
        Some((total, path))
    };
    let choices: Vec<(usize, usize)> = match linked {
        Some(shift) => vec![(0, shift), (1, 1 - shift)],
        None => vec![(0, 0), (0, 1), (1, 0), (1, 1)],
    };
    let mut paths: Vec<(f64, Segments)> = choices
        .into_iter()
        .filter_map(|(low, high)| {
            let (a, mut path) = stretches(0, low)?;
            let (b, more) = stretches(1, high)?;
            path.extend(more);
            Some((a + b, path))
        })
        .collect();
    paths.sort_by(|a, b| a.0.total_cmp(&b.0));
    let closed = |path: Segments| {
        let all: Segments = edges.iter().copied().chain(path).collect();
        chain_into_loops(&all)
    };
    let all = paths.into_iter().map(|(_, path)| closed(path));
    Some(all.filter(|loops| !loops.is_empty()).collect())
}

/// Cut the tool's real outline out of a round wall, using the tool's own
/// (already split) vertices. False, leaving the solid alone, unless its edges
/// on the wall form closed outlines that can all be cut and account for every
/// cut.
fn imprint_on_round_wall(
    solid: &mut BRepSolid,
    face_id: FaceId,
    cuts: &FaceSplits,
    other: &BRepSolid,
) -> bool {
    let edges = edges_on_round_wall(solid, face_id, other);
    let loops = chain_into_loops(&edges);
    let choices = if !loops.is_empty() {
        vec![loops]
    } else if is_faceted_section(cuts) {
        outlines_over_rims(solid, face_id, &edges).unwrap_or_default()
    } else {
        Vec::new()
    };
    let before = solid.clone();
    if choices.is_empty() {
        let done = (is_faceted_section(cuts) || is_open_cone_section(cuts, other))
            && cut_patch_along_outlines(solid, face_id, &edges);
        if !done {
            *solid = before;
        }
        return done;
    }
    if !cuts_have_edges(solid, face_id, cuts, &edges, other) {
        return false;
    }
    choices.iter().any(|loops| {
        let done = cut_outlines_out_of_wall(solid, vec![face_id], loops);
        if !done {
            *solid = before.clone();
        }
        done
    })
}

/// Cut a piece of a round wall along the outlines of a tool that run across it,
/// from one point of its edge to another, and along the closed ones within it.
/// False, with the solid half cut, if an outline ends anywhere else.
fn cut_patch_along_outlines(
    solid: &mut BRepSolid,
    face_id: FaceId,
    edges: &[(Point3, Point3)],
) -> bool {
    /// How far a corner on the wall can be from the chords its edge is stored
    /// as.
    const RISE: f64 = 2e-3;
    let surface = solid.topology.faces[face_id].surface_index;
    let wall = solid.geometry.surfaces[surface].clone_box();
    let middle = |p: &Point3, q: &Point3| {
        let between = *p + 0.5 * (*q - *p);
        wall.evaluate(trim::project_point_to_uv(wall.as_ref(), &between))
    };
    let boundary = face_boundary(solid, face_id);
    let on_edge = |p: &Point3| {
        boundary
            .iter()
            .any(|(r, s)| point_to_segment(p, r, s) < RISE)
    };
    let probe = trim::FaceProbe::new(solid, face_id);
    let inside: Segments = edges
        .iter()
        .filter(|(p, q)| {
            let m = middle(p, q);
            probe.contains(&m) && ![*p, *q, m].iter().all(on_edge)
        })
        .copied()
        .collect();
    if inside.is_empty() {
        // The tool passes this piece by, unless one of its corners is in it.
        return !edges.iter().any(|(p, q)| {
            let within = |p: &Point3| !on_edge(p) && probe.contains(p);
            within(p) || within(q)
        });
    }
    let (position, neighbors) = vertex_graph(&inside);
    if neighbors.values().any(|n| n.len() > 2) {
        return false;
    }
    let mut ends: Vec<[i64; 3]> = neighbors
        .iter()
        .filter(|(_, n)| n.len() == 1)
        .map(|(k, _)| *k)
        .collect();
    ends.sort();
    let mut pieces = vec![face_id];
    let mut reached = vcad_kernel_math::hash::HashSet::default();
    for start in ends {
        if reached.contains(&start) {
            continue;
        }
        let mut chain = vec![start];
        while let Some(&next) = neighbors[&chain[chain.len() - 1]]
            .iter()
            .find(|n| chain.len() < 2 || **n != chain[chain.len() - 2])
        {
            chain.push(next);
        }
        reached.insert(chain[chain.len() - 1]);
        let chain: Vec<Point3> = chain.iter().map(|k| position[k]).collect();
        let (from, to) = (chain[0], chain[chain.len() - 1]);
        if !on_edge(&from) || !on_edge(&to) {
            return false;
        }
        let m = chain.len() / 2;
        let m = middle(&chain[m - 1], &chain[m]);
        let Some(at) = pieces
            .iter()
            .position(|&piece| trim::point_in_face(solid, piece, &m))
        else {
            return false;
        };
        let curve = ssi::IntersectionCurve::Sampled(chain);
        let cut = split::split_face_by_curve(solid, pieces[at], &curve, &from, &to);
        if cut.sub_faces.len() < 2 {
            return false;
        }
        pieces.splice(at..=at, cut.sub_faces);
    }
    let mut closed: Vec<Vec<Vec<Point3>>> = vec![Vec::new(); pieces.len()];
    for outline in simple_loops(&inside).0 {
        let m = middle(&outline[0], &outline[1]);
        let at = |&piece: &FaceId| trim::point_in_face(solid, piece, &m);
        match pieces.iter().position(at) {
            Some(at) => closed[at].push(outline),
            None => return false,
        }
    }
    pieces
        .into_iter()
        .zip(closed)
        .all(|(piece, outlines)| cut_outlines_out_of_wall(solid, vec![piece], &outlines))
}

/// The surfaces of the conical faces a curve is cut into, one curve after the
/// other.
fn cut_cones(solid: &BRepSolid, splits: &HashMap<FaceId, FaceSplits>) -> Vec<usize> {
    let mut surfaces: Vec<usize> = splits
        .iter()
        .filter(|(&fid, cuts)| split::is_conical_face(solid, fid) && sampled_cuts(cuts) > 0)
        .map(|(&fid, _)| solid.topology.faces[fid].surface_index)
        .collect();
    surfaces.sort_unstable();
    surfaces.dedup();
    surfaces
}

/// Cut the pieces of cones that a tool's outline still runs across.
///
/// A piece that ends along a slanted line is no band between two rims, and an
/// outline running out over that line does not split it. By now the tool has its
/// corners there, and so have the faces next to the piece.
fn finish_cone_pieces(solid: &mut BRepSolid, surfaces: &[usize], other: &BRepSolid) {
    if surfaces.is_empty() {
        return;
    }
    let pieces: Vec<FaceId> = solid
        .topology
        .faces
        .iter()
        .filter(|(_, face)| surfaces.contains(&face.surface_index))
        .map(|(fid, _)| fid)
        .collect();
    for piece in pieces {
        if crate::cyl_band::FullWrap::of(solid, piece).is_some() {
            continue;
        }
        let edges = edges_on_round_wall(solid, piece, other);
        if edges.is_empty() {
            continue;
        }
        let before = solid.clone();
        if !cut_patch_along_outlines(solid, piece, &edges) {
            *solid = before;
        }
    }
}

/// Whether the tool has edges wherever its faces cross a round wall. It has
/// none yet where one of its round walls, still to be cut, does.
fn cuts_have_edges(
    solid: &BRepSolid,
    face_id: FaceId,
    cuts: &FaceSplits,
    edges: &Segments,
    other: &BRepSolid,
) -> bool {
    /// Points looked at on one cut.
    const PROBES: usize = 32;
    if is_faceted_section(cuts) {
        return true;
    }
    let walls: Vec<FaceId> = other
        .topology
        .faces
        .keys()
        .filter(|&f| split::is_cylindrical_face(other, f))
        .collect();
    let on_a_wall = |p: &Point3| {
        walls.iter().any(|&f| {
            let surface = other.topology.faces[f].surface_index;
            off_round_wall(other.geometry.surfaces[surface].as_ref(), p) < 1e-4
                && trim::point_in_face(other, f, p)
        })
    };
    cuts.iter().all(|(curve, _, _)| {
        let ssi::IntersectionCurve::Sampled(points) = curve else {
            return true;
        };
        points.iter().step_by(points.len() / PROBES + 1).all(|p| {
            edges.iter().any(|(r, s)| point_to_segment(p, r, s) < 5e-3)
                || !trim::point_in_face(solid, face_id, p)
                || !on_a_wall(p)
        })
    })
}

/// Cut a round wall that meets both a finely faceted part of the tool and a
/// plain one: first the closed outlines of the faceted part, then the pieces
/// along the straight lines and circles of the plain one. False, leaving the
/// solid alone, if the two run into each other.
#[allow(clippy::too_many_arguments)]
fn imprint_faceted_beside_plain(
    solid: &mut BRepSolid,
    face_id: FaceId,
    cuts: &FaceSplits,
    other: &BRepSolid,
    segments: u32,
    solid_name: &str,
    sphere_unsound: &mut bool,
) -> bool {
    if !is_faceted_section(cuts) {
        return false;
    }
    let wall = solid.topology.faces[face_id].surface_index;
    let edges = edges_on_round_wall(solid, face_id, other);
    if edges.is_empty() {
        return false;
    }
    let (loops, _) = simple_loops(&edges);
    let in_loop = |p: &Point3| loops.iter().flatten().any(|q| (*p - *q).norm() < 1e-6);
    let open: Segments = edges
        .into_iter()
        .filter(|(p, q)| !in_loop(p) || !in_loop(q))
        .collect();
    let near_line = |l: &vcad_kernel_geom::Line3d, p: &Point3| {
        (*p - l.origin).cross(l.direction.normalize()).norm() < 1e-4
    };
    let on_curve = |curve: &ssi::IntersectionCurve, p: &Point3| match curve {
        ssi::IntersectionCurve::Line(l) => near_line(l, p),
        ssi::IntersectionCurve::TwoLines(l, m) => near_line(l, p) || near_line(m, p),
        ssi::IntersectionCurve::Circle(c) => (*p - c.center).dot(c.normal.as_ref()).abs() < 1e-4,
        // Off by up to the rise of a chord.
        ssi::IntersectionCurve::Sampled(points) => {
            edges_along(points).any(|(r, s)| point_to_segment(p, &r, &s) < 2e-3)
        }
        _ => false,
    };
    let carries = |curve: &ssi::IntersectionCurve, (p, q): &(Point3, Point3)| {
        on_curve(curve, p) && on_curve(curve, q) && on_curve(curve, &(*p + 0.5 * (*q - *p)))
    };
    let mut plain = FaceSplits::new();
    for cut in cuts {
        let sampled = matches!(cut.0, ssi::IntersectionCurve::Sampled(_));
        if !sampled || open.iter().any(|e| carries(&cut.0, e)) {
            plain.push(cut.clone());
            if sampled && is_faceted_section(&plain) {
                return false;
            }
        }
    }
    if plain.is_empty() {
        return false;
    }
    if !open
        .iter()
        .all(|e| plain.iter().any(|(curve, _, _)| carries(curve, e)))
    {
        return false;
    }
    let before = solid.clone();
    if !cut_outlines_out_of_wall(solid, vec![face_id], &loops) {
        *solid = before;
        return false;
    }
    let pieces = HashMap::from_iter(
        solid
            .topology
            .faces
            .iter()
            .filter(|(fid, face)| {
                face.surface_index == wall
                    && (*fid == face_id || !before.topology.faces.contains_key(*fid))
            })
            .map(|(fid, _)| (fid, plain.clone())),
    );

    apply_splits_to_solid(solid, pieces, segments, solid_name, other, sphere_unsound);
    true
}

/// The edges of `other` that run along a round wall, leaving out faces lying
/// on it whole and edges beyond the wall's ends.
fn edges_on_round_wall(solid: &BRepSolid, face_id: FaceId, other: &BRepSolid) -> Segments {
    let surface = solid.geometry.surfaces[solid.topology.faces[face_id].surface_index].as_ref();
    let axis = surface
        .as_any()
        .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
        .map(|c| (c.center, *c.axis.as_ref()));
    let height = |p: &Point3| axis.map_or(0.0, |(center, axis)| (*p - center).dot(axis));
    let (low, high) = face_boundary(solid, face_id)
        .iter()
        .map(|(p, _)| height(p))
        .fold((f64::MAX, f64::MIN), |(lo, hi), h| (lo.min(h), hi.max(h)));
    let beyond = |p: &Point3, q: &Point3| {
        let (a, b) = (height(p), height(q));
        a.max(b) < low + 1e-6 && a.min(b) < low - 1e-6
            || a.min(b) > high - 1e-6 && a.max(b) > high + 1e-6
    };
    let on = |p: &Point3| off_round_wall(surface, p) < 1e-6;
    // A straight edge can also just start and end on the wall.
    let along = |p: &Point3, q: &Point3| off_round_wall(surface, &(*p + 0.5 * (*q - *p))) < 5e-3;
    other
        .topology
        .faces
        .keys()
        .flat_map(|fid| {
            let edges = face_boundary(other, fid);
            if edges.iter().all(|(p, _)| on(p)) {
                return Vec::new();
            }
            edges
        })
        .filter(|(p, q)| on(p) && on(q) && along(p, q) && !beyond(p, q))
        .collect()
}

/// Cut closed outlines out of the pieces of a round wall. False, with the solid
/// half cut, if one can't be.
fn cut_outlines_out_of_wall(
    solid: &mut BRepSolid,
    mut pieces: Vec<FaceId>,
    loops: &[Vec<Point3>],
) -> bool {
    for outline in loops {
        // One that runs all the way round the wall cuts it in two.
        let around: Vec<Point3> = outline.iter().chain(outline.first()).copied().collect();
        let mut next = Vec::new();
        for piece in pieces {
            let cut =
                crate::cyl_band::split_cylindrical_face_by_stepped_ring(solid, piece, &around)
                    .or_else(|| {
                        // A height for every angle: an upright edge has two.
                        if crate::cyl_band::has_upright_edge(solid, piece, &around) {
                            return None;
                        }
                        crate::cyl_band::split_cylindrical_face_by_sampled(solid, piece, &around)
                    })
                    .or_else(|| {
                        crate::cyl_band::split_cylindrical_face_by_outline(solid, piece, outline)
                    });
            match cut {
                Some(result) => next.extend(result.sub_faces),
                None => {
                    return false;
                }
            }
        }
        pieces = next;
    }
    true
}

/// Whether at least three of `points` lie on a circle.
fn runs_along_circle<'a>(
    circle: &vcad_kernel_geom::Circle3d,
    points: impl Iterator<Item = &'a Point3>,
) -> bool {
    points
        .filter(|p| ((**p - circle.center).norm() - circle.radius).abs() < 1e-4)
        .take(3)
        .count()
        == 3
}

/// Cut a planar face along the part of the tool's outline that runs over it.
/// The outline crosses the face's edge, and beyond it the tool's walls need
/// not have been split. False, leaving the face alone, if a stretch on the
/// face ends in the middle of it.
fn imprint_outline_running_out(
    solid: &mut BRepSolid,
    face_id: FaceId,
    cuts: &FaceSplits,
    segments: &[(Point3, Point3)],
    uncut: &[&dyn vcad_kernel_geom::Surface],
) -> bool {
    // A round wall that ends short of the plane has no outline on it.
    let absent = |c: &vcad_kernel_geom::Circle3d| {
        let on_circle = c.center + c.radius * c.x_dir.into_inner();
        uncut.iter().all(|s| off_round_wall(*s, &on_circle) > 1e-4)
    };
    let covered = cuts.iter().all(|(curve, _, _)| match curve {
        ssi::IntersectionCurve::Line(l) => line_carries_one_of(l, segments.iter().copied()),
        ssi::IntersectionCurve::Circle(c) => {
            runs_along_circle(c, segments.iter().map(|(p, _)| p)) || absent(c)
        }
        _ => false,
    });

    if !covered {
        return false;
    }
    let before = solid.clone();
    let (_, _, missed) = cut_along(solid, vec![face_id], segments);

    if missed.is_empty() {
        return true;
    }
    // Outlines crossing each other on the face leave corners with more than
    // one way on.
    *solid = before.clone();
    let (_, all) = cut_along_all(solid, face_id, segments);
    if !all {
        *solid = before;
    }
    all
}

/// Indices of `solid`'s planar surfaces whose plane also carries a planar
/// face of `other`.
fn coplanar_surfaces(
    solid: &BRepSolid,
    other: &BRepSolid,
) -> vcad_kernel_math::hash::HashSet<usize> {
    let planes = |s: &BRepSolid| -> Vec<(usize, Point3, vcad_kernel_math::Vec3)> {
        let mut seen = vcad_kernel_math::hash::HashSet::default();
        s.topology
            .faces
            .values()
            .filter(|f| seen.insert(f.surface_index))
            .filter_map(|f| {
                let surface = s.geometry.surfaces.get(f.surface_index)?;
                (surface.surface_type() == vcad_kernel_geom::SurfaceKind::Plane).then(|| {
                    let at = vcad_kernel_math::Point2::new(0.0, 0.0);
                    (
                        f.surface_index,
                        surface.evaluate(at),
                        *surface.normal(at).as_ref(),
                    )
                })
            })
            .collect()
    };
    // Parallel normals have the same tilt, whichever way they point. Sorted by
    // it, only a few planes are left to compare each one with.
    let tilt = |n: &vcad_kernel_math::Vec3| 0.6 * n.x.abs() + 0.3 * n.y.abs() + 0.1 * n.z.abs();
    let mut theirs: Vec<_> = planes(other)
        .into_iter()
        .map(|(_, o, n)| (tilt(&n), o, n))
        .collect();
    theirs.sort_by(|a, b| a.0.total_cmp(&b.0));
    planes(solid)
        .into_iter()
        .filter(|(_, origin, normal)| {
            let own = tilt(normal);
            let from = theirs.partition_point(|(t, _, _)| *t < own - 1e-8);
            theirs[from..]
                .iter()
                .take_while(|(t, _, _)| *t <= own + 1e-8)
                .any(|(_, o, n)| {
                    normal.cross(n).norm() < 1e-9 && (*o - *origin).dot(*normal).abs() < 1e-6
                })
        })
        .map(|(index, _, _)| index)
        .collect()
}

/// Apply splits from intersection curves to solid A.
fn apply_splits_to_solid(
    solid: &mut BRepSolid,
    splits: HashMap<FaceId, FaceSplits>,
    segments: u32,
    solid_name: &str,
    other: &BRepSolid,
    sphere_unsound: &mut bool,
) {
    // Deterministic order: the splits are applied in sequence and each
    // one reshapes the face the next one sees, so iterating the HashMap
    // directly made the same boolean return a different solid (and a
    // different volume) run to run.
    let mut ordered: Vec<(FaceId, FaceSplits)> = splits.into_iter().collect();
    ordered.sort_by_key(|(fid, _)| *fid);
    split::hole_chords_cutting_a(solid_name == "A", coplanar_surfaces(solid, other));
    split::set_cutter_walls(Some(other));
    for (face_id, split_list) in ordered {
        let mut current_faces = vec![face_id];
        let split_list = if solid.topology.faces.contains_key(face_id)
            && split::is_cylindrical_face(solid, face_id)
        {
            merge_collinear_line_splits(split_list)
        } else if solid.topology.faces.contains_key(face_id)
            && split::is_conical_face(solid, face_id)
        {
            crate::cone_section::join_around(solid, face_id, split_list)
        } else {
            split_list
        };
        // A planar face's line cut can be refused only because the face
        // still carries a hole the chord would cross — while a sibling cut
        // later in the list is what separates the hole from the cut's real
        // span. Two equal-radius bores crossing a block, then a notch: the
        // notch-top line z = 32 on the block's front face is trimmed around
        // the Y bore's hole into two pieces that each end ON the hole, so
        // both are refused as slits; once the notch side x = 25 has split
        // the face, the x ≥ 25 piece is hole-free and the same cut is a
        // plain chord. Applied in list order, it was never retried — the
        // notch's front wall stayed whole and the result came back cracked
        // (6 boundary edges, a wide-crack swap to triangle soup). So a line
        // cut that splits nothing on a holed planar face is deferred and
        // retried once, after every other cut on this face has landed. A
        // retry that still splits nothing is the old outcome; a chord
        // through the hole itself stays refused by `split_face_by_curve`.
        // A cylindrical generator cut that ends inside a sub-face is
        // deferred the same way (see the cylindrical arm below).
        let mut queue: std::collections::VecDeque<(ssi::IntersectionCurve, Point3, Point3, bool)> =
            split_list
                .into_iter()
                .map(|(c, en, ex)| (c, en, ex, false))
                .collect();
        while let Some((curve, entry, exit, retried)) = queue.pop_front() {
            if !split::may_split_on(solid.topology.faces.len()) {
                return;
            }
            // Set when a cylindrical sub-face saw this generator cut end
            // inside it (see `cyl_band::line_cover`).
            let mut partial_generator = false;
            let holed_planar_line = !retried
                && matches!(curve, ssi::IntersectionCurve::Line(_))
                && current_faces.iter().any(|&f| {
                    solid.topology.faces.contains_key(f)
                        && split::is_planar_face(solid, f)
                        && !solid.topology.faces[f].inner_loops.is_empty()
                });
            let before = current_faces.clone();
            let mut new_faces = Vec::new();
            for &fid in &current_faces {
                if solid.topology.faces.contains_key(fid) {
                    // Check if this is a conical face - route to appropriate splitting
                    if split::is_conical_face(solid, fid) {
                        debug_bool!(
                            "  Split {} conical face {:?} by {:?}",
                            solid_name,
                            fid,
                            match &curve {
                                ssi::IntersectionCurve::Line(l) => format!(
                                    "Line at ({:.2},{:.2},{:.2})",
                                    l.origin.x, l.origin.y, l.origin.z
                                ),
                                ssi::IntersectionCurve::Circle(c) => format!(
                                    "Circle at ({:.2},{:.2},{:.2}) r={:.2}",
                                    c.center.x, c.center.y, c.center.z, c.radius
                                ),
                                _ => format!("{:?}", curve),
                            }
                        );
                        let result =
                            split::split_conical_face(solid, fid, &curve, &entry, &exit, segments);
                        debug_bool!(
                            "    -> Conical split result: {} sub-faces {:?}",
                            result.sub_faces.len(),
                            result.sub_faces
                        );
                        if result.sub_faces.len() >= 2 {
                            new_faces.extend(result.sub_faces);
                        } else {
                            new_faces.push(fid);
                        }
                        continue;
                    }

                    // Check if this is a cylindrical face - use specialized split
                    if split::is_cylindrical_face(solid, fid) {
                        debug_bool!(
                            "  Split {} cylindrical face {:?} by {:?}",
                            solid_name,
                            fid,
                            match &curve {
                                ssi::IntersectionCurve::Line(l) => format!(
                                    "Line at ({:.2},{:.2},{:.2})",
                                    l.origin.x, l.origin.y, l.origin.z
                                ),
                                ssi::IntersectionCurve::Circle(c) => format!(
                                    "Circle at ({:.2},{:.2},{:.2}) r={:.2}",
                                    c.center.x, c.center.y, c.center.z, c.radius
                                ),
                                _ => format!("{:?}", curve),
                            }
                        );
                        // A clipped generator cut only partitions a
                        // sub-face it spans rim to rim. One that misses the
                        // sub-face leaves it alone; one that ends inside it
                        // waits for the face's other cuts (the ring that
                        // bounds it), and only on its retry falls back to
                        // the old whole-generator split.
                        if let ssi::IntersectionCurve::Line(_) = &curve {
                            match crate::cyl_band::line_cover(solid, fid, &entry, &exit) {
                                Some(crate::cyl_band::LineCover::Miss) => {
                                    new_faces.push(fid);
                                    continue;
                                }
                                Some(crate::cyl_band::LineCover::Partial) if !retried => {
                                    partial_generator = true;
                                    new_faces.push(fid);
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        let result = split::split_cylindrical_face(solid, fid, &curve, segments);

                        debug_bool!(
                            "    -> Cylindrical split result: {} sub-faces {:?}",
                            result.sub_faces.len(),
                            result.sub_faces
                        );
                        if result.sub_faces.len() >= 2 {
                            new_faces.extend(result.sub_faces);
                        } else {
                            new_faces.push(fid);
                        }
                        continue;
                    }

                    // Check if this is a spherical face with a circle curve.
                    // Sphere-plane and sphere-sphere intersections produce circles.
                    // Add the circle as an inner loop (hole) on the sphere face,
                    // and create an inner disk face for classification.
                    if split::is_spherical_face(solid, fid) {
                        if let ssi::IntersectionCurve::Circle(_circle) = &curve {
                            debug_bool!(
                                "  Split {} spherical face {:?} by Circle at ({:.2},{:.2},{:.2}) r={:.2}",
                                solid_name,
                                fid,
                                _circle.center.x, _circle.center.y, _circle.center.z, _circle.radius
                            );
                            let (result, sound) = split::split_spherical_face_by_circle_checked(
                                solid, fid, _circle, segments,
                            );
                            *sphere_unsound |= !sound;
                            debug_bool!(
                                "    -> Sphere split result: {} sub-faces {:?}",
                                result.sub_faces.len(),
                                result.sub_faces
                            );
                            if result.sub_faces.len() >= 2 {
                                new_faces.extend(result.sub_faces);
                            } else {
                                new_faces.push(fid);
                            }
                            continue;
                        }
                        if let ssi::IntersectionCurve::Ring(circle, ring) = &curve {
                            let (result, sound) = split::split_spherical_face_by_ring_checked(
                                solid, fid, circle, ring, segments,
                            );
                            *sphere_unsound |= !sound;
                            if result.sub_faces.len() >= 2 {
                                new_faces.extend(result.sub_faces);
                            } else {
                                new_faces.push(fid);
                            }
                            continue;
                        }
                        // Non-circle curves on sphere faces: keep unchanged
                        new_faces.push(fid);
                        continue;
                    }

                    // Check if this is a toroidal face - use general trim+split path
                    // Torus faces have periodic UV in both u and v. The SSI
                    // (plane-torus or sampled) already produces appropriate curves.
                    // We route through the general re-trim path which now handles
                    // toroidal UV wrapping in point_in_face.
                    if split::is_toroidal_face(solid, fid) {
                        let segs = trim::trim_curve_to_face(&curve, fid, solid, 64);
                        debug_bool!(
                            "  Split {} toroidal face {:?}: re-trim got {} segs",
                            solid_name,
                            fid,
                            segs.len()
                        );
                        if segs.is_empty() {
                            new_faces.push(fid);
                            continue;
                        }
                        let seg = &segs[0];
                        let entry = evaluate_curve(&curve, seg.t_start);
                        let exit = evaluate_curve(&curve, seg.t_end);
                        let len = span_length(&curve, seg.t_start, seg.t_end);
                        if len < 1e-6 {
                            new_faces.push(fid);
                            continue;
                        }
                        let result = split::split_face_by_curve(solid, fid, &curve, &entry, &exit);
                        debug_bool!(
                            "    -> Toroidal split result: {} sub-faces {:?}",
                            result.sub_faces.len(),
                            result.sub_faces
                        );
                        if result.sub_faces.len() >= 2 {
                            new_faces.extend(result.sub_faces);
                        } else {
                            new_faces.push(fid);
                        }
                        continue;
                    }

                    // Check if this is a circular disk face (cylinder cap) with a line curve
                    if split::is_circular_disk_face(solid, fid) {
                        if let ssi::IntersectionCurve::Line(_line) = &curve {
                            debug_bool!(
                                "  Split {} circular disk face {:?} by Line at ({:.2},{:.2},{:.2})",
                                solid_name,
                                fid,
                                _line.origin.x,
                                _line.origin.y,
                                _line.origin.z
                            );
                            let result =
                                split::split_circular_disk_face(solid, fid, &curve, segments);
                            debug_bool!(
                                "    -> Disk split result: {} sub-faces {:?}",
                                result.sub_faces.len(),
                                result.sub_faces
                            );
                            if result.sub_faces.len() >= 2 {
                                new_faces.extend(result.sub_faces);
                            } else {
                                new_faces.push(fid);
                            }
                            continue;
                        }
                    }

                    // Check if this is a planar face with a circle curve - use specialized split
                    if split::is_planar_face(solid, fid) {
                        #[allow(unused_variables)]
                        if let ssi::IntersectionCurve::Circle(circle) = &curve {
                            debug_bool!(
                                "  Split {} face {:?}: planar + Circle at ({:.1},{:.1},{:.1}) r={:.1}",
                                solid_name,
                                fid,
                                circle.center.x,
                                circle.center.y,
                                circle.center.z,
                                circle.radius
                            );
                            let canonical = split::circle_on_cylinder_wall(other, circle);
                            let result = split::split_planar_face(
                                solid,
                                fid,
                                &curve,
                                &Point3::origin(),
                                &Point3::origin(),
                                segments,
                                canonical,
                            );
                            debug_bool!(
                                "    -> Circle split result: {} sub-faces {:?}",
                                result.sub_faces.len(),
                                result.sub_faces
                            );
                            if result.sub_faces.len() >= 2 {
                                new_faces.extend(result.sub_faces);
                            } else {
                                new_faces.push(fid);
                            }
                            continue;
                        }

                        // Handle line curves on planar faces
                        if let ssi::IntersectionCurve::Line(_l) = &curve {
                            debug_bool!(
                                "  Split {} planar face {:?} by Line at ({:.2},{:.2},{:.2}) dir ({:.2},{:.2},{:.2})",
                                solid_name,
                                fid,
                                _l.origin.x,
                                _l.origin.y,
                                _l.origin.z,
                                _l.direction.x,
                                _l.direction.y,
                                _l.direction.z
                            );
                            // The trimmed segment, not a placeholder: on a
                            // notched face the same line offers several
                            // chords and only this one is the recorded cut.
                            let result = split::split_planar_face(
                                solid, fid, &curve, &entry, &exit, segments, false,
                            );
                            debug_bool!(
                                "    -> planar Line split result: {} sub-faces {:?}",
                                result.sub_faces.len(),
                                result.sub_faces
                            );
                            if result.sub_faces.len() >= 2 {
                                new_faces.extend(result.sub_faces);
                            } else {
                                new_faces.push(fid);
                            }
                            continue;
                        }
                    }

                    // Generic path: re-trim the curve to each (sub-)face and
                    // split along every trimmed segment. A curve can cross a
                    // face more than once (e.g. an ellipse clipping two
                    // corners), and the first listed segment can be a
                    // phantom that fails to split — so each face tries every
                    // segment, and successful splits re-queue their
                    // sub-faces for the remaining crossings.
                    let mut pending = vec![fid];
                    let mut passes = 0usize;
                    while let Some(cur) = pending.pop() {
                        passes += 1;
                        if passes > 32 {
                            // Defensive bound; no realistic curve crosses a
                            // face this many times.
                            new_faces.push(cur);
                            continue;
                        }
                        // A closed sampled curve whose parameter seam falls
                        // INSIDE this face yields two half-intervals, each
                        // with one endpoint floating mid-face at the seam —
                        // neither is a splittable cut. Rotate the sample
                        // list so it starts at a sample outside the face;
                        // the interval then reads as one seam-free segment.
                        let curve_for_face: ssi::IntersectionCurve =
                            if let ssi::IntersectionCurve::Sampled(pts) = &curve {
                                let closed =
                                    pts.len() > 2 && (pts[0] - pts[pts.len() - 1]).norm() < 1e-9;
                                let seam_inside =
                                    closed && trim::point_in_face(solid, cur, &pts[0]);
                                if seam_inside {
                                    let m = pts.len() - 1; // unique samples
                                    match (0..m)
                                        .find(|&k| !trim::point_in_face(solid, cur, &pts[k]))
                                    {
                                        Some(k) => {
                                            let mut rot: Vec<Point3> = Vec::with_capacity(m + 1);
                                            for j in 0..m {
                                                rot.push(pts[(k + j) % m]);
                                            }
                                            rot.push(pts[k]);
                                            ssi::IntersectionCurve::Sampled(rot)
                                        }
                                        None => curve.clone(),
                                    }
                                } else {
                                    curve.clone()
                                }
                            } else {
                                curve.clone()
                            };
                        // A closed loop lying wholly inside a PLANAR face
                        // (a tilted plane through a cylinder's side wall,
                        // missing both caps: the section ellipse) enters and
                        // leaves through no edge, so the entry/exit splitter
                        // has nothing to cut between. It is an outline: the
                        // enclosed region becomes a face and the rest keeps
                        // a hole of that shape. Every SAMPLE is used as an
                        // outline vertex, the same points the curved partner
                        // splits along, so the two sides sew.
                        if let Some(outline) =
                            closed_loop_inside_planar_face(solid, cur, &curve_for_face)
                        {
                            let r = split::split_planar_face_by_closed_loop(solid, cur, &outline);
                            debug_bool!(
                                "    -> closed-loop outline split: {} sub-faces",
                                r.sub_faces.len()
                            );
                            if r.sub_faces.len() >= 2 {
                                new_faces.extend(r.sub_faces);
                                continue;
                            }
                        }
                        let curve = &curve_for_face;
                        let segs = trim::trim_curve_to_face(curve, cur, solid, 64);
                        debug_bool!(
                            "  Split {} face {:?}: re-trim got {} segs",
                            solid_name,
                            cur,
                            segs.len()
                        );
                        let mut split_applied = false;
                        // This piece ends along the curve already: both ends
                        // of the cut are corners of its outline.
                        let mut ends_there = false;
                        for seg in &segs {
                            let entry = evaluate_curve(curve, seg.t_start);
                            let exit = evaluate_curve(curve, seg.t_end);
                            let len = span_length(curve, seg.t_start, seg.t_end);
                            debug_bool!(
                                "    -> entry=({:.2},{:.2},{:.2}) exit=({:.2},{:.2},{:.2}) len={:.4}",
                                entry.x,
                                entry.y,
                                entry.z,
                                exit.x,
                                exit.y,
                                exit.z,
                                len
                            );
                            if len < 1e-6 {
                                continue;
                            }
                            let result =
                                split::split_face_by_curve(solid, cur, curve, &entry, &exit);
                            debug_bool!(
                                "    -> split result: {} sub-faces {:?}",
                                result.sub_faces.len(),
                                result.sub_faces
                            );
                            if result.sub_faces.len() >= 2 {
                                pending.extend(result.sub_faces);
                                split_applied = true;
                                break;
                            }
                            ends_there |= [entry, exit].iter().all(|end| {
                                let outline = solid.topology.faces[cur].outer_loop;
                                solid.topology.loop_half_edges(outline).any(|he| {
                                    let v = solid.topology.half_edges[he].origin;
                                    (solid.topology.vertices[v].point - *end).norm() < 1e-6
                                })
                            });
                        }
                        if !split_applied {
                            // Sub-resolution fallback: a curve crossing a
                            // THIN face (a 0.5 mm blade wall) can enter and
                            // leave between two samples — the trim sees
                            // nothing, but the face's boundary already
                            // carries the two exact crossing vertices
                            // (inserted by the neighboring faces' splits).
                            // Cut the chord between them; over a
                            // sub-sample span its deviation from the true
                            // curve is far below merge tolerance.
                            if let (ssi::IntersectionCurve::Sampled(pts), false) =
                                (curve, ends_there)
                            {
                                if let Some(r) =
                                    split::split_thin_face_at_curve_vertices(solid, cur, pts)
                                {
                                    if r.sub_faces.len() >= 2 {
                                        pending.extend(r.sub_faces);
                                        continue;
                                    }
                                }
                            }
                            new_faces.push(cur);
                        }
                    }
                }
            }
            if !new_faces.is_empty() {
                current_faces = new_faces;
            }
            if (holed_planar_line && current_faces == before) || partial_generator {
                queue.push_back((curve, entry, exit, true));
            }
        }
    }
    split::set_cutter_walls(None);
}

/// Union collinear generator cuts recorded on one cylindrical face.
///
/// Generator cuts are clipped to the partner face (see the SSI stage), so a
/// partner plane that an earlier boolean already split into coplanar pieces
/// contributes one partial segment per piece. Each alone may fail the
/// rim-to-rim coverage test the split stage applies; their union is the
/// cut. Non-line entries keep their order; each merged run takes the slot
/// of its first piece.
fn merge_collinear_line_splits(
    list: Vec<(ssi::IntersectionCurve, Point3, Point3)>,
) -> Vec<(ssi::IntersectionCurve, Point3, Point3)> {
    use vcad_kernel_math::Vec3;
    let same_line = |a: &vcad_kernel_geom::Line3d, b: &vcad_kernel_geom::Line3d| {
        let (da, db): (Vec3, Vec3) = (a.direction.normalize(), b.direction.normalize());
        if da.cross(db).norm() > 1e-9 {
            return false;
        }
        let off = b.origin - a.origin;
        (off - off.dot(da) * da).norm() < 1e-7
    };
    let mut out: Vec<(ssi::IntersectionCurve, Point3, Point3)> = Vec::with_capacity(list.len());
    let mut taken = vec![false; list.len()];
    for i in 0..list.len() {
        if taken[i] {
            continue;
        }
        taken[i] = true;
        let ssi::IntersectionCurve::Line(li) = &list[i].0 else {
            out.push(list[i].clone());
            continue;
        };
        let dir: Vec3 = li.direction.normalize();
        let t = |p: &Point3| (*p - li.origin).dot(dir);
        let span = |e: &Point3, x: &Point3| {
            let (a, b) = (t(e), t(x));
            (a.min(b), a.max(b))
        };
        let mut spans = vec![span(&list[i].1, &list[i].2)];
        for j in i + 1..list.len() {
            if taken[j] {
                continue;
            }
            if let ssi::IntersectionCurve::Line(lj) = &list[j].0 {
                if same_line(li, lj) {
                    taken[j] = true;
                    spans.push(span(&list[j].1, &list[j].2));
                }
            }
        }
        spans.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (a, b) in spans {
            match merged.last_mut() {
                Some(last) if a <= last.1 + 1e-6 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        for (a, b) in merged {
            out.push((list[i].0.clone(), li.origin + a * dir, li.origin + b * dir));
        }
    }
    out
}

/// What [`brep_boolean`] met and cannot cut. It then gives back the operands
/// uncut.
#[derive(Default)]
pub(crate) struct Refused {
    /// A spherical face cut by intersecting circles.
    pub sphere: bool,
    /// A round wall crossed by the many facets of a tool whose outline does not
    /// part it. Cutting it once per facet instead takes minutes and leaves tears.
    pub facets: bool,
    /// Not refused, but worth a second try with [`along_outlines`] if the result
    /// has seams that don't match: a round wall crossed by a few facets.
    pub few_facets: bool,
}

thread_local! {
    /// Whether a few facets are enough to cut a round wall along their outline.
    static ALONG_OUTLINES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with round walls cut along the outline of a tool's facets even
/// where only a few of them cross the wall.
pub(crate) fn along_outlines<T>(f: impl FnOnce() -> T) -> T {
    /// Puts the setting back, also when `f` panics.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ALONG_OUTLINES.with(|on| on.set(self.0));
        }
    }
    let _restore = Restore(ALONG_OUTLINES.with(|on| on.replace(true)));
    f()
}

/// B-rep boolean pipeline for overlapping solids.
///
/// Handles general boolean operations by:
/// 1. Finding candidate face pairs via AABB
/// 2. Computing surface-surface intersections
/// 3. Splitting both A and B faces along intersection curves
/// 4. Classifying split sub-faces
/// 5. Selecting and sewing result faces
pub(crate) fn brep_boolean(
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    segments: u32,
    refused: &mut Refused,
) -> Result<BooleanResult, BooleanError> {
    debug_bool!("\n========== BREP BOOLEAN START ==========");
    debug_bool!("Operation: {:?}", op);
    debug_bool!("Solid A: {} faces", solid_a.topology.faces.len());
    debug_bool!("Solid B: {} faces", solid_b.topology.faces.len());

    // Clone both solids so we can split them
    let mut a = solid_a.clone();
    let mut b = solid_b.clone();

    // Planes the operands share up to float noise become exactly shared
    // (see crate::snap).
    crate::snap::snap_coplanar_offsets(&a, &mut b);

    // Freeze analytic full-circle edges into canonical polylines so the
    // whole pipeline works on one concrete boundary representation (see
    // crate::freeze). Without this, results that keep an untouched analytic
    // face are watertight only by resolution coincidence, and any further
    // boolean on them cannot conform.
    if std::env::var("VCAD_NO_FREEZE").is_err() {
        crate::freeze::freeze_circle_loops(&mut a, segments);
        crate::freeze::freeze_circle_loops(&mut b, segments);
        // Against the frozen solids: a plain round bar has no width by the two
        // corners it starts with.
        crate::freeze::freeze_arc_chains(&mut a, &b, segments);
        crate::freeze::freeze_arc_chains(&mut b, &a, segments);
    }

    crate::meet::corner_edges_at_cuts(&mut a, solid_b);
    crate::meet::corner_edges_at_cuts(&mut b, solid_a);

    // 1. Find candidate face pairs via AABB filtering
    let pairs = bbox::find_candidate_face_pairs(&a, &b);

    debug_bool!("\n--- Stage 1: AABB filtering ---");
    debug_bool!("Candidate face pairs: {}", pairs.len());

    // 2. For each face pair, compute SSI and collect splits for both A and B.
    // `Ok(None)` means "no splits for this pair"; `Err` aborts the whole
    // boolean with a typed error instead of panicking mid-pipeline.
    // (spans for cuts on A's faces, spans for cuts on B's faces)
    let hole_chords = (
        std::sync::Mutex::new(split::HoleChordSpans::default()),
        std::sync::Mutex::new(split::HoleChordSpans::default()),
    );
    let compute_ssi =
        |&(face_a, face_b): &(FaceId, FaceId)| -> Result<Option<SsiPairResult>, BooleanError> {
            // Get face data with bounds checking to avoid panics
            let Some(face_data_a) = a.topology.faces.get(face_a) else {
                return Ok(None);
            };
            let Some(face_data_b) = b.topology.faces.get(face_b) else {
                return Ok(None);
            };
            let Some(surf_a) = a.geometry.surfaces.get(face_data_a.surface_index) else {
                return Ok(None);
            };
            let Some(surf_b) = b.geometry.surfaces.get(face_data_b.surface_index) else {
                return Ok(None);
            };

            let curve = ssi::intersect_surfaces(surf_a.as_ref(), surf_b.as_ref())?;
            let curve =
                crate::cone_section::section((&a, face_a), (&b, face_b), &curve).unwrap_or(curve);
            let curve = crate::cone_section::corners_at_cones((&a, face_a), (&b, face_b), curve);

            if matches!(curve, ssi::IntersectionCurve::Empty) {
                return Ok(None);
            }

            let mut results_a = Vec::new();
            let mut results_b = Vec::new();

            // TwoCircles is the coaxial cylinder × sphere result. Both
            // circles lie on both infinite surfaces; only one lying on both
            // FACES is a real crossing (a rod ending inside a ball reaches
            // the near circle and never the far one — splitting the ball
            // along the far one would cut a cap nothing bounds). Each
            // survivor is an ordinary circle split of both curved faces.
            if let ssi::IntersectionCurve::TwoCircles(c1, c2) = &curve {
                let on_both = |c: &vcad_kernel_geom::Circle3d| {
                    (0..16).any(|k| {
                        let theta = 2.0 * std::f64::consts::PI * (k as f64 + 0.5) / 16.0;
                        let p = c.center
                            + c.radius
                                * (theta.cos() * c.x_dir.into_inner()
                                    + theta.sin() * c.y_dir.into_inner());
                        trim::point_in_face(&a, face_a, &p) && trim::point_in_face(&b, face_b, &p)
                    })
                };
                // The cylinder wall realizes the circle on its own frozen
                // columns — the canonical sag-dense grid — so the sphere is
                // handed that exact ring; on its usual raw circle-frame grid
                // the two would share no vertices and the seam would gape.
                for c in [c1, c2].into_iter().filter(|c| on_both(c)) {
                    let plain = ssi::IntersectionCurve::Circle(c.clone());
                    let ring = ssi::IntersectionCurve::Ring(
                        c.clone(),
                        split::canonical_circle_points(
                            c.center,
                            c.radius,
                            c.normal.into_inner(),
                            segments,
                        ),
                    );
                    let for_face = |solid: &BRepSolid, fid: FaceId| {
                        if split::is_spherical_face(solid, fid) {
                            ring.clone()
                        } else {
                            plain.clone()
                        }
                    };
                    results_a.push((for_face(&a, face_a), c.center, c.center));
                    results_b.push((for_face(&b, face_b), c.center, c.center));
                }
                let real = !results_a.is_empty();
                if std::env::var_os("VCAD_SSI_DEBUG").is_some() {
                    eprintln!(
                        "TwoCircles {face_a:?}×{face_b:?}: on both faces: {} {}",
                        on_both(c1),
                        on_both(c2)
                    );
                }
                return Ok(Some((face_a, results_a, face_b, results_b, real)));
            }

            // For circle curves (from plane-cylinder intersection), skip trimming —
            // the circle is already the intersection. Add split instructions to
            // BOTH the planar face (gets an inner loop) and the cylindrical face
            // (gets a new edge splitting the cylinder).
            // Note: face_a and face_b can be from either solid, so check both.
            // Also verify the circle center is in the face's material region to
            // avoid creating nested inner loops (e.g. bore circle inside hub hole).
            if let ssi::IntersectionCurve::Circle(circle) = &curve {
                // The circle counts as touching a face when ANY of several
                // rim probes lands in it (not center — center might not be in
                // face for cylindrical; not a single rim point — a circle that
                // partially overhangs the face's boundary, e.g. a boss hanging
                // over a disc edge, can have any one fixed angle land outside
                // even though the crossing is real and must be split).
                let circle_touches_face = |solid: &BRepSolid, fid: FaceId| -> bool {
                    for k in 0..8 {
                        let theta = 2.0 * std::f64::consts::PI * k as f64 / 8.0;
                        let dir = theta.cos() * circle.x_dir.into_inner()
                            + theta.sin() * circle.y_dir.into_inner();
                        if trim::point_in_face(solid, fid, &(circle.center + circle.radius * dir)) {
                            return true;
                        }
                    }
                    false
                };

                // A circle from a curved×planar SSI is built from the planar face's
                // *infinite* carrier plane. When that planar face is a small bounded
                // disk (e.g. a cylinder cap), the circle can be far larger than the
                // face and centered well outside it — a "phantom" circle. The
                // analytic splitters for curved faces (cylinder/sphere/cone) split
                // the *whole* surface by the circle, so applying a phantom circle to
                // a curved partner resurfaces geometry that a prior boolean already
                // trimmed away (e.g. a subtracted sphere reappearing above the part).
                //
                // Gate each curved-face split on the planar partner actually
                // anchoring the circle: its center must lie within the partner
                // face. The center test alone rejects annular partners whose
                // inner boundary IS the circle (a drum face butted against a
                // hub wall: the center sits in the annulus hole), leaving the
                // wall unsplit at the contact circle and the touching interface
                // untrimmed. Second chance: the circle counts as SEATED in the
                // face when rim probes at several angles land inside it. The
                // probes are nudged to both sides because a face whose hole
                // boundary is this circle stores it as an inscribed polygon (a
                // probe exactly on the rim falls in the hole by the chord sag),
                // and ≥2 distinct angles must hit so a circle that merely
                // grazes a face edge over a tiny arc — the phantom regime the
                // anchor gate exists for — still fails. Curved×curved pairs
                // have no planar partner and keep their existing behavior.
                let nudge = (circle.radius * 0.01).max(0.05);
                let seated = |solid: &vcad_kernel_primitives::BRepSolid, fid: FaceId| {
                    let mut hits = 0u32;
                    for k in 0..8 {
                        let theta = 2.0 * std::f64::consts::PI * k as f64 / 8.0;
                        let dir = theta.cos() * circle.x_dir.into_inner()
                            + theta.sin() * circle.y_dir.into_inner();
                        let out = circle.center + (circle.radius + nudge) * dir;
                        let inn = circle.center + (circle.radius - nudge) * dir;
                        if trim::point_in_face(solid, fid, &out)
                            || trim::point_in_face(solid, fid, &inn)
                        {
                            hits += 1;
                            if hits >= 2 {
                                return true;
                            }
                        }
                    }
                    false
                };
                // Exact third chance: the circle properly CROSSES the planar
                // face's boundary and carries a real interior arc. The seated
                // probes above sample only 8 angles, so a genuine narrow
                // crossing (a thin blade face crossing a big wall circle over
                // ~1° of arc — torr A2's r30 trim) falls between probes and
                // the wall never gets its circle split. Solving each boundary
                // edge against the circle is exact for any arc width, and the
                // interior-midpoint test still rejects the phantom graze
                // regime the anchor gate exists for.
                let crosses = |solid: &vcad_kernel_primitives::BRepSolid, fid: FaceId| -> bool {
                    let edges = face_boundary(solid, fid);
                    if edges.len() < 3 {
                        return false;
                    }
                    let xd = circle.x_dir.into_inner();
                    let yd = circle.y_dir.into_inner();
                    let nd = circle.normal.into_inner();
                    let mut angles: Vec<f64> = Vec::new();
                    for (from, to) in edges {
                        let (p1, p2) = (from - circle.center, to - circle.center);
                        // The face must be coplanar with the circle's plane.
                        if p1.dot(nd).abs() > 1e-6 || p2.dot(nd).abs() > 1e-6 {
                            return false;
                        }
                        let (x1, y1) = (p1.dot(xd), p1.dot(yd));
                        let (x2, y2) = (p2.dot(xd), p2.dot(yd));
                        // A corner a hair beside the circle is where the
                        // circle enters or leaves the face; neither of its
                        // edges need reach the circle.
                        if (x1.hypot(y1) - circle.radius).abs() < 1e-5 {
                            angles.push(y1.atan2(x1));
                        }
                        let (dx, dy) = (x2 - x1, y2 - y1);
                        let aa = dx * dx + dy * dy;
                        if aa < 1e-18 {
                            continue;
                        }
                        let bb = 2.0 * (x1 * dx + y1 * dy);
                        let cc = x1 * x1 + y1 * y1 - circle.radius * circle.radius;
                        let disc = bb * bb - 4.0 * aa * cc;
                        if disc <= 0.0 {
                            continue;
                        }
                        let sq = disc.sqrt();
                        // Closed at both ends, with slack: a circle that
                        // enters or leaves the face exactly THROUGH A VERTEX
                        // solves to t = 1 on one edge and t = −1e-13 on the
                        // next, and a half-open [0, 1) dropped both — the
                        // crossing was lost, the circle was never offered as
                        // a split, and the cap kept an unsplit doubled
                        // region. Designed tangencies put vertices exactly
                        // there (the rana-60 stator's fillet blocks end on
                        // the bore they blend into). The vertex is then seen
                        // from both edges; the dedup below folds the pair.
                        for t in [(-bb - sq) / (2.0 * aa), (-bb + sq) / (2.0 * aa)] {
                            if (-1e-9..=1.0 + 1e-9).contains(&t) {
                                angles.push((y1 + t * dy).atan2(x1 + t * dx));
                            }
                        }
                    }
                    angles.sort_by(|p, q| p.partial_cmp(q).unwrap_or(std::cmp::Ordering::Equal));
                    angles.dedup_by(|p, q| (*p - *q).abs() < 1e-9);
                    if angles.len() < 2 {
                        return false;
                    }
                    for i in 0..angles.len() {
                        let (t0, t1) = (angles[i], angles[(i + 1) % angles.len()]);
                        let mid = if i + 1 == angles.len() {
                            // wrap arc
                            0.5 * (t0 + t1 + 2.0 * std::f64::consts::PI)
                        } else {
                            0.5 * (t0 + t1)
                        };
                        // The arc must be long enough to be real geometry, not
                        // a touch. A circle that grazes a face at a single
                        // point (a solid tangent to another's edge) produces
                        // two crossings a hair apart, and splitting on it
                        // emits a degenerate face — this is exactly the
                        // phantom regime the anchor gate exists for, and the
                        // `seated()` probe above rejects it by construction.
                        // Measure it as arc LENGTH, not angle: the same
                        // physical crossing subtends 23 degrees on an r=5
                        // circle and under 1 degree on an r=30 one.
                        let span = if i + 1 == angles.len() {
                            t1 + 2.0 * std::f64::consts::PI - t0
                        } else {
                            t1 - t0
                        };
                        if span * circle.radius <= MIN_CROSSING_ARC {
                            continue;
                        }
                        let p = circle.center + circle.radius * (mid.cos() * xd + mid.sin() * yd);
                        if trim::point_in_face(solid, fid, &p) {
                            return true;
                        }
                    }
                    false
                };
                // The centre test has a blind spot of its own: a face that
                // lies wholly INSIDE the circle contains its centre and never
                // comes near its rim. A rod's cap at the centre of a ball is
                // exactly that — the cap's plane meets the ball in its
                // equator, five times the cap's radius away — and anchoring
                // on the centre split the ball along an equator nothing
                // bounds. The disc is convex, so a face whose every boundary
                // vertex is strictly inside the circle is inside it whole.
                let inside_circle = |solid: &BRepSolid, fid: FaceId| -> bool {
                    let reach = circle.radius - (circle.radius * 1e-6).max(1e-9);
                    let mut any = false;
                    for he in solid
                        .topology
                        .loop_half_edges(solid.topology.faces[fid].outer_loop)
                    {
                        any = true;
                        let v = solid.topology.vertices[solid.topology.half_edges[he].origin].point;
                        if (v - circle.center).norm() >= reach {
                            return false;
                        }
                    }
                    any
                };
                let b_anchors_circle = !split::is_planar_face(&b, face_b)
                    || (trim::point_in_face(&b, face_b, &circle.center)
                        && !inside_circle(&b, face_b))
                    || seated(&b, face_b)
                    || crosses(&b, face_b);
                let a_anchors_circle = !split::is_planar_face(&a, face_a)
                    || (trim::point_in_face(&a, face_a, &circle.center)
                        && !inside_circle(&a, face_a))
                    || seated(&a, face_a)
                    || crosses(&a, face_a);

                // A circle that is already part of the planar face's sampled
                // boundary (the cap of an arc-extruded body paired with the
                // wall it borders) has nothing to split — feeding it to
                // split_planar_face shaves crescent slivers off the boundary
                // polygon, which then classify unreliably. Arc samples lie
                // exactly on their circle, and a circle that genuinely crosses
                // a polygon touches it at no more than two points, so ≥3
                // on-circle vertices means "this circle is one of my arcs".
                //
                // …unless those vertices belong to a DIFFERENT, tangent arc. A
                // fillet that blends into this circle samples its own rim
                // densely (sag-adaptive: ~0.02 mm apart on r 1.05), and near
                // the tangent point a whole run of those samples sits inside
                // the radius tolerance — the gap only opens as s²·|1/r − 1/R|/2.
                // Reading them as "my own arc" skipped the split the face
                // genuinely needed (the rana-60 stator: the bore circle never
                // cut the fillet blocks' caps, and every post root kept a
                // hole in the top and bottom faces). Three points fix a
                // circle, so ask them: samples of THIS circle have its
                // radius as their circumradius; a tangent arc's do not.
                //
                // …and unless the partner also crosses the face somewhere
                // else on the same circle: the second of two sector pads on
                // one disc has the radii of the first.
                let cuts_elsewhere =
                    |solid: &BRepSolid, fid: FaceId, partner: &BRepSolid, wall: FaceId| -> bool {
                        const STEPS: usize = 256;
                        let edges = face_boundary(solid, fid);
                        (0..STEPS).any(|k| {
                            let theta =
                                2.0 * std::f64::consts::PI * (k as f64 + 0.5) / STEPS as f64;
                            let p = circle.center
                                + circle.radius
                                    * (theta.cos() * circle.x_dir.into_inner()
                                        + theta.sin() * circle.y_dir.into_inner());
                            trim::point_in_face(partner, wall, &p)
                                && trim::point_in_face(solid, fid, &p)
                                && edges
                                    .iter()
                                    .all(|(from, to)| point_to_segment(&p, from, to) > 0.05)
                        })
                    };
                let circle_is_own_boundary =
                    |solid: &BRepSolid, fid: FaceId, partner: &BRepSolid, wall: FaceId| -> bool {
                        let face = &solid.topology.faces[fid];
                        let radius_tol = (circle.radius * 1e-4).max(1e-4);
                        let mut on_circle: Vec<Point3> = Vec::new();
                        // …and at least two of them are neighbours: corners that
                        // merely meet the circle one by one are crossings.
                        let mut runs_along = false;
                        let loops = std::iter::once(face.outer_loop)
                            .chain(face.inner_loops.iter().copied());
                        for loop_id in loops {
                            let corners: Vec<Point3> = solid
                                .topology
                                .loop_half_edges(loop_id)
                                .map(|he| {
                                    solid.topology.vertices[solid.topology.half_edges[he].origin]
                                        .point
                                })
                                .collect();
                            let on = |v: &Point3| {
                                ((v - circle.center).norm() - circle.radius).abs() <= radius_tol
                            };
                            runs_along |= (0..corners.len())
                                .any(|i| on(&corners[i]) && on(&corners[(i + 1) % corners.len()]));
                            on_circle.extend(corners.iter().filter(|v| on(v)));
                        }
                        if on_circle.len() < 3
                            || !runs_along
                            || cuts_elsewhere(solid, fid, partner, wall)
                        {
                            return false;
                        }
                        let (p0, p1, p2) = (
                            on_circle[0],
                            on_circle[on_circle.len() / 2],
                            on_circle[on_circle.len() - 1],
                        );
                        let (e0, e1, e2) = ((p1 - p0).norm(), (p2 - p1).norm(), (p0 - p2).norm());
                        let area = 0.5 * (p1 - p0).cross(p2 - p0).norm();
                        if area < 1e-14 {
                            // Collinear or coincident: no circle to read off.
                            return true;
                        }
                        let circumradius = e0 * e1 * e2 / (4.0 * area);
                        (circumradius - circle.radius).abs() <= 0.1 * circle.radius
                    };

                if split::is_planar_face(&a, face_a)
                    && !circle_is_own_boundary(&a, face_a, &b, face_b)
                {
                    // Check point_in_face to avoid creating inner loops inside existing holes.
                    // For degenerate cap faces (single-vertex outer loop), always check.
                    // For regular polygon faces, only check if they already have inner loops
                    // (existing holes from prior boolean ops). Without existing holes, the
                    // circle intersection is always valid and split_planar_face handles
                    // partial containment correctly.
                    let outer_len = a.topology.loop_len(a.topology.faces[face_a].outer_loop);
                    let has_inner_loops = !a.topology.faces[face_a].inner_loops.is_empty();
                    if outer_len <= 1 {
                        if circle_touches_face(&a, face_a) {
                            results_a.push((curve.clone(), circle.center, circle.center));
                        }
                    } else if has_inner_loops {
                        // Regular polygon face with existing holes: check that the circle
                        // is inside the face material (not inside an existing hole)
                        if circle_touches_face(&a, face_a) || crosses(&a, face_a) {
                            results_a.push((curve.clone(), circle.center, circle.center));
                        }
                    } else {
                        results_a.push((curve.clone(), circle.center, circle.center));
                    }
                }
                if b_anchors_circle && split::is_cylindrical_face(&a, face_a) {
                    results_a.push((curve.clone(), circle.center, circle.center));
                }
                if b_anchors_circle && split::is_spherical_face(&a, face_a) {
                    results_a.push((curve.clone(), circle.center, circle.center));
                }
                if b_anchors_circle && split::is_conical_face(&a, face_a) {
                    results_a.push((curve.clone(), circle.center, circle.center));
                }
                if split::is_planar_face(&b, face_b)
                    && !circle_is_own_boundary(&b, face_b, &a, face_a)
                {
                    let outer_len = b.topology.loop_len(b.topology.faces[face_b].outer_loop);
                    let has_inner_loops = !b.topology.faces[face_b].inner_loops.is_empty();
                    if outer_len <= 1 {
                        if circle_touches_face(&b, face_b) {
                            results_b.push((curve.clone(), circle.center, circle.center));
                        }
                    } else if has_inner_loops {
                        // Regular polygon face with existing holes: check that the circle
                        // is inside the face material (not inside an existing hole)
                        if circle_touches_face(&b, face_b) || crosses(&b, face_b) {
                            results_b.push((curve.clone(), circle.center, circle.center));
                        }
                    } else {
                        results_b.push((curve.clone(), circle.center, circle.center));
                    }
                }
                if a_anchors_circle && split::is_cylindrical_face(&b, face_b) {
                    results_b.push((curve.clone(), circle.center, circle.center));
                }
                if a_anchors_circle && split::is_spherical_face(&b, face_b) {
                    results_b.push((curve.clone(), circle.center, circle.center));
                }
                if a_anchors_circle && split::is_conical_face(&b, face_b) {
                    results_b.push((curve.clone(), circle.center, circle.center));
                }
                // Circle splits are not interval-trimmed; treat any hit as a
                // real crossing (conservative).
                let real = !results_a.is_empty() || !results_b.is_empty();
                return Ok(Some((face_a, results_a, face_b, results_b, real)));
            }

            // TwoSampled is the analytic cylinder × cylinder result: two
            // closed loops that each lie on both cylinders. Route each to
            // the cylindrical splitter as its own sampled curve; the
            // splitter tells the cases apart — a loop winding a face's axis
            // is a profile, one that does not is a patch — and leaves a face
            // a loop misses whole.
            //
            // * Unequal radii (`ssi::perpendicular_unequal_cylinders`): a
            //   smaller cylinder through a larger one, one loop where it
            //   enters and one where it leaves.
            // * Equal radii (the Steinmetz pair of ellipses): the two loops
            //   CROSS at the two saddle points. Each is still a closed,
            //   single-valued profile on both cylinders, so applying them
            //   one after the other is exact: the second meets the first's
            //   sub-bands at zero width and the band splitter separates the
            //   pinched lenses there. This pair used to be routed whole to a
            //   splitter arm that returned both faces unsplit — two
            //   equal-radius bores crossing in a block removed ~670 mm³
            //   instead of ~1669 and came back as triangle soup.
            let round_walls =
                split::is_cylindrical_face(&a, face_a) && split::is_cylindrical_face(&b, face_b);
            let loops = match &curve {
                ssi::IntersectionCurve::TwoSampled(c1, c2) if round_walls => vec![c1, c2],
                // Closed: the smaller cylinder enters the other only partly.
                ssi::IntersectionCurve::Sampled(c)
                    if round_walls && c.len() > 8 && c.first() == c.last() =>
                {
                    vec![c]
                }
                _ => Vec::new(),
            };
            if !loops.is_empty() {
                // Both loops lie on both infinite surfaces; only one lying on
                // both FACES is a real crossing (the far loop of a blind
                // radial hole is not).
                // A narrow step on a tool holds only a short piece of a loop, so
                // when the coarse look finds nothing every stretch is tried.
                let boxes = [(&a, face_a), (&b, face_b)].map(|(solid, face)| {
                    let mut reach = bbox::face_aabb(solid, face);
                    reach.expand(1e-6);
                    reach
                });
                let shared = |p: &Point3| {
                    trim::point_in_face(&a, face_a, p) && trim::point_in_face(&b, face_b, p)
                };
                let on_both = |c: &Vec<Point3>| {
                    let step = (c.len() / 16).max(1);
                    c.iter().step_by(step).any(shared)
                        || edges_along(c).any(|(p, q)| {
                            [0.0, 0.25, 0.5, 0.75].iter().any(|t| {
                                let r = p + *t * (q - p);
                                boxes.iter().all(|b| segment_meets_box(&r, &r, b)) && shared(&r)
                            })
                        })
                };
                for c in loops.into_iter().filter(|c| on_both(c)) {
                    let mut c = c.clone();
                    corner_loop_at_wall_sides(&mut c, (&a, face_a), (&b, face_b));
                    let s = ssi::IntersectionCurve::Sampled(c);
                    results_a.push((s.clone(), Point3::origin(), Point3::origin()));
                    results_b.push((s, Point3::origin(), Point3::origin()));
                }
                return Ok(Some((face_a, results_a, face_b, results_b, true)));
            }

            // Expand TwoLines into individual Line curves for processing
            let curves_to_process: Vec<ssi::IntersectionCurve> = match &curve {
                ssi::IntersectionCurve::TwoLines(line1, line2) => {
                    debug_bool!(
                        "  TwoLines: {:?}({:?}) x {:?}({:?})",
                        face_a,
                        surf_a.surface_type(),
                        face_b,
                        surf_b.surface_type()
                    );
                    debug_bool!(
                        "    Line1: origin=({:.2},{:.2},{:.2}) dir=({:.2},{:.2},{:.2})",
                        line1.origin.x,
                        line1.origin.y,
                        line1.origin.z,
                        line1.direction.x,
                        line1.direction.y,
                        line1.direction.z
                    );
                    debug_bool!(
                        "    Line2: origin=({:.2},{:.2},{:.2}) dir=({:.2},{:.2},{:.2})",
                        line2.origin.x,
                        line2.origin.y,
                        line2.origin.z,
                        line2.direction.x,
                        line2.direction.y,
                        line2.direction.z
                    );
                    vec![
                        ssi::IntersectionCurve::Line(line1.clone()),
                        ssi::IntersectionCurve::Line(line2.clone()),
                    ]
                }
                ssi::IntersectionCurve::TwoSampled(c1, c2) => vec![
                    ssi::IntersectionCurve::Sampled(c1.clone()),
                    ssi::IntersectionCurve::Sampled(c2.clone()),
                ],
                _ => vec![curve.clone()],
            };

            // On the cone itself a hole's section beside the tip is one cut,
            // however many stretches of it reach the face.
            let mut whole =
                crate::cone_section::loop_beside_tip((&a, face_a), (&b, face_b), &curve);
            let beside_tip = whole.is_some();

            let mut real_crossing = false;
            for single_curve in &curves_to_process {
                // Trim curve to A's face boundary (for non-circle curves)
                let segs_a = trim::trim_curve_to_face(single_curve, face_a, &a, 64);
                // Trimmed to B up-front too: a conical face must only be
                // split where the curve lies on BOTH faces (see below).
                let segs_b = trim::trim_curve_to_face(single_curve, face_b, &b, 64);
                // A ruling (Line) on a cone spans the cone's entire lateral
                // face, but the split it demands only exists where the other
                // face actually meets the cone. Recording the full-extent
                // segment splits sub-bands the cut never reaches (e.g. the
                // part of a tall cone above a short box), whose rim corners
                // then have no counterpart on the neighboring cap — an open
                // T-junction. Clip the conical side's interval to the other
                // side's. Planar faces keep the full chord: a planar split
                // must reach the face boundary to partition the face.
                let clip_to = |segs: &[trim::TrimmedSegment],
                               other: &[trim::TrimmedSegment]|
                 -> Vec<(f64, f64)> {
                    let mut out = Vec::new();
                    for s in segs {
                        for o in other {
                            let lo = s.t_start.max(o.t_start);
                            let hi = s.t_end.min(o.t_end);
                            if hi > lo {
                                out.push((lo, hi));
                            }
                        }
                    }
                    out
                };
                // A cut through a planar face's hole is only trusted where
                // the partner face really cuts (see
                // `split::trust_hole_chords`): record each face's own extent
                // along the line as the span its PARTNER's cut may rely on.
                // Recorded whether or not the partner is holed yet — the
                // hole may be punched by this same boolean (a tool that is
                // a bore fused with a section block cuts the bore's circle
                // and the block's chords into one cap).
                if let ssi::IntersectionCurve::Line(l) = single_curve {
                    let extent =
                        |cutter: &[trim::TrimmedSegment],
                         set: &std::sync::Mutex<split::HoleChordSpans>| {
                            if cutter.is_empty() {
                                return;
                            }
                            let mut set = set.lock().unwrap_or_else(|e| e.into_inner());
                            set.entry(split::line_key(l))
                                .or_default()
                                .extend(cutter.iter().map(|sg| {
                                    (
                                        evaluate_curve(single_curve, sg.t_start),
                                        evaluate_curve(single_curve, sg.t_end),
                                    )
                                }));
                        };
                    if split::is_planar_face(&a, face_a) {
                        extent(&segs_b, &hole_chords.0);
                    }
                    if split::is_planar_face(&b, face_b) {
                        extent(&segs_a, &hole_chords.1);
                    }
                }
                // A cone's section only cuts where it runs over both faces. The
                // rest of it is the section of the cone's extension, and the
                // flat face would be cut along nothing.
                let conic = matches!(single_curve, ssi::IntersectionCurve::Sampled(_))
                    && (split::is_conical_face(&a, face_a) || split::is_conical_face(&b, face_b));
                if conic {
                    let shared = clip_to(&segs_a, &segs_b);

                    let grazes = |s: &BRepSolid, f: FaceId| {
                        let ssi::IntersectionCurve::Sampled(points) = single_curve else {
                            return false;
                        };
                        split::is_conical_face(s, f)
                            && shared.iter().all(|&(from, to)| {
                                let ends = [from, to].map(|t| evaluate_curve(single_curve, t));
                                crate::cone_section::runs_along_rim(
                                    s, f, points, &ends[0], &ends[1],
                                )
                            })
                    };
                    if shared.is_empty() || grazes(&a, face_a) || grazes(&b, face_b) {
                        continue;
                    }
                    if let Some(whole) = whole.take() {
                        let cut = (whole, Point3::origin(), Point3::origin());
                        if split::is_conical_face(&a, face_a) {
                            results_a.push(cut);
                        } else {
                            results_b.push(cut);
                        }
                    }
                }
                let line_curve = matches!(single_curve, ssi::IntersectionCurve::Line(_));
                // A wall that merely ENDS on this face's plane (flush
                // prismatic stack: the other operand's cap sits in the same
                // plane) asks for a chord that partitions nothing. The
                // coplanar pair is settled by the OnSame/OnSameInner
                // tie-break, and the larger of the two is the one kept whole
                // — so cutting it is not just useless, it is destructive.
                // Unions only. The gate's premise is that the larger coplanar
                // face survives WHOLE — true of a union, where the region under
                // the smaller face is material either way. A difference has to
                // cut that region out and an intersection keeps nothing else,
                // so there the chords are the cut itself: a flush through-hole
                // (a 64-gon bore prism out of a 64-gon disc, both caps
                // coplanar) kept its caps and read 1120.79 mm³ against 1053.88.
                let gate = line_curve && op == BooleanOp::Union;
                let phantom_a = gate && flush_wall_phantom_cut(&a, face_a, &b, face_b);
                let phantom_b = gate && flush_wall_phantom_cut(&b, face_b, &a, face_a);
                // Cylindrical generators get the same clip, for the same
                // reason: a plane meeting a bore wall only along part of a
                // generator (a notch top clipping a bore over x 25..40)
                // used to split the wall along the WHOLE generator, ending
                // the phantom stretch on whatever chain bounded the face —
                // a Steinmetz arc where a crossing bore met it, whose
                // neighbour never got the vertex (14 open edges). The
                // split stage only cuts a cylindrical sub-face the clipped
                // segment spans rim to rim (`cyl_band::line_cover`).
                //
                // Only WAVY bands (a rim that is not a constant-v ring) are
                // clipped. On a plain rectangular wall the phantom stretch
                // ends on a ring both neighbours share, and clipping there
                // was measured to cost more than it buys: twelve filleted
                // posts unioned into a ring fell to the mesh referee, and a
                // boss-split motor wall stopped fragmenting the way the face
                // queries expect.
                let clip_kind = |s: &BRepSolid, f: FaceId| {
                    split::is_conical_face(s, f)
                        || (split::is_cylindrical_face(s, f)
                            && crate::cyl_band::face_is_wavy_band(s, f))
                };
                // A section is cut into a cone whole or not at all, so it too
                // needs a stretch on both faces.
                let section = |s: &BRepSolid, f: FaceId| {
                    matches!(single_curve, ssi::IntersectionCurve::Sampled(_))
                        && split::is_conical_face(s, f)
                };
                let (section_a, section_b) = (section(&a, face_a), section(&b, face_b));
                // The plane of a flat face meets a round wall along lines the
                // face itself may stop well short of. The wall has no corner
                // there, and the caps beside it would not get one.
                let past = |wall: &BRepSolid,
                            f: FaceId,
                            segs: &[trim::TrimmedSegment],
                            flat: &BRepSolid,
                            g: FaceId| {
                    if !line_curve
                        || !split::is_cylindrical_face(wall, f)
                        || !split::is_planar_face(flat, g)
                    {
                        return false;
                    }
                    let mut reach = bbox::face_aabb(flat, g);
                    reach.expand(1e-3);
                    segs.iter().all(|s| {
                        let [from, to] =
                            [s.t_start, s.t_end].map(|t| evaluate_curve(single_curve, t));
                        !segment_meets_box(&from, &to, &reach)
                    })
                };
                let clipped_a: Option<Vec<(f64, f64)>> = (section_a
                    || line_curve && clip_kind(&a, face_a)
                    || past(&a, face_a, &segs_a, &b, face_b))
                .then(|| clip_to(&segs_a, &segs_b));
                let clipped_b: Option<Vec<(f64, f64)>> = (section_b
                    || line_curve && clip_kind(&b, face_b)
                    || past(&b, face_b, &segs_b, &a, face_a))
                .then(|| clip_to(&segs_b, &segs_a));
                debug_bool!(
                    "    Trim to face A ({:?}): {} segments",
                    face_a,
                    segs_a.len()
                );

                let mut recorded_a = false;
                let intervals_a: Vec<(f64, f64)> = if phantom_a || beside_tip && section_a {
                    Vec::new()
                } else {
                    match &clipped_a {
                        Some(c) => c.clone(),
                        None => segs_a.iter().map(|s| (s.t_start, s.t_end)).collect(),
                    }
                };
                for &(t_start, t_end) in &intervals_a {
                    let entry = evaluate_curve(single_curve, t_start);
                    let exit = evaluate_curve(single_curve, t_end);
                    let len = span_length(single_curve, t_start, t_end);
                    debug_bool!(
                    "      Segment: entry=({:.2},{:.2},{:.2}) exit=({:.2},{:.2},{:.2}) len={:.4}",
                    entry.x,
                    entry.y,
                    entry.z,
                    exit.x,
                    exit.y,
                    exit.z,
                    len
                );
                    if len > 1e-6 {
                        results_a.push((single_curve.clone(), entry, exit));
                        recorded_a = true;
                    }
                }
                // A sampled curve that grazes the face (only zero-length
                // trims — the crossing is narrower than the curve's sample
                // spacing) still gets recorded: the split stage's thin-face
                // fallback can recover the cut from the exact crossing
                // vertices the neighboring faces provide.
                if !recorded_a && !section_a {
                    if let ssi::IntersectionCurve::Sampled(pts) = single_curve {
                        // Whether the trim produced zero-length intervals or
                        // nothing at all, a curve passing within one sample
                        // step of the face may still cross it between
                        // samples — leave the decision to the split stage's
                        // thin-face fallback.
                        let aabb = bbox::face_aabb(&a, face_a);
                        let step = if pts.len() > 1 {
                            (pts[1] - pts[0]).norm()
                        } else {
                            0.0
                        };
                        let near = pts.iter().any(|p| {
                            p.x > aabb.min.x - step
                                && p.x < aabb.max.x + step
                                && p.y > aabb.min.y - step
                                && p.y < aabb.max.y + step
                                && p.z > aabb.min.z - step
                                && p.z < aabb.max.z + step
                        });
                        if near {
                            let entry = pts[0];
                            results_a.push((single_curve.clone(), entry, entry));
                        }
                    }
                }

                debug_bool!(
                    "    Trim to face B ({:?}): {} segments",
                    face_b,
                    segs_b.len()
                );
                let mut recorded_b = false;
                let intervals_b: Vec<(f64, f64)> = if phantom_b || beside_tip && section_b {
                    Vec::new()
                } else {
                    match &clipped_b {
                        Some(c) => c.clone(),
                        None => segs_b.iter().map(|s| (s.t_start, s.t_end)).collect(),
                    }
                };
                for &(t_start, t_end) in &intervals_b {
                    let entry = evaluate_curve(single_curve, t_start);
                    let exit = evaluate_curve(single_curve, t_end);
                    let len = span_length(single_curve, t_start, t_end);
                    debug_bool!(
                    "      Segment: entry=({:.2},{:.2},{:.2}) exit=({:.2},{:.2},{:.2}) len={:.4}",
                    entry.x,
                    entry.y,
                    entry.z,
                    exit.x,
                    exit.y,
                    exit.z,
                    len
                );
                    if len > 1e-6 {
                        results_b.push((single_curve.clone(), entry, exit));
                        recorded_b = true;
                    }
                }
                // See the A-side counterpart: grazing sampled curves stay
                // recorded so the thin-face fallback can decide.
                if !recorded_b && !section_b {
                    if let ssi::IntersectionCurve::Sampled(pts) = single_curve {
                        let aabb = bbox::face_aabb(&b, face_b);
                        let step = if pts.len() > 1 {
                            (pts[1] - pts[0]).norm()
                        } else {
                            0.0
                        };
                        let near = pts.iter().any(|p| {
                            p.x > aabb.min.x - step
                                && p.x < aabb.max.x + step
                                && p.y > aabb.min.y - step
                                && p.y < aabb.max.y + step
                                && p.z > aabb.min.z - step
                                && p.z < aabb.max.z + step
                        });
                        if near {
                            let entry = pts[0];
                            results_b.push((single_curve.clone(), entry, entry));
                        }
                    }
                }

                // The pair genuinely crosses only when a positive-length stretch
                // of the curve lies on BOTH faces: their trimmed t-intervals
                // must overlap. One-sided segments are phantom splits from the
                // infinite carrier curve crossing a nearby (but disjoint) face.
                if !real_crossing {
                    'overlap: for sa in &segs_a {
                        for sb in &segs_b {
                            let lo = sa.t_start.max(sb.t_start);
                            let hi = sa.t_end.min(sb.t_end);
                            if hi > lo {
                                // Arc length, not chord: a closed section
                                // loop has coincident ends (see span_length).
                                if span_length(single_curve, lo, hi) > 1e-6 {
                                    real_crossing = true;
                                    break 'overlap;
                                }
                            }
                        }
                    }
                }
            }

            Ok(Some((face_a, results_a, face_b, results_b, real_crossing)))
        };

    // Use Rayon parallelism only when there are enough pairs to amortize
    // thread overhead. The first SSI error aborts the whole boolean.
    let pair_results: Result<Vec<Option<SsiPairResult>>, BooleanError> = if pairs.len() >= 100 {
        pairs.par_iter().map(compute_ssi).collect()
    } else {
        pairs.iter().map(compute_ssi).collect()
    };
    let split_results: Vec<SsiPairResult> = pair_results?.into_iter().flatten().collect();
    split::trust_hole_chords(
        hole_chords
            .0
            .into_inner()
            .unwrap_or_else(|e| e.into_inner()),
        hole_chords
            .1
            .into_inner()
            .unwrap_or_else(|e| e.into_inner()),
    );

    // Merge results into HashMaps
    let mut splits_a: HashMap<FaceId, FaceSplits> = HashMap::default();
    let mut splits_b: HashMap<FaceId, FaceSplits> = HashMap::default();
    let mut any_real_crossing = false;

    for (face_a, results_a, face_b, results_b, real_crossing) in split_results {
        any_real_crossing |= real_crossing;
        if !results_a.is_empty() {
            splits_a.entry(face_a).or_default().extend(results_a);
        }
        if !results_b.is_empty() {
            splits_b.entry(face_b).or_default().extend(results_b);
        }
    }

    debug_bool!("\n--- Stage 2: SSI results ---");
    debug_bool!("Faces of A to split: {}", splits_a.len());
    debug_bool!("Faces of B to split: {}", splits_b.len());

    // No real crossings: the boundaries never cross, so the operands are
    // disjoint or nested (or merely touching, which `boundaries_touch`
    // detects and routes to the general pipeline for coincident-face
    // dedup). Resolving containment with two point queries avoids the
    // O(|A|·|B|) classify-everything stage below — the difference between
    // hours and seconds when unioning thousands of disjoint solids.
    // One-sided (phantom) splits are dropped in this case: they come from
    // infinite carrier curves crossing a single face and would only
    // fragment the result.
    if !any_real_crossing && !crate::no_crossing::boundaries_touch(&a, &b, &pairs) {
        if let Some(rel) = crate::no_crossing::resolve_containment(&a, &b, segments) {
            debug_bool!("No-crossing fast path: {:?}", rel);
            return Ok(crate::no_crossing::no_crossing_result(a, b, op, rel));
        }
    }

    // Every circle split of a spherical face after the first must CLIP an
    // already-trimmed patch (or punch a hole in it). Where the clip can't,
    // the whole-sphere split replaces the patch with two caps of the new
    // circle alone: the earlier trim is lost, the caps double-cover the
    // surface, and the result is a cracked shell or a silently missing
    // sphere. That is judged after the splits, from what the splitter
    // actually did, and the documented conservative result is returned
    // instead of garbage. The old gate predicted it from the circles
    // alone (any two that intersect) and condemned every sphere poking
    // through a box corner — three great circles the clip partitions into
    // octants exactly — to the mesh fallback and its jagged seams, while
    // waving through six DISJOINT circles that then lost the sphere.

    let sphere_circles_intersect =
        |solid: &BRepSolid, splits: &HashMap<FaceId, FaceSplits>| -> bool {
            for (face_id, list) in splits {
                if !solid.topology.faces.contains_key(*face_id)
                    || !split::is_spherical_face(solid, *face_id)
                {
                    continue;
                }
                let face = &solid.topology.faces[*face_id];
                let Some(sphere) = solid.geometry.surfaces[face.surface_index]
                    .as_any()
                    .downcast_ref::<vcad_kernel_geom::SphereSurface>()
                else {
                    continue;
                };
                // Each circle on the sphere is a cap: axis = unit(center_circle
                // − center_sphere)… for a great circle the offset is ~0, so use
                // the circle's plane normal instead; angular radius from the
                // chord.
                let caps: Vec<(vcad_kernel_math::Vec3, f64)> = list
                    .iter()
                    .filter_map(|(curve, _, _)| {
                        let (ssi::IntersectionCurve::Circle(c)
                        | ssi::IntersectionCurve::Ring(c, _)) = curve
                        else {
                            return None;
                        };
                        let off = c.center - sphere.center;
                        let axis = if off.norm() > 1e-9 {
                            off.normalize()
                        } else {
                            c.x_dir.into_inner().cross(c.y_dir.into_inner()).normalize()
                        };
                        let ang = (c.radius / sphere.radius).clamp(-1.0, 1.0).asin();
                        let ang = if off.norm() > 1e-9 && off.norm() > sphere.radius * ang.cos() {
                            std::f64::consts::PI - ang
                        } else {
                            ang
                        };
                        Some((axis, ang))
                    })
                    .collect();
                for i in 0..caps.len() {
                    for j in i + 1..caps.len() {
                        let (a1, t1) = caps[i];
                        let (a2, t2) = caps[j];
                        let gap = a1.dot(a2).clamp(-1.0, 1.0).acos();
                        let margin = 1e-6;
                        if gap > (t1 - t2).abs() + margin && gap + margin < t1 + t2 {
                            return true;
                        }
                    }
                }
            }
            false
        };
    // Intersecting circles are where the clip has to get every crossing
    // right; the sewn result is checked rather than trusted there.
    let sphere_circles_risky =
        sphere_circles_intersect(&a, &splits_a) || sphere_circles_intersect(&b, &splits_b);

    // Apply splits to both solids
    let mut sphere_split_unsound = false;
    // A tool outline is imprinted last, from the other solid's finished split.
    let (mut splits_a, mut splits_b) = (splits_a, splits_b);

    if op == BooleanOp::Difference {
        drop_cuts_of_walls_outside(&a, &b, &mut splits_a);
    }
    drop_cuts_off_face(&a, &b, &mut splits_a);
    drop_cuts_off_face(&b, &a, &mut splits_b);
    let outlines_a = take_section_outlines(&a, &b, &mut splits_a);
    let outlines_b = take_section_outlines(&b, &a, &mut splits_b);
    let tangles_a = take_tangles(&a, &b, &mut splits_a);
    let tangles_b = take_tangles(&b, &a, &mut splits_b);
    refused.few_facets = meets_few_facets(&a, &splits_a) || meets_few_facets(&b, &splits_b);
    let ovals_a = take_crossing_ovals(&a, &b, &mut splits_a);
    let ovals_b = take_crossing_ovals(&b, &a, &mut splits_b);
    let (cones_a, cones_b) = (cut_cones(&a, &splits_a), cut_cones(&b, &splits_b));
    let holes_a = take_partial_sections(&a, &b, &mut splits_a);
    let holes_b = take_partial_sections(&b, &a, &mut splits_b);
    let surfaces_of = |solid: &BRepSolid, holes: &[(FaceId, FaceSplits)]| -> Vec<usize> {
        holes
            .iter()
            .map(|(fid, _)| solid.topology.faces[*fid].surface_index)
            .collect()
    };
    let faces_of = |solid: &BRepSolid| solid.topology.faces.keys().collect();
    let (surfaces_a, before_a) = (surfaces_of(&a, &holes_a), faces_of(&a));
    let (surfaces_b, before_b) = (surfaces_of(&b, &holes_b), faces_of(&b));
    let planes_of = |solid: &BRepSolid, outlines: &[(FaceId, FaceSplits)]| -> Vec<_> {
        outlines
            .iter()
            .filter_map(|(fid, _)| face_plane(solid, *fid))
            .collect()
    };
    let (planes_a, planes_b) = (planes_of(&a, &outlines_a), planes_of(&b, &outlines_b));
    split_walls_at_outline_planes(&mut b, &mut splits_b, &planes_a);
    split_walls_at_outline_planes(&mut a, &mut splits_a, &planes_b);
    apply_splits_to_solid(
        &mut a,
        splits_a,
        segments,
        "A",
        &b,
        &mut sphere_split_unsound,
    );
    // Heal the T-junctions splitting leaves behind (stacked band pieces
    // partition shared vertical boundaries at different heights, a pinch
    // tangency stops one side's rim where the other continues). The
    // classification stage ray-casts against these post-split meshes, and
    // rays escaping through pre-repair cracks misclassify whole faces.
    crate::repair::repair_topology_fine(&mut a.topology, 1e-6);
    debug_bool!("\n--- Stage 2.5: After splits applied to A ---");
    debug_bool!("A now has {} faces", a.topology.faces.len());

    apply_splits_to_solid(
        &mut b,
        splits_b,
        segments,
        "B",
        &a,
        &mut sphere_split_unsound,
    );
    crate::repair::repair_topology_fine(&mut b.topology, 1e-6);
    // An outline is read off the other solid's edges, so those have to agree.
    if !outlines_a.is_empty() || !ovals_a.is_empty() {
        crate::repair::split_chords_at_arc_corners(&mut b.topology);
    }
    if !outlines_b.is_empty() || !ovals_b.is_empty() {
        crate::repair::split_chords_at_arc_corners(&mut a.topology);
    }

    for (fid, cuts) in outlines_a {
        if !imprint_section_outline(&mut a, fid, &cuts, &b) {
            let single = HashMap::from_iter([(fid, cuts)]);
            apply_splits_to_solid(&mut a, single, segments, "A", &b, &mut sphere_split_unsound);
        }
    }
    for (fid, cuts) in outlines_b {
        if !imprint_section_outline(&mut b, fid, &cuts, &a) {
            let single = HashMap::from_iter([(fid, cuts)]);
            apply_splits_to_solid(&mut b, single, segments, "B", &a, &mut sphere_split_unsound);
        }
    }
    for (fid, cuts) in tangles_a {
        if !imprint_tangle(&mut a, fid, &b) {
            let single = HashMap::from_iter([(fid, cuts)]);
            apply_splits_to_solid(&mut a, single, segments, "A", &b, &mut sphere_split_unsound);
        }
    }
    for (fid, cuts) in tangles_b {
        if !imprint_tangle(&mut b, fid, &a) {
            let single = HashMap::from_iter([(fid, cuts)]);
            apply_splits_to_solid(&mut b, single, segments, "B", &a, &mut sphere_split_unsound);
        }
    }
    for (fid, cuts) in ovals_a {
        if is_faceted_section(&cuts) {
            let wall = a.topology.faces[fid].surface_index;
            settle_facet_corners(&mut b, a.geometry.surfaces[wall].as_ref());
            settle_on_rims(&mut b, &a, fid);
            corners_on_seams(&mut b, &a, fid);
            // Planes of facets that end short of the wall: nothing cuts it.
            if edges_on_round_wall(&a, fid, &b).is_empty() {
                continue;
            }
        }
        if !imprint_on_round_wall(&mut a, fid, &cuts, &b)
            && !imprint_faceted_beside_plain(
                &mut a,
                fid,
                &cuts,
                &b,
                segments,
                "A",
                &mut sphere_split_unsound,
            )
        {
            if is_finely_faceted_section(&cuts) {
                refused.facets = true;
                return Ok(non_overlapping_boolean(solid_a, solid_b, op, segments));
            }
            let single = HashMap::from_iter([(fid, cuts)]);
            apply_splits_to_solid(&mut a, single, segments, "A", &b, &mut sphere_split_unsound);
        }
    }
    for (fid, cuts) in ovals_b {
        if is_faceted_section(&cuts) {
            let wall = b.topology.faces[fid].surface_index;
            settle_facet_corners(&mut a, b.geometry.surfaces[wall].as_ref());
            settle_on_rims(&mut a, &b, fid);
            corners_on_seams(&mut a, &b, fid);
            // Planes of facets that end short of the wall: nothing cuts it.
            if edges_on_round_wall(&b, fid, &a).is_empty() {
                continue;
            }
        }
        if !imprint_on_round_wall(&mut b, fid, &cuts, &a)
            && !imprint_faceted_beside_plain(
                &mut b,
                fid,
                &cuts,
                &a,
                segments,
                "B",
                &mut sphere_split_unsound,
            )
        {
            if is_finely_faceted_section(&cuts) {
                refused.facets = true;
                return Ok(non_overlapping_boolean(solid_a, solid_b, op, segments));
            }
            let single = HashMap::from_iter([(fid, cuts)]);
            apply_splits_to_solid(&mut b, single, segments, "B", &a, &mut sphere_split_unsound);
        }
    }
    finish_cone_pieces(&mut a, &cones_a, &b);
    finish_cone_pieces(&mut b, &cones_b, &a);
    for ((fid, cuts), surface) in holes_a.into_iter().zip(surfaces_a) {
        for piece in imprint_partial_sections(&mut a, fid, surface, &before_a, cuts, &b) {
            let single = HashMap::from_iter([piece]);
            apply_splits_to_solid(&mut a, single, segments, "A", &b, &mut sphere_split_unsound);
        }
    }
    for ((fid, cuts), surface) in holes_b.into_iter().zip(surfaces_b) {
        for piece in imprint_partial_sections(&mut b, fid, surface, &before_b, cuts, &a) {
            let single = HashMap::from_iter([piece]);
            apply_splits_to_solid(&mut b, single, segments, "B", &a, &mut sphere_split_unsound);
        }
    }
    crate::repair::repair_topology_fine(&mut a.topology, 1e-6);
    crate::repair::repair_topology_fine(&mut b.topology, 1e-6);

    if sphere_split_unsound {
        // Report it instead of silently returning the uncut operand: the
        // caller re-runs the boolean through the mesh fallback, which has
        // no such representational limit. Returning `A` unchanged for a
        // difference is exactly the silent no-op the hemispherical-socket
        // handoff hit (a Ø50 ball pocket that simply never appeared).
        debug_bool!("Sphere circle arrangement unrepresentable: reporting to caller");
        refused.sphere = true;
        return Ok(non_overlapping_boolean(solid_a, solid_b, op, segments));
    }

    // 3. Classify all faces (including split sub-faces)
    debug_bool!("\n--- Stage 3: Classification ---");
    debug_bool!("Solid A has {} faces after splits", a.topology.faces.len());
    debug_bool!("Solid B has {} faces after splits", b.topology.faces.len());

    // Tessellate each solid once and reuse for classification. Classification
    // probes sit ~1e-4 off split boundaries that were placed on the ANALYTIC
    // surfaces, so the point-in-mesh oracle needs far less chordal error than
    // the display tessellation: at 64 segments a 45mm cylinder's mesh is
    // ~0.05mm inside the true surface and boundary-adjacent slivers flip
    // classification (torr A1/A2 trim overshoot). The count must be FLAT
    // (one number for walls and caps alike — per-radius adaptivity leaves
    // 64-gon caps butted against 256-gon walls and the classification mesh
    // cracks along the shared circles), so pick it per boolean from the
    // largest curved radius across both operands: a 45mm part classifies at
    // the 256 cap (~4e-3mm sag) while a fillet-scale solid stays cheap.
    // Tessellate each solid once and reuse for classification. Use the
    // post-split solids so probes see the exact conformed boundary — but
    // fall back to the ORIGINAL solid's mesh when the split mesh's area
    // shows double coverage. A sphere fragmented by several plane circles
    // renders each fragment as a whole-band patch; the overlapping panels
    // flip ray parity so every interior probe reads Outside (torture
    // rand-062). Point-in-solid does not depend on the face partition, so
    // the unsplit mesh is a sound substitute in that failure mode.
    let mesh_area = |mesh: &vcad_kernel_tessellate::TriangleMesh| -> f64 {
        let mut total = 0.0;
        for t in 0..mesh.indices.len() / 3 {
            let p = |k: usize| {
                let i = mesh.indices[t * 3 + k] as usize;
                Point3::new(
                    mesh.vertices[i * 3] as f64,
                    mesh.vertices[i * 3 + 1] as f64,
                    mesh.vertices[i * 3 + 2] as f64,
                )
            };
            let (x, y, z) = (p(0), p(1), p(2));
            total += 0.5 * (y - x).cross(z - x).norm();
        }
        total
    };
    let cls_mesh = |split_solid: &BRepSolid, original: &BRepSolid| {
        let split_mesh = tessellate_brep(split_solid, segments);
        let original_mesh = tessellate_brep(original, segments);
        // Splitting cannot grow the boundary area; a markedly larger split
        // mesh means fragments tessellated with overlapping coverage.
        if mesh_area(&split_mesh) > 1.05 * mesh_area(&original_mesh) {
            original_mesh
        } else {
            split_mesh
        }
    };
    let mesh_b = cls_mesh(&b, solid_b);
    let mesh_a = cls_mesh(&a, solid_a);
    #[cfg(feature = "debug-boolean")]
    {
        let open = |mesh: &vcad_kernel_tessellate::TriangleMesh| -> usize {
            let quantum = 1e-5;
            let vkey = |vi: usize| -> [i64; 3] {
                let mut k = [0i64; 3];
                for c in 0..3 {
                    k[c] = (mesh.vertices[vi * 3 + c] as f64 / quantum).round() as i64;
                }
                k
            };
            let mut net: vcad_kernel_math::hash::HashMap<([i64; 3], [i64; 3]), i64> =
                vcad_kernel_math::hash::HashMap::default();
            for t in 0..mesh.indices.len() / 3 {
                for k in 0..3 {
                    let x = vkey(mesh.indices[t * 3 + k] as usize);
                    let y = vkey(mesh.indices[t * 3 + (k + 1) % 3] as usize);
                    if x == y {
                        continue;
                    }
                    if x < y {
                        *net.entry((x, y)).or_default() += 1;
                    } else {
                        *net.entry((y, x)).or_default() -= 1;
                    }
                }
            }
            let mut locs: Vec<_> = net
                .iter()
                .filter(|(_, &n)| n != 0)
                .map(|((x, y), _)| (*x, *y))
                .collect();
            locs.sort();
            for (x, y) in locs.iter().take(12) {
                debug_bool!(
                    "    open ({:.4},{:.4},{:.4})->({:.4},{:.4},{:.4})",
                    x[0] as f64 * quantum,
                    x[1] as f64 * quantum,
                    x[2] as f64 * quantum,
                    y[0] as f64 * quantum,
                    y[1] as f64 * quantum,
                    y[2] as f64 * quantum
                );
            }
            net.values().map(|n| n.unsigned_abs() as usize).sum()
        };
        debug_bool!(
            "post-split meshes: A open={} B open={}",
            open(&mesh_a),
            open(&mesh_b)
        );
        let area = |mesh: &vcad_kernel_tessellate::TriangleMesh| -> f64 {
            let mut total = 0.0;
            for t in 0..mesh.indices.len() / 3 {
                let p = |k: usize| {
                    let i = mesh.indices[t * 3 + k] as usize;
                    Point3::new(
                        mesh.vertices[i * 3] as f64,
                        mesh.vertices[i * 3 + 1] as f64,
                        mesh.vertices[i * 3 + 2] as f64,
                    )
                };
                let (x, y, z) = (p(0), p(1), p(2));
                total += 0.5 * (y - x).cross(&(z - x)).norm();
            }
            total
        };
        debug_bool!(
            "post-split mesh areas: A={:.2} tris={} B={:.2} tris={}",
            area(&mesh_a),
            mesh_a.indices.len() / 3,
            area(&mesh_b),
            mesh_b.indices.len() / 3
        );
        let params = vcad_kernel_tessellate::TessellationParams::from_segments(segments);
        for (fid, _kind, fmesh) in vcad_kernel_tessellate::tessellate_brep_by_face(&a, &params) {
            let step: Vec<f64> = fmesh
                .vertices
                .chunks(3)
                .take(4)
                .map(|c| (c[1] as f64).atan2(c[0] as f64))
                .collect();
            debug_bool!(
                "  A face {:?}: {} tris, first angles {:?}",
                fid,
                fmesh.indices.len() / 3,
                step
            );
        }
    }
    let mut classes_a = classify::classify_all_faces_with_mesh(&a, &b, &mesh_b);
    let mut classes_b = classify::classify_all_faces_with_mesh(&b, &a, &mesh_a);
    if cut_half_flush_faces(op, &mut a, &classes_a, &mut b, &classes_b) {
        classes_a = classify::classify_all_faces_with_mesh(&a, &b, &mesh_b);
        classes_b = classify::classify_all_faces_with_mesh(&b, &a, &mesh_a);
    }

    // Debug-only dumps. `face_sample_point` is the expensive part of
    // classification (it scores many candidates per face), and these loops
    // run it on every face of both operands again just to print — keep
    // them out of non-debug builds (on the puck enclosure they were ~2/3
    // of each boolean's wall time).
    #[cfg(feature = "debug-boolean")]
    {
        debug_bool!("\nClassification of A faces:");
        for (fid, _class) in &classes_a {
            let _sample = classify::face_sample_point(&a, *fid);
            let face = &a.topology.faces[*fid];
            let _surf = &a.geometry.surfaces[face.surface_index];
            debug_bool!(
                "  {:?}: {:?} sample=({:.2},{:.2},{:.2}) -> {:?}",
                fid,
                _surf.surface_type(),
                _sample.x,
                _sample.y,
                _sample.z,
                _class
            );
        }
        debug_bool!("\nClassification of B faces:");
        for (fid, _class) in &classes_b {
            let _sample = classify::face_sample_point(&b, *fid);
            debug_bool!(
                "  {:?}: sample=({:.2},{:.2},{:.2}) -> {:?}",
                fid,
                _sample.x,
                _sample.y,
                _sample.z,
                _class
            );
        }
    }

    // 4. Select and sew
    let (keep_a, keep_b, reverse_b) = classify::select_faces(op, &classes_a, &classes_b);

    #[cfg(feature = "debug-boolean")]
    {
        debug_bool!("\n--- Stage 4: Selection (op={:?}) ---", op);
        debug_bool!("Keep {} A faces:", keep_a.len());
        for fid in &keep_a {
            let face = &a.topology.faces[*fid];
            let _surf = &a.geometry.surfaces[face.surface_index];
            let _sample = classify::face_sample_point(&a, *fid);
            debug_bool!(
                "  {:?}: {:?} sample=({:.2},{:.2},{:.2})",
                fid,
                _surf.surface_type(),
                _sample.x,
                _sample.y,
                _sample.z
            );
        }
        debug_bool!("Keep {} B faces (reverse_b={}):", keep_b.len(), reverse_b);
        for fid in &keep_b {
            let face = &b.topology.faces[*fid];
            let _surf = &b.geometry.surfaces[face.surface_index];
            let _sample = classify::face_sample_point(&b, *fid);
            debug_bool!(
                "  {:?}: {:?} sample=({:.2},{:.2},{:.2})",
                fid,
                _surf.surface_type(),
                _sample.x,
                _sample.y,
                _sample.z
            );
        }
    }

    let result = sew::sew_faces(&a, &keep_a, &b, &keep_b, reverse_b, 1e-6);

    // A crossing the clip mis-traced shows as a crack in the sewn shell.
    // Fail closed exactly like an unsound split: the caller re-runs it
    // through the mesh fallback.
    // A closed shell can still be the wrong solid (a grazing corner's two
    // tiny circles flipping the big patch): bound its volume by the
    // operands' too.
    if sphere_circles_risky && sphere_result_implausible(&result, solid_a, solid_b, op, segments) {
        debug_bool!("Sphere arrangement left a cracked or wrong shell: reporting to caller");
        refused.sphere = true;
        return Ok(non_overlapping_boolean(solid_a, solid_b, op, segments));
    }

    debug_bool!("\n--- Stage 5: Result ---");
    debug_bool!("Result solid has {} faces", result.topology.faces.len());
    debug_bool!("========== BREP BOOLEAN END ==========\n");

    Ok(BooleanResult::BRep(Box::new(result)))
}

/// Whether any point of the segment lies in the box.
fn segment_meets_box(from: &Point3, to: &Point3, bounds: &bbox::Aabb3) -> bool {
    let run = *to - *from;
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    for (p, d, lo, hi) in [
        (from.x, run.x, bounds.min.x, bounds.max.x),
        (from.y, run.y, bounds.min.y, bounds.max.y),
        (from.z, run.z, bounds.min.z, bounds.max.z),
    ] {
        if d.abs() < 1e-12 {
            if p < lo || p > hi {
                return false;
            }
            continue;
        }
        let (s, t) = ((lo - p) / d, (hi - p) / d);
        enter = enter.max(s.min(t));
        leave = leave.min(s.max(t));
    }
    enter <= leave
}

/// Whether a sewn result is cracked or its volume escapes the bounds the
/// operands impose on `op`.
fn sphere_result_implausible(
    result: &BRepSolid,
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    segments: u32,
) -> bool {
    let report = crate::validate::mesh_report(&tessellate_brep(result, segments));
    if report.open_edges > 0 {
        return true;
    }
    let va = crate::validate::mesh_report(&tessellate_brep(solid_a, segments)).signed_volume;
    let vb = crate::validate::mesh_report(&tessellate_brep(solid_b, segments)).signed_volume;
    let v = report.signed_volume;
    let slack = 1e-2 * va.abs().max(vb.abs());
    let hi = match op {
        BooleanOp::Union => va + vb,
        BooleanOp::Difference => va,
        BooleanOp::Intersection => va.min(vb),
    };
    v < -slack || v > hi + slack
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use vcad_kernel_geom::Line3d;
    use vcad_kernel_primitives::make_cylinder;

    /// The stator board against the back iron in `motor-assembly-v3`: its
    /// faceted outline is inscribed in the iron's rim, so its walls cut a
    /// chord off the cap per side. Each chord adds one piece. A sliver whose
    /// corners landed on the true circle once read as a whole disk, and every
    /// later chord then doubled the pieces. Few enough chords that a
    /// regression fails here rather than exhausting memory.
    #[test]
    fn rim_chords_add_one_piece_each() {
        const RADIUS: f64 = 35.0;
        const SIDES: usize = 64;
        const CHORDS: usize = 12;

        let mut solid = make_cylinder(RADIUS, 10.0, 64);
        crate::freeze::freeze_circle_loops(&mut solid, 64);
        let (cap, _) = solid
            .topology
            .faces
            .iter()
            .find(|(fid, face)| {
                split::is_circular_disk_face(&solid, *fid)
                    && solid.topology.loop_half_edges(face.outer_loop).all(|he| {
                        let v = solid.topology.half_edges[he].origin;
                        solid.topology.vertices[v].point.z.abs() < 1e-9
                    })
            })
            .expect("frozen bottom cap");

        // Rounded as the board outline is, so corners sit just off the circle.
        let corner = |i: usize| {
            let a = i as f64 * TAU / SIDES as f64;
            let round = |c: f64| (c * 1e4).round() / 1e4;
            Point3::new(round(RADIUS * a.cos()), round(RADIUS * a.sin()), 0.0)
        };
        let cuts: FaceSplits = (0..CHORDS)
            .map(|i| {
                let (p, q) = (corner(i), corner(i + 1));
                (
                    ssi::IntersectionCurve::Line(Line3d::from_points(p, q)),
                    p,
                    q,
                )
            })
            .collect();

        let before = solid.topology.faces.len();
        let other = make_cylinder(1.0, 1.0, 64);
        let mut unsound = false;
        apply_splits_to_solid(
            &mut solid,
            HashMap::from_iter([(cap, cuts)]),
            64,
            "A",
            &other,
            &mut unsound,
        );
        let added = solid.topology.faces.len() - before;
        assert!(
            added <= CHORDS,
            "{CHORDS} chords added {added} faces to the cap"
        );
    }
}
