//! Trim intersection curves to face domains.
//!
//! After SSI produces an intersection curve between two surfaces,
//! we need to clip it to the actual bounded region of each face.
//! This module tests whether points lie inside a face's trim loops
//! and finds the parameter ranges where the curve enters/exits the face.
//!
//! # Important Implementation Note: Line Trimming Range
//!
//! When trimming a line to a face, we must compute the parameter range (t_min, t_max)
//! based on where the line actually intersects the face's AABB, NOT based on the
//! face's size divided by direction length.
//!
//! ## The Bug That Was Fixed
//!
//! SSI (Surface-Surface Intersection) computes a line between two planes. The line's
//! origin is set to the intersection of the planes' origins, which can be FAR from
//! the actual faces being intersected.
//!
//! Example: Plate at Y=6, Hole face at Z=36
//! - SSI line origin: (0, 6, 36) - at X=0
//! - Hole face X range: [34, 46]
//! - Direction: (-1, 0, 0)
//!
//! Old (buggy) approach:
//! - Face extent ≈ 17.7, direction length = 1.0
//! - t_range = 17.7 * 2 ≈ 35.5
//! - Sampled t from -35.5 to +35.5
//! - Points sampled: X from 35.5 to -35.5
//! - MISSED the face entirely (X=\[34,46\] requires t≈-34 to -46)
//!
//! Fixed approach:
//! - Use ray-AABB intersection to find t values where line enters/exits face bounds
//! - For X: t = (34 - 0) / (-1) = -34, t = (46 - 0) / (-1) = -46
//! - Sample t from -46 to -34 (with padding)
//! - Correctly covers the face
//!
//! This bug caused hole wall faces (Z=24, Z=36) to not be split at Y=0 and Y=6,
//! resulting in the entire Z face being classified as Outside instead of having
//! a middle strip (Y=0 to Y=6) classified as Inside.

use vcad_kernel_geom::Surface;
use vcad_kernel_math::{Point2, Point3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::FaceId;

use crate::bbox;
use crate::ssi::IntersectionCurve;

macro_rules! trim_dbg {
    ($($arg:tt)*) => {
        if std::env::var("VCAD_CLS_DEBUG").is_ok() {
            eprintln!($($arg)*);
        }
    };
}

/// A trimmed segment of an intersection curve, expressed as a parameter range.
#[derive(Debug, Clone)]
pub struct TrimmedSegment {
    /// Start parameter on the intersection curve.
    pub t_start: f64,
    /// End parameter on the intersection curve.
    pub t_end: f64,
}

/// Test if a 2D point is inside a closed polygon using exact predicates.
///
/// Uses Shewchuk's exact orient2d predicate for robust crossing detection.
/// `polygon` is a sequence of vertices forming a closed loop (last connects to first).
/// Returns true if the point is inside or on the boundary of the polygon.
pub fn point_in_polygon(point: &Point2, polygon: &[Point2]) -> bool {
    use vcad_kernel_math::predicates::{orient2d, point_on_segment_2d, Sign};

    let n = polygon.len();
    if n < 3 {
        return false;
    }

    let mut crossings = 0i32;

    for i in 0..n {
        let j = (i + 1) % n;
        let a = &polygon[i];
        let b = &polygon[j];

        // Check if point is exactly on this edge (using exact predicate)
        if point_on_segment_2d(point, a, b) {
            return true; // On boundary = inside
        }

        // Crossing number algorithm using orient2d:
        // Cast a ray from point in +X direction and count crossings
        //
        // Edge crosses ray if:
        // 1. One endpoint is strictly above the ray (y > point.y) and
        //    one is at or below (y <= point.y)
        // 2. The edge crosses to the right of the point (determined by orient2d)

        let y_a = a.y;
        let y_b = b.y;

        // Check if the edge straddles the horizontal line y = point.y
        let a_below = y_a <= point.y;
        let b_below = y_b <= point.y;

        if a_below != b_below {
            // Edge straddles the ray - check if crossing is to the right
            // orient2d(a, b, point):
            //   Positive: point is to the left of line a->b
            //   Negative: point is to the right of line a->b
            //   Zero: point is on the line (handled above)
            let orientation = orient2d(a, b, point);

            // If a is below and b is above (upward crossing):
            //   count if point is to the left of edge (orientation > 0)
            // If a is above and b is below (downward crossing):
            //   count if point is to the right of edge (orientation < 0)
            if a_below {
                // Upward crossing
                if orientation == Sign::Positive {
                    crossings += 1;
                }
            } else {
                // Downward crossing
                if orientation == Sign::Negative {
                    crossings -= 1;
                }
            }
        }
    }

    // Inside if net crossings is non-zero (winding number != 0)
    crossings != 0
}

/// Test if a 3D point on a surface lies inside a face's boundary.
///
/// Projects the point into the face's (u,v) parameter space and tests
/// against the face's trim loops.
pub fn point_in_face(brep: &BRepSolid, face_id: FaceId, point_3d: &Point3) -> bool {
    FaceProbe::new(brep, face_id).contains(point_3d)
}

/// A face to test many points against: what the test needs of the face's
/// outline is worked out once, when the first point asks for it.
pub(crate) struct FaceProbe<'a> {
    brep: &'a BRepSolid,
    face_id: FaceId,
    /// Corners of the outer loop.
    outer: Vec<Point3>,
    /// The corners with near-duplicates dropped.
    unique: std::cell::OnceCell<Vec<Point3>>,
    /// Whether a round wall or cone runs between two level rims all the way
    /// round.
    full_band: std::cell::OnceCell<bool>,
    /// The face as a band all the way round, if it is one.
    band: std::cell::OnceCell<Option<crate::cyl_band::FullWrap>>,
    outline: std::cell::OnceCell<UvOutline>,
}

/// A face's loops in its surface's parameters, unwrapped at the cuts.
struct UvOutline {
    outer: Vec<Point2>,
    inner: Vec<Vec<Point2>>,
    u_cut: f64,
    v_cut: f64,
}

impl<'a> FaceProbe<'a> {
    pub(crate) fn new(brep: &'a BRepSolid, face_id: FaceId) -> Self {
        let topo = &brep.topology;
        let outer = topo
            .loop_half_edges(topo.faces[face_id].outer_loop)
            .map(|he_id| topo.vertices[topo.half_edges[he_id].origin].point)
            .collect();
        Self {
            brep,
            face_id,
            outer,
            unique: std::cell::OnceCell::new(),
            full_band: std::cell::OnceCell::new(),
            band: std::cell::OnceCell::new(),
            outline: std::cell::OnceCell::new(),
        }
    }

    /// Whether a point on the face's surface lies on the face.
    pub(crate) fn contains(&self, point_3d: &Point3) -> bool {
        let r = self.contains_inner(point_3d);
        if !r && std::env::var("VCAD_PIF_DEBUG").is_ok() {
            eprintln!("pif FALSE {:?} p {point_3d:?}", self.face_id);
        }
        r
    }

    fn unique(&self) -> &[Point3] {
        self.unique
            .get_or_init(|| dedup_positions(&self.outer, 1e-6))
    }

    /// Whether both rims of a band go all the way round, or leave out a
    /// sector. Going along the outline, the first turns twice by a full turn,
    /// less a step per rim if the rim's first corner isn't listed again.
    fn outline_goes_all_round(&self) -> bool {
        use std::f64::consts::{PI, TAU};
        let topo = &self.brep.topology;
        let surface = &self.brep.geometry.surfaces[topo.faces[self.face_id].surface_index];
        let us = project_points_to_uv(surface.as_ref(), &self.outer);
        let turns = us.iter().zip(us.iter().cycle().skip(1)).map(|(a, b)| {
            let turn = (b.x - a.x).rem_euclid(TAU);
            turn.min(TAU - turn)
        });
        let (total, widest) = turns.fold((0.0, 0.0_f64), |(t, w), turn| (t + turn, w.max(turn)));
        (4.0 * PI - total) / 2.0 <= widest * 1.01
    }

    fn full_wrap_contains(&self, p: &Point3) -> Option<bool> {
        self.band
            .get_or_init(|| crate::cyl_band::FullWrap::of(self.brep, self.face_id))
            .as_ref()
            .map(|band| band.contains(p))
    }

    /// The loops of a face whose `u` runs round.
    fn unwrapped_outline(&self) -> &UvOutline {
        self.outline.get_or_init(|| {
            let topo = &self.brep.topology;
            let face = &topo.faces[self.face_id];
            let surface = &self.brep.geometry.surfaces[face.surface_index];
            let outer_uv = project_points_to_uv(surface.as_ref(), &self.outer);
            let (outer, u_cut) = unwrap_cylindrical_loop(&outer_uv);
            let inner = face
                .inner_loops
                .iter()
                .map(|&inner_loop_id| {
                    let inner_verts: Vec<Point3> = topo
                        .loop_half_edges(inner_loop_id)
                        .map(|he_id| topo.vertices[topo.half_edges[he_id].origin].point)
                        .collect();
                    let inner_uv = project_points_to_uv(surface.as_ref(), &inner_verts);
                    unwrap_cylindrical_loop_with_cut(&inner_uv, u_cut)
                })
                .collect();
            UvOutline {
                outer,
                inner,
                u_cut,
                v_cut: 0.0,
            }
        })
    }

    fn contains_inner(&self, point_3d: &Point3) -> bool {
        let (brep, face_id) = (self.brep, self.face_id);
        let topo = &brep.topology;
        let face = &topo.faces[face_id];
        let surface = &brep.geometry.surfaces[face.surface_index];

        // The outer loop vertices in 3D
        let outer_verts_3d = &self.outer;

        // Special case: circular face (e.g., cylinder cap with single circular edge)
        // The loop has only 1 vertex (the seam point), so check using 3D circle geometry
        if outer_verts_3d.len() == 1 {
            // This is likely a circular cap face
            // Get the face's 3D curve (should be a circle)
            let half_edges: Vec<_> = topo.loop_half_edges(face.outer_loop).collect();
            if !half_edges.is_empty() {
                // Try to find the associated 3D curve
                // For now, use a simpler approach: assume it's a disk centered at the surface origin
                if let Some(plane) = surface.as_any().downcast_ref::<vcad_kernel_geom::Plane>() {
                    // Project point onto the plane
                    let d = point_3d - plane.origin;
                    let dist_along_normal = d.dot(plane.normal_dir.as_ref());

                    // If point is not on the plane (within tolerance), it's outside
                    if dist_along_normal.abs() > 1e-4 {
                        return false;
                    }

                    // Get the circle radius from the vertex position
                    let seam_vert = outer_verts_3d[0];
                    let center_to_seam = seam_vert - plane.origin;
                    let radius = center_to_seam.norm();

                    // Check if point is within the outer circle
                    let center_to_point = point_3d - plane.origin;
                    let dist_from_center = (center_to_point
                        - dist_along_normal * plane.normal_dir.into_inner())
                    .norm();

                    if dist_from_center > radius + 1e-6 {
                        return false;
                    }

                    // Also check inner loops — point must not be inside any hole.
                    // Each inner loop is also a circle (from boolean operations).
                    for &inner_loop in &face.inner_loops {
                        let inner_verts: Vec<Point3> = topo
                            .loop_half_edges(inner_loop)
                            .map(|he_id| topo.vertices[topo.half_edges[he_id].origin].point)
                            .collect();
                        if inner_verts.len() == 1 {
                            // Degenerate circular inner loop
                            let iv = inner_verts[0];
                            let inner_r = (iv - plane.origin).norm();
                            if dist_from_center < inner_r - 1e-6 {
                                return false; // strictly inside a hole
                            }
                        } else if inner_verts.len() >= 3 {
                            // Polygonal inner loop — project to 2D and check containment
                            let normal = plane.normal_dir.into_inner();
                            let x_axis = if radius > 1e-12 {
                                center_to_seam.normalize()
                            } else {
                                *plane.x_dir.as_ref()
                            };
                            let y_axis = normal.cross(x_axis);
                            let pt_2d = Point2::new(
                                center_to_point.dot(x_axis),
                                center_to_point.dot(y_axis),
                            );
                            let poly_2d: Vec<Point2> = inner_verts
                                .iter()
                                .map(|v| {
                                    let d = v - plane.origin;
                                    Point2::new(d.dot(x_axis), d.dot(y_axis))
                                })
                                .collect();
                            // Ray-casting point-in-polygon
                            if point_in_polygon(&pt_2d, &poly_2d) {
                                return false; // inside a hole
                            }
                        }
                    }

                    return true;
                }
            }
            // If we can't determine the circle, conservatively return true
            return true;
        }

        // Special case: an untrimmed sphere. Its outer loop is the seam cycle
        // (south pole, seam up, north pole, seam down): four half-edges over
        // only two distinct positions, which is not a polygon. Counted by
        // POSITION — counting half-edges (4) sent every untrimmed sphere on to
        // the UV-polygon test below, which reads the degenerate cycle as a
        // sliver along the seam and answered "outside" everywhere else on the
        // sphere. Check the point against the sphere itself (and its holes).
        // Only a sphere asks this, so only a sphere pays for it.
        if surface.surface_type() == vcad_kernel_geom::SurfaceKind::Sphere
            && dedup_positions(outer_verts_3d, 1e-9).len() <= 2
        {
            if let Some(sph) = surface
                .as_any()
                .downcast_ref::<vcad_kernel_geom::SphereSurface>()
            {
                let dist = (*point_3d - sph.center).norm();
                // Point must be on the sphere surface (within tolerance)
                if (dist - sph.radius).abs() > 1e-4 {
                    return false;
                }

                // Check inner loops — point must not be inside any hole.
                // Inner loops on sphere faces are circles from boolean intersections.
                for &inner_loop in &face.inner_loops {
                    let inner_verts: Vec<Point3> = topo
                        .loop_half_edges(inner_loop)
                        .map(|he_id| topo.vertices[topo.half_edges[he_id].origin].point)
                        .collect();
                    if inner_verts.len() >= 3 {
                        // Polygonal inner loop (circle approximated with segments).
                        // Compute the hole's centroid and max radius as exclusion zone.
                        let n = inner_verts.len() as f64;
                        let hole_center = Point3::new(
                            inner_verts.iter().map(|v| v.x).sum::<f64>() / n,
                            inner_verts.iter().map(|v| v.y).sum::<f64>() / n,
                            inner_verts.iter().map(|v| v.z).sum::<f64>() / n,
                        );
                        let hole_radius = inner_verts
                            .iter()
                            .map(|v| (*v - hole_center).norm())
                            .fold(0.0f64, f64::max);
                        // Use angular distance on the sphere for containment:
                        // compute the angle subtended from center between point and hole center
                        let to_point = (*point_3d - sph.center).normalize();
                        let to_hole = (hole_center - sph.center).normalize();
                        let angle = to_point.dot(to_hole).clamp(-1.0, 1.0).acos();
                        let hole_angle = (hole_radius / sph.radius).clamp(0.0, 1.0).asin();
                        if angle < hole_angle - 1e-6 {
                            return false; // inside a hole
                        }
                    }
                }

                return true;
            }
        }

        // Project the test point to UV
        let test_uv = project_point_to_uv(surface.as_ref(), point_3d);

        // Special handling for cylindrical surfaces
        // A standard cylinder lateral face has only 2 unique vertices (seam top/bottom)
        // which don't form a proper polygon. Instead, check V range and U wrap.
        if surface.surface_type() == vcad_kernel_geom::SurfaceKind::Cylinder {
            // Get unique vertices by position
            let unique_verts = self.unique();

            // A frozen full-wrap wall (crate::freeze rewrote the analytic seam
            // loop into two dense canonical rings) also spans the full U range:
            // every vertex sits on one of two v-levels and the u samples cover
            // the whole circle with no gap. The general UV-polygon fallback
            // cannot represent that annular domain (any seam cut tears the
            // rings into a self-overlapping polygon), so route it through the
            // same V-range test as the analytic 2-vertex loop.
            let frozen_full_band = *self.full_band.get_or_init(|| {
                std::env::var("VCAD_NO_VBAND").is_err()
                    && unique_verts.len() >= 8
                    && self.outline_goes_all_round()
                    && surface
                        .as_any()
                        .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
                        .is_some_and(|cyl| {
                            let axis = cyl.axis.as_ref();
                            let vs: Vec<f64> = unique_verts
                                .iter()
                                .map(|p| (*p - cyl.center).dot(axis))
                                .collect();
                            let v_min = vs.iter().cloned().fold(f64::INFINITY, f64::min);
                            let v_max = vs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                            if v_max - v_min < 1e-9 {
                                return false;
                            }
                            if !vs
                                .iter()
                                .all(|v| (v - v_min).abs() < 1e-6 || (v - v_max).abs() < 1e-6)
                            {
                                return false;
                            }
                            let ref_dir = cyl.ref_dir.as_ref();
                            let y_dir = axis.cross(ref_dir);
                            let mut us: Vec<f64> = unique_verts
                                .iter()
                                .map(|p| {
                                    let d = *p - cyl.center;
                                    let u = d.dot(y_dir).atan2(d.dot(ref_dir));
                                    if u < 0.0 {
                                        u + 2.0 * std::f64::consts::PI
                                    } else {
                                        u
                                    }
                                })
                                .collect();
                            us.sort_by(|a, b| a.partial_cmp(b).unwrap());
                            let mut max_gap = us[0] + 2.0 * std::f64::consts::PI - us[us.len() - 1];
                            for w in us.windows(2) {
                                max_gap = max_gap.max(w[1] - w[0]);
                            }
                            max_gap < std::f64::consts::FRAC_PI_2
                        })
            });

            // If we have only 2 unique vertices (standard full cylinder lateral face)
            // then the face spans the full U range and we only need to check V
            if unique_verts.len() == 2 || frozen_full_band {
                // Get V range from the two seam vertices
                if let Some(cyl) = surface
                    .as_any()
                    .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
                {
                    let vs: Vec<f64> = unique_verts
                        .iter()
                        .map(|p| (*p - cyl.center).dot(cyl.axis.as_ref()))
                        .collect();
                    let v_min = vs.iter().cloned().fold(f64::INFINITY, f64::min);
                    let v_max = vs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                    let test_v = test_uv.y; // V coordinate

                    // For a full cylinder, just check V is in range
                    let in_v_range = test_v >= v_min - 1e-6 && test_v <= v_max + 1e-6;

                    // Check inner loops (holes) on cylindrical faces
                    if in_v_range && !face.inner_loops.is_empty() {
                        let ref_dir = cyl.ref_dir.as_ref();
                        let y_dir = cyl.axis.as_ref().cross(ref_dir);
                        for &inner_loop_id in &face.inner_loops {
                            let inner_verts: Vec<Point3> = topo
                                .loop_half_edges(inner_loop_id)
                                .map(|he_id| topo.vertices[topo.half_edges[he_id].origin].point)
                                .collect();
                            if inner_verts.is_empty() {
                                continue;
                            }
                            // Project inner loop vertices to UV
                            let inner_uv: Vec<Point2> = inner_verts
                                .iter()
                                .map(|v| {
                                    let d = v - cyl.center;
                                    let u = d.dot(y_dir).atan2(d.dot(ref_dir));
                                    let u = if u < 0.0 {
                                        u + 2.0 * std::f64::consts::PI
                                    } else {
                                        u
                                    };
                                    let v_coord = d.dot(cyl.axis.as_ref());
                                    Point2::new(u, v_coord)
                                })
                                .collect();
                            if inner_uv.len() >= 3 {
                                // Unwrap U coordinates to avoid seam issues
                                let (inner_unwrapped, seam_cut) =
                                    unwrap_cylindrical_loop(&inner_uv);
                                let test_unwrapped = unwrap_cylindrical_uv(&test_uv, seam_cut);
                                if point_in_polygon(&test_unwrapped, &inner_unwrapped) {
                                    return false; // inside a hole
                                }
                            }
                        }
                    }

                    return in_v_range;
                }
            }

            // A full-wrap band whose rims are NOT constant-v (a bore wall
            // bounded by a crossing bore's Steinmetz arc, or by an oblique
            // cut) is the same annular domain the frozen-band test above
            // handles, and the UV polygon below cannot represent it either:
            // the seam cut tears it, and most of the band reads as outside.
            // Measured on a bore wall crossed by an equal-radius bore: a
            // generator spanning x 22.6..40 on the face trimmed to 22.6..23.3.
            // Test it against its own two chains instead.
            if unique_verts.len() >= 8 && face.inner_loops.is_empty() {
                if let Some(inside) = self.full_wrap_contains(point_3d) {
                    return inside;
                }
            }

            // Fall through to general polygon test for partial cylinder faces
            let UvOutline {
                outer: outer_uv,
                inner: inner_uv,
                u_cut,
                ..
            } = self.unwrapped_outline();
            let test_uv = unwrap_cylindrical_uv(&test_uv, *u_cut);

            if !point_in_polygon(&test_uv, outer_uv)
                && !near_polygon_boundary(&test_uv, outer_uv, 1e-7)
            {
                trim_dbg!(
                    "pif-cyl generic FALSE: test {:?} outer {:?}",
                    test_uv,
                    &outer_uv[..outer_uv.len().min(8)]
                );
                return false;
            }
            for inner_uv in inner_uv {
                if point_in_polygon(&test_uv, inner_uv)
                    && !near_polygon_boundary(&test_uv, inner_uv, 1e-7)
                {
                    return false;
                }
            }
            return true;
        }

        // Special handling for conical surfaces (similar to cylinder but with v-dependent radius)
        if surface.surface_type() == vcad_kernel_geom::SurfaceKind::Cone {
            let unique_verts = self.unique();

            // A frozen full band (dense canonical rims from freeze_circle_loops)
            // spans the whole turn just like the analytic ≤2-vertex seam loop:
            // every vertex sits on one of two rims and the u coverage has no
            // wide gap. Mirrors the cylinder branch's detection above.
            let frozen_full_band = *self.full_band.get_or_init(|| {
                unique_verts.len() > 2
                    && self.outline_goes_all_round()
                    && surface
                        .as_any()
                        .downcast_ref::<vcad_kernel_geom::ConeSurface>()
                        .map(|cone| {
                            let ca = cone.half_angle.cos();
                            let axis = *cone.axis.as_ref();
                            let vs: Vec<f64> = unique_verts
                                .iter()
                                .map(|p| (*p - cone.apex).dot(axis) / ca)
                                .collect();
                            let v_min = vs.iter().cloned().fold(f64::INFINITY, f64::min);
                            let v_max = vs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                            if v_max - v_min < 1e-9
                                || !vs
                                    .iter()
                                    .all(|v| (v - v_min).abs() < 1e-6 || (v - v_max).abs() < 1e-6)
                            {
                                return false;
                            }
                            let ref_dir = cone.ref_dir.as_ref();
                            let y_dir = axis.cross(ref_dir);
                            let mut us: Vec<f64> = unique_verts
                                .iter()
                                .filter_map(|p| {
                                    let d = *p - cone.apex;
                                    let d_perp = d - d.dot(axis) * axis;
                                    if d_perp.norm() < 1e-9 {
                                        return None;
                                    }
                                    let u = d_perp.dot(y_dir).atan2(d_perp.dot(ref_dir));
                                    Some(if u < 0.0 {
                                        u + 2.0 * std::f64::consts::PI
                                    } else {
                                        u
                                    })
                                })
                                .collect();
                            if us.len() < 3 {
                                return false;
                            }
                            us.sort_by(|a, b| a.partial_cmp(b).unwrap());
                            let mut max_gap = us[0] + 2.0 * std::f64::consts::PI - us[us.len() - 1];
                            for w in us.windows(2) {
                                max_gap = max_gap.max(w[1] - w[0]);
                            }
                            max_gap < std::f64::consts::FRAC_PI_2
                        })
                        .unwrap_or(false)
            });

            // Full cone lateral face: check V range only
            if unique_verts.len() <= 2 || frozen_full_band {
                if let Some(cone) = surface
                    .as_any()
                    .downcast_ref::<vcad_kernel_geom::ConeSurface>()
                {
                    let ca = cone.half_angle.cos();
                    let v_values: Vec<f64> = unique_verts
                        .iter()
                        .map(|p| {
                            let d = *p - cone.apex;
                            d.dot(cone.axis.as_ref()) / ca
                        })
                        .collect();
                    let v_min = v_values.iter().cloned().fold(f64::INFINITY, f64::min);
                    let v_max = v_values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                    let test_v = test_uv.y;
                    return test_v >= v_min - 1e-6 && test_v <= v_max + 1e-6;
                }
            }

            // All the way round with a section cut out of a rim: its own two
            // chains bound it (as on the cylinder above).
            if unique_verts.len() >= 8 && face.inner_loops.is_empty() {
                if let Some(inside) = self.full_wrap_contains(point_3d) {
                    return inside;
                }
            }

            // Fall through to UV polygon test for partial cone faces
            let UvOutline {
                outer: outer_uv,
                inner: inner_uv,
                u_cut,
                ..
            } = self.unwrapped_outline();
            let test_uv = unwrap_cylindrical_uv(&test_uv, *u_cut);

            if !point_in_polygon(&test_uv, outer_uv)
                && !near_polygon_boundary(&test_uv, outer_uv, 1e-7)
            {
                trim_dbg!(
                    "pif-cyl generic FALSE: test {:?} outer {:?}",
                    test_uv,
                    &outer_uv[..outer_uv.len().min(8)]
                );
                return false;
            }
            for inner_uv in inner_uv {
                if point_in_polygon(&test_uv, inner_uv)
                    && !near_polygon_boundary(&test_uv, inner_uv, 1e-7)
                {
                    return false;
                }
            }
            return true;
        }

        // Special handling for toroidal surfaces (both u and v wrap at 2pi)
        if surface.surface_type() == vcad_kernel_geom::SurfaceKind::Torus {
            let UvOutline {
                outer: outer_uv,
                inner: inner_uv,
                u_cut: u_seam_cut,
                v_cut: v_seam_cut,
            } = self.outline.get_or_init(|| {
                let outer_uv = project_points_to_uv(surface.as_ref(), outer_verts_3d);
                // Unwrap U dimension (same as cylinder)
                let (outer_uv, u_seam_cut) = unwrap_cylindrical_loop(&outer_uv);

                // Unwrap V dimension: find best seam cut for V coordinates
                let v_values: Vec<f64> = outer_uv.iter().map(|p| p.y).collect();
                let v_seam_cut = find_seam_cut_for_values(&v_values);
                let outer_uv: Vec<Point2> = outer_uv
                    .iter()
                    .map(|p| {
                        let mut v = p.y;
                        if v < v_seam_cut {
                            v += 2.0 * std::f64::consts::PI;
                        }
                        Point2::new(p.x, v)
                    })
                    .collect();

                let inner = face
                    .inner_loops
                    .iter()
                    .map(|&inner_loop_id| {
                        let inner_verts: Vec<Point3> = topo
                            .loop_half_edges(inner_loop_id)
                            .map(|he_id| topo.vertices[topo.half_edges[he_id].origin].point)
                            .collect();
                        let inner_uv = project_points_to_uv(surface.as_ref(), &inner_verts);
                        let inner_uv = unwrap_cylindrical_loop_with_cut(&inner_uv, u_seam_cut);
                        inner_uv
                            .iter()
                            .map(|p| {
                                let mut v = p.y;
                                if v < v_seam_cut {
                                    v += 2.0 * std::f64::consts::PI;
                                }
                                Point2::new(p.x, v)
                            })
                            .collect()
                    })
                    .collect();
                UvOutline {
                    outer: outer_uv,
                    inner,
                    u_cut: u_seam_cut,
                    v_cut: v_seam_cut,
                }
            });
            let (u_seam_cut, v_seam_cut) = (*u_seam_cut, *v_seam_cut);

            // Unwrap test point with same cuts
            let mut test_uv = unwrap_cylindrical_uv(&test_uv, u_seam_cut);
            if test_uv.y < v_seam_cut {
                test_uv = Point2::new(test_uv.x, test_uv.y + 2.0 * std::f64::consts::PI);
            }

            if !point_in_polygon(&test_uv, outer_uv)
                && !near_polygon_boundary(&test_uv, outer_uv, 1e-7)
            {
                return false;
            }
            for inner in inner_uv {
                if point_in_polygon(&test_uv, inner)
                    && !near_polygon_boundary(&test_uv, inner, 1e-7)
                {
                    return false;
                }
            }
            return true;
        }

        // Non-cylindrical, non-toroidal surfaces: standard UV polygon test
        let UvOutline {
            outer: outer_uv,
            inner: inner_uv,
            ..
        } = self.outline.get_or_init(|| {
            let outer_uv = project_points_to_uv(surface.as_ref(), outer_verts_3d);
            let inner = face
                .inner_loops
                .iter()
                .map(|&inner_loop_id| {
                    let inner_verts: Vec<Point3> = topo
                        .loop_half_edges(inner_loop_id)
                        .map(|he_id| topo.vertices[topo.half_edges[he_id].origin].point)
                        .collect();
                    project_points_to_uv(surface.as_ref(), &inner_verts)
                })
                .collect();
            UvOutline {
                outer: outer_uv,
                inner,
                u_cut: 0.0,
                v_cut: 0.0,
            }
        });

        // Test if inside outer loop. `point_in_polygon` treats exactly-on-edge
        // as inside via exact predicates, but the UV projection carries fp
        // error — a point mathematically ON the boundary (e.g. the tangency
        // where an ellipse touches a face edge) can project a hair outside and
        // flip the verdict, which shifts trim endpoints a whole curve sample.
        // Give the boundary an explicit metric tolerance.
        if !point_in_polygon(&test_uv, outer_uv) && !near_polygon_boundary(&test_uv, outer_uv, 1e-7)
        {
            return false;
        }

        // Test if outside all inner loops (holes)
        for inner_uv in inner_uv {
            if point_in_polygon(&test_uv, inner_uv)
                && !near_polygon_boundary(&test_uv, inner_uv, 1e-7)
            {
                return false; // inside a hole
            }
        }

        true
    }
}

/// Hasher for integer grid-cell keys: the Fx multiply-rotate mix. The
/// default SipHash dominated the profile of the cell grids below (they are
/// built and probed inside `point_in_face` and the band realizers); the key
/// is three small integers, nothing adversarial. Changes speed, never
/// answers.
#[derive(Default)]
pub(crate) struct CellHasher(u64);

impl std::hash::Hasher for CellHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u64(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_i64(&mut self, x: i64) {
        self.write_u64(x as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

/// Map keyed by integer grid cells, hashed with [`CellHasher`].
pub(crate) type CellMap<V> =
    std::collections::HashMap<(i64, i64, i64), V, std::hash::BuildHasherDefault<CellHasher>>;

/// `points` with near-duplicates dropped: a point is kept unless an
/// already-kept point lies strictly within `tol` of it, scanning in order.
///
/// Exactly the first-seen linear scan (same survivors, same order), but
/// bucketed on a grid so it is not quadratic. A frozen full-wrap wall's
/// loop carries two dense canonical rims (814 vertices on an r 35 tube), and
/// `point_in_face` runs this dedup on every call — the quadratic scan made
/// each probe of such a face cost ~2 ms (helix_sweep's slot through a tube
/// probes it hundreds of thousands of times).
fn dedup_positions(points: &[Point3], tol: f64) -> Vec<Point3> {
    let mut kept: Vec<Point3> = Vec::new();
    if points.len() <= 32 {
        for v in points {
            if !kept.iter().any(|u| (*u - *v).norm() < tol) {
                kept.push(*v);
            }
        }
        return kept;
    }
    // Two points closer than `tol` differ by less than `tol` on every axis;
    // on `2 * tol` cells that stays under one cell even after the division
    // rounds, so the 27-cell neighbourhood holds every candidate the linear
    // scan could have matched. (Non-finite coordinates land in some cell
    // and never compare `< tol`, as before.)
    let cell = |x: f64| (x / (2.0 * tol)).floor() as i64;
    let mut grid: CellMap<Vec<usize>> = CellMap::default();
    for v in points {
        let (cx, cy, cz) = (cell(v.x), cell(v.y), cell(v.z));
        let mut dup = false;
        'search: for dx in -1i64..=1 {
            for dy in -1i64..=1 {
                for dz in -1i64..=1 {
                    let key = (
                        cx.saturating_add(dx),
                        cy.saturating_add(dy),
                        cz.saturating_add(dz),
                    );
                    if let Some(ids) = grid.get(&key) {
                        if ids.iter().any(|&i| (kept[i] - *v).norm() < tol) {
                            dup = true;
                            break 'search;
                        }
                    }
                }
            }
        }
        if !dup {
            grid.entry((cx, cy, cz)).or_default().push(kept.len());
            kept.push(*v);
        }
    }
    kept
}

/// Is `p` within `tol` of any edge of `polygon` (UV metric)?
fn near_polygon_boundary(p: &Point2, polygon: &[Point2], tol: f64) -> bool {
    let n = polygon.len();
    for i in 0..n {
        let a = polygon[i];
        let b = polygon[(i + 1) % n];
        let (ex, ey) = (b.x - a.x, b.y - a.y);
        let len2 = ex * ex + ey * ey;
        let t = if len2 < 1e-24 {
            0.0
        } else {
            (((p.x - a.x) * ex + (p.y - a.y) * ey) / len2).clamp(0.0, 1.0)
        };
        let (dx, dy) = (p.x - (a.x + t * ex), p.y - (a.y + t * ey));
        if dx * dx + dy * dy <= tol * tol {
            return true;
        }
    }
    false
}

/// Project a 3D point onto a surface's UV parameter space.
///
/// Uses a simple closest-point heuristic for analytic surfaces.
pub fn project_point_to_uv(surface: &dyn Surface, point: &Point3) -> Point2 {
    use vcad_kernel_geom::SurfaceKind;

    match surface.surface_type() {
        SurfaceKind::Plane => {
            // For planes, we can get the exact UV from the Plane struct
            if let Some(plane) = surface.as_any().downcast_ref::<vcad_kernel_geom::Plane>() {
                plane.project(point)
            } else {
                approx_project_to_uv(surface, point)
            }
        }
        SurfaceKind::Cylinder => {
            if let Some(cyl) = surface
                .as_any()
                .downcast_ref::<vcad_kernel_geom::CylinderSurface>()
            {
                // Project: u = atan2(dot(p-center, y_dir), dot(p-center, ref_dir))
                //          v = dot(p-center, axis)
                let d = point - cyl.center;
                let ref_dir = cyl.ref_dir.as_ref();
                let y_dir = cyl.axis.as_ref().cross(ref_dir);
                let u = d.dot(y_dir).atan2(d.dot(ref_dir));
                let u = if u < 0.0 {
                    u + 2.0 * std::f64::consts::PI
                } else {
                    u
                };
                let v = d.dot(cyl.axis.as_ref());
                Point2::new(u, v)
            } else {
                approx_project_to_uv(surface, point)
            }
        }
        SurfaceKind::Sphere => {
            if let Some(sph) = surface
                .as_any()
                .downcast_ref::<vcad_kernel_geom::SphereSurface>()
            {
                let d = (point - sph.center).normalize();
                let ref_dir = sph.ref_dir.as_ref();
                let y_dir = sph.axis.as_ref().cross(ref_dir);
                let v = d.dot(sph.axis.as_ref()).clamp(-1.0, 1.0).asin(); // latitude
                let cos_v = v.cos();
                let u = if cos_v.abs() < 1e-12 {
                    0.0 // at pole
                } else {
                    let dx = d.dot(ref_dir) / cos_v;
                    let dy = d.dot(y_dir) / cos_v;
                    let u = dy.atan2(dx);
                    if u < 0.0 {
                        u + 2.0 * std::f64::consts::PI
                    } else {
                        u
                    }
                };
                Point2::new(u, v)
            } else {
                approx_project_to_uv(surface, point)
            }
        }
        SurfaceKind::Cone => {
            if let Some(cone) = surface
                .as_any()
                .downcast_ref::<vcad_kernel_geom::ConeSurface>()
            {
                let d = point - cone.apex;
                let ref_dir = cone.ref_dir.as_ref();
                let y_dir = cone.y_dir();
                let ca = cone.half_angle.cos();

                let d_axis = d.dot(cone.axis.as_ref());
                let d_perp = d - d_axis * cone.axis.into_inner();
                let d_perp_len = d_perp.norm();

                let u = if d_perp_len < 1e-12 {
                    0.0
                } else {
                    let d_perp_norm = d_perp / d_perp_len;
                    let u = d_perp_norm.dot(y_dir).atan2(d_perp_norm.dot(ref_dir));
                    if u < 0.0 {
                        u + 2.0 * std::f64::consts::PI
                    } else {
                        u
                    }
                };

                let v = d_axis / ca;
                Point2::new(u, v)
            } else {
                approx_project_to_uv(surface, point)
            }
        }
        SurfaceKind::Torus => {
            if let Some(torus) = surface
                .as_any()
                .downcast_ref::<vcad_kernel_geom::TorusSurface>()
            {
                // Torus parameterization:
                // P(u,v) = center + (R + r·cos(v))·(cos(u)·ref_dir + sin(u)·y_dir) + r·sin(v)·axis
                //
                // To find u: project point onto the center plane and compute angle
                // To find v: find angle around the tube cross-section

                let d = point - torus.center;
                let ref_dir = torus.ref_dir.as_ref();
                let y_dir = torus.axis.as_ref().cross(ref_dir);

                // Project d onto the center plane (remove axis component)
                let d_axis = d.dot(torus.axis.as_ref());
                let d_plane = d - d_axis * torus.axis.into_inner();
                let d_plane_len = d_plane.norm();

                // u = angle in the center plane
                let u = if d_plane_len < 1e-12 {
                    0.0 // degenerate case: point on axis
                } else {
                    let d_plane_norm = d_plane / d_plane_len;
                    let u = d_plane_norm.dot(y_dir).atan2(d_plane_norm.dot(ref_dir));
                    if u < 0.0 {
                        u + 2.0 * std::f64::consts::PI
                    } else {
                        u
                    }
                };

                // v = angle around the tube cross-section
                // The tube center at this u is at distance R from center
                let tube_center_dist = torus.major_radius;
                let radial_dist = d_plane_len - tube_center_dist; // distance from tube center in radial direction
                let axial_dist = d_axis; // distance from tube center in axis direction

                let v = axial_dist.atan2(radial_dist);
                // Wrap v to [0, 2pi) to match torus domain convention
                let v = if v < 0.0 {
                    v + 2.0 * std::f64::consts::PI
                } else {
                    v
                };

                Point2::new(u, v)
            } else {
                approx_project_to_uv(surface, point)
            }
        }
        _ => approx_project_to_uv(surface, point),
    }
}

/// Approximate UV projection by searching over the parameter domain.
fn approx_project_to_uv(surface: &dyn Surface, point: &Point3) -> Point2 {
    let ((u_min, u_max), (v_min, v_max)) = surface.domain();
    // Clamp domain for search
    let u_min = u_min.max(-100.0);
    let u_max = u_max.min(100.0);
    let v_min = v_min.max(-100.0);
    let v_max = v_max.min(100.0);

    let n = 20;
    let mut best_uv = Point2::new(0.5 * (u_min + u_max), 0.5 * (v_min + v_max));
    let mut best_dist = f64::INFINITY;

    for i in 0..=n {
        for j in 0..=n {
            let u = u_min + (u_max - u_min) * i as f64 / n as f64;
            let v = v_min + (v_max - v_min) * j as f64 / n as f64;
            let uv = Point2::new(u, v);
            let p = surface.evaluate(uv);
            let dist = (p - point).norm_squared();
            if dist < best_dist {
                best_dist = dist;
                best_uv = uv;
            }
        }
    }

    best_uv
}

/// Project multiple 3D points to UV space on a surface.
fn project_points_to_uv(surface: &dyn Surface, points: &[Point3]) -> Vec<Point2> {
    points
        .iter()
        .map(|p| project_point_to_uv(surface, p))
        .collect()
}

/// Trim an intersection curve to the domain of a face.
///
/// Samples the curve at regular intervals and checks which samples
/// lie inside the face. Returns parameter ranges where the curve
/// is inside the face.
pub fn trim_curve_to_face(
    curve: &IntersectionCurve,
    face_id: FaceId,
    brep: &BRepSolid,
    n_samples: usize,
) -> Vec<TrimmedSegment> {
    let aabb = bbox::face_aabb(brep, face_id);
    let diag = (aabb.max - aabb.min).norm();
    let merge_tol = (diag * 1e-6).max(1e-6);
    match curve {
        IntersectionCurve::Empty => Vec::new(),
        IntersectionCurve::Point(p) => {
            if point_in_face(brep, face_id, p) {
                vec![TrimmedSegment {
                    t_start: 0.0,
                    t_end: 0.0,
                }]
            } else {
                Vec::new()
            }
        }
        IntersectionCurve::Line(line) => {
            // CRITICAL: Use ray-AABB intersection to find the parameter range.
            //
            // The line's origin comes from SSI (Surface-Surface Intersection) and may be
            // FAR from the face. We cannot simply use face_extent/direction_length as the
            // range - that was a bug that caused hole walls to not be split correctly.
            //
            // Example of the bug:
            //   Line origin: (0, 6, 36), direction: (-1, 0, 0)
            //   Face X range: [34, 46]
            //   Old code: t_range = 17.7, sampled t from -17.7 to +17.7
            //   But we need t = -34 to -46 to reach the face!
            //
            // See module-level docs for full explanation.
            let dir_len = line.direction.norm();
            if dir_len < 1e-15 {
                return Vec::new();
            }

            // Ray-slab intersection: for each axis, find t where line enters/exits AABB.
            // A line in the plane of a flat face can lean out of it by a rounding
            // error, and the face's box has no thickness there: such an axis only
            // says whether the line is in the plane, not where it enters the box.
            const LEAN: f64 = 1e-9;
            let mut t_min = f64::NEG_INFINITY;
            let mut t_max = f64::INFINITY;
            for (origin, direction, min, max) in [
                (line.origin.x, line.direction.x, aabb.min.x, aabb.max.x),
                (line.origin.y, line.direction.y, aabb.min.y, aabb.max.y),
                (line.origin.z, line.direction.z, aabb.min.z, aabb.max.z),
            ] {
                if direction.abs() > LEAN * dir_len {
                    let (t1, t2) = ((min - origin) / direction, (max - origin) / direction);
                    t_min = t_min.max(t1.min(t2));
                    t_max = t_max.min(t1.max(t2));
                } else if origin < min - 1e-6 || origin > max + 1e-6 {
                    return Vec::new();
                }
            }

            // If t_min > t_max, line doesn't intersect AABB
            if t_min > t_max {
                return Vec::new();
            }

            // Expand slightly to ensure we catch boundaries
            let padding = (t_max - t_min).max(1.0) * 0.1;
            t_min -= padding;
            t_max += padding;

            let segments = sample_and_trim(
                |t| line.origin + t * line.direction,
                t_min,
                t_max,
                n_samples,
                &narrow_crossings(
                    line,
                    face_id,
                    brep,
                    (t_max - t_min) / n_samples.max(2) as f64,
                ),
                face_id,
                brep,
            );
            merge_segments(|t| line.origin + t * line.direction, &segments, merge_tol)
        }
        IntersectionCurve::Circle(circle) => {
            use std::f64::consts::PI;
            let segments = sample_and_trim(
                |t| {
                    let (sin_t, cos_t) = t.sin_cos();
                    circle.center
                        + circle.radius
                            * (cos_t * circle.x_dir.into_inner()
                                + sin_t * circle.y_dir.into_inner())
                },
                0.0,
                2.0 * PI,
                n_samples,
                &[],
                face_id,
                brep,
            );
            merge_segments(
                |t| {
                    let (sin_t, cos_t) = t.sin_cos();
                    circle.center
                        + circle.radius
                            * (cos_t * circle.x_dir.into_inner()
                                + sin_t * circle.y_dir.into_inner())
                },
                &segments,
                merge_tol,
            )
        }
        IntersectionCurve::Sampled(points) => {
            // Test sample points, refining intervals that pass near the
            // face boundary: a crossing narrower than one sample step (a
            // corner sliver poking a few tenths of a millimeter through a
            // face) is invisible to endpoint tests alone — both endpoints
            // sit outside while the interior dips in. A segment can only
            // contain a hidden crossing if it approaches the boundary
            // within its own length, so subdivide exactly those.
            let n = points.len();
            if n == 0 {
                return Vec::new();
            }

            // Boundary polygon(s) of the face for the proximity test.
            let face = &brep.topology.faces[face_id];
            let mut boundary_loops: Vec<Vec<Point3>> = Vec::new();
            let outer: Vec<Point3> = brep
                .topology
                .loop_half_edges(face.outer_loop)
                .map(|he| brep.topology.vertices[brep.topology.half_edges[he].origin].point)
                .collect();
            if outer.len() >= 2 {
                boundary_loops.push(outer);
            }
            for &inner in &face.inner_loops {
                let verts: Vec<Point3> = brep
                    .topology
                    .loop_half_edges(inner)
                    .map(|he| brep.topology.vertices[brep.topology.half_edges[he].origin].point)
                    .collect();
                if verts.len() >= 2 {
                    boundary_loops.push(verts);
                }
            }
            let dist_to_boundary = |p: &Point3| -> f64 {
                let mut best = f64::INFINITY;
                for poly in &boundary_loops {
                    let m = poly.len();
                    for i in 0..m {
                        let a = poly[i];
                        let b = poly[(i + 1) % m];
                        let ab = b - a;
                        let len2 = ab.norm_squared();
                        let t = if len2 < 1e-18 {
                            0.0
                        } else {
                            ((*p - a).dot(ab) / len2).clamp(0.0, 1.0)
                        };
                        best = best.min((*p - (a + t * ab)).norm());
                    }
                }
                best
            };

            let probe = FaceProbe::new(brep, face_id);
            // (t, inside) samples: originals plus refinement points.
            let mut samples: Vec<(f64, bool)> = Vec::with_capacity(n * 2);
            for (i, p) in points.iter().enumerate() {
                let t = i as f64 / (n - 1).max(1) as f64;
                samples.push((t, probe.contains(p)));
            }
            const SUBDIVISIONS: usize = 16;
            for i in 0..n - 1 {
                let (pa, pb) = (points[i], points[i + 1]);
                let seg_len = (pb - pa).norm();
                if seg_len < 1e-12 {
                    continue;
                }
                if dist_to_boundary(&pa).min(dist_to_boundary(&pb)) > seg_len {
                    continue; // segment cannot reach the boundary
                }
                let t0 = i as f64 / (n - 1) as f64;
                let t1 = (i + 1) as f64 / (n - 1) as f64;
                for k in 1..SUBDIVISIONS {
                    let f = k as f64 / SUBDIVISIONS as f64;
                    let p = pa + f * (pb - pa);
                    samples.push((t0 + f * (t1 - t0), probe.contains(&p)));
                }
            }
            samples.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

            // Bisect each inside/outside transition so segment endpoints
            // land ON the face boundary (within curve-parameter noise), not
            // half a sample step off it. Downstream face splitting matches
            // these endpoints to boundary edges; endpoints floating in the
            // face interior get assigned to the wrong edge and the split is
            // refused. NOTE: probes must interpolate the polyline
            // (`sample_curve` rounds to the nearest sample, which would snap
            // every probe onto the coarse grid and collapse the bracket).
            let lerp_curve = |t: f64| -> Point3 {
                let x = t.clamp(0.0, 1.0) * (n - 1) as f64;
                let i = (x.floor() as usize).min(n.saturating_sub(2));
                let f = x - i as f64;
                points[i] + f * (points[i + 1] - points[i])
            };
            let bisect = |t_a: f64, in_a: bool, t_b: f64| -> f64 {
                let (mut lo, mut hi) = (t_a, t_b);
                for _ in 0..40 {
                    let tm = 0.5 * (lo + hi);
                    if probe.contains(&lerp_curve(tm)) == in_a {
                        lo = tm;
                    } else {
                        hi = tm;
                    }
                }
                0.5 * (lo + hi)
            };

            let mut segments = Vec::new();
            let mut in_segment = false;
            let mut seg_start = 0.0;
            let mut prev: Option<(f64, bool)> = None;
            for &(t, inside) in &samples {
                let boundary_t = match prev {
                    Some((pt, pin)) if pin != inside => bisect(pt, pin, t),
                    _ => t,
                };
                if inside && !in_segment {
                    seg_start = boundary_t;
                    in_segment = true;
                } else if !inside && in_segment {
                    segments.push(TrimmedSegment {
                        t_start: seg_start,
                        t_end: boundary_t,
                    });
                    in_segment = false;
                }
                prev = Some((t, inside));
            }
            if in_segment {
                segments.push(TrimmedSegment {
                    t_start: seg_start,
                    t_end: 1.0,
                });
            }

            merge_segments(|t| sample_curve(points, t), &segments, merge_tol)
        }
        IntersectionCurve::TwoLines(line1, _line2) => {
            // TwoLines should be expanded before calling this function.
            // If we get here, just process the first line.
            trim_curve_to_face(
                &IntersectionCurve::Line(line1.clone()),
                face_id,
                brep,
                n_samples,
            )
        }
        IntersectionCurve::Ring(c1, _) | IntersectionCurve::TwoCircles(c1, _) => {
            // TwoCircles should be expanded before calling this function.
            trim_curve_to_face(
                &IntersectionCurve::Circle(c1.clone()),
                face_id,
                brep,
                n_samples,
            )
        }
        IntersectionCurve::TwoSampled(c1, _c2) => {
            // TwoSampled should be expanded before calling this function.
            // Defensive fallback: process the first sampled curve.
            trim_curve_to_face(
                &IntersectionCurve::Sampled(c1.clone()),
                face_id,
                brep,
                n_samples,
            )
        }
    }
}

/// Binary search to refine the exact parameter where inside/outside status changes.
fn refine_crossing(
    eval: &impl Fn(f64) -> Point3,
    t_inside: f64,
    t_outside: f64,
    probe: &FaceProbe,
    iterations: usize,
) -> f64 {
    let mut t_in = t_inside;
    let mut t_out = t_outside;
    for _ in 0..iterations {
        let t_mid = 0.5 * (t_in + t_out);
        let p = eval(t_mid);
        if probe.contains(&p) {
            t_in = t_mid;
        } else {
            t_out = t_mid;
        }
    }
    // Return the inside boundary (last point that's inside)
    t_in
}

/// Parameters of `line` in the middle of every stretch between two of a
/// planar face's edges that is shorter than `step`.
///
/// Evenly spaced samples can step right over such a stretch: the 1 mm of
/// material where a line crosses a thin ring 98 mm across lies between two of
/// 64 samples or not depending on the angle, and a cut that is not seen leaves
/// the ring's flat face whole. Longer stretches always hold a sample.
fn narrow_crossings(
    line: &vcad_kernel_geom::Line3d,
    face_id: FaceId,
    brep: &BRepSolid,
    step: f64,
) -> Vec<f64> {
    let topo = &brep.topology;
    let face = &topo.faces[face_id];
    let surface = brep.geometry.surfaces[face.surface_index].as_any();
    let Some(plane) = surface.downcast_ref::<vcad_kernel_geom::Plane>() else {
        return low_strip_crossings(line, face_id, brep, step);
    };
    let across = plane.normal_dir.into_inner().cross(line.direction);
    let len2 = line.direction.norm_squared();
    let mut hits: Vec<f64> = Vec::new();
    for &lp in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
        // (parameter along the line, side of the line) of each corner.
        let corners: Vec<(f64, f64)> = topo
            .loop_half_edges(lp)
            .map(|he| {
                let d = topo.vertices[topo.half_edges[he].origin].point - line.origin;
                (d.dot(line.direction) / len2, d.dot(across))
            })
            .collect();
        for (i, &(ta, sa)) in corners.iter().enumerate() {
            let (tb, sb) = corners[(i + 1) % corners.len()];
            if (sa > 0.0) != (sb > 0.0) {
                hits.push(ta + (tb - ta) * sa / (sa - sb));
            }
        }
    }
    hits.sort_by(f64::total_cmp);
    // Below this a stretch is a corner grazed, not material crossed.
    let least = 1e-4 / len2.sqrt();
    hits.windows(2)
        .filter(|w| w[1] - w[0] > least && w[1] - w[0] <= step)
        .map(|w| 0.5 * (w[0] + w[1]))
        .collect()
}

/// The same for a straight line up a round wall or cone: points within a strip
/// too low for a step of `step` to be sure to land on it.
fn low_strip_crossings(
    line: &vcad_kernel_geom::Line3d,
    face_id: FaceId,
    brep: &BRepSolid,
    step: f64,
) -> Vec<f64> {
    /// Points looked at within the strip.
    const PROBES: usize = 16;
    let topo = &brep.topology;
    let face = &topo.faces[face_id];
    let surface = brep.geometry.surfaces[face.surface_index].as_any();
    let axis = if let Some(c) = surface.downcast_ref::<vcad_kernel_geom::CylinderSurface>() {
        *c.axis.as_ref()
    } else if let Some(c) = surface.downcast_ref::<vcad_kernel_geom::ConeSurface>() {
        *c.axis.as_ref()
    } else {
        return Vec::new();
    };
    let rise = line.direction.dot(axis);
    if rise.abs() < 1e-9 {
        return Vec::new();
    }
    let (from, to) = topo
        .loop_half_edges(face.outer_loop)
        .map(|he| topo.vertices[topo.half_edges[he].origin].point - line.origin)
        .map(|d| d.dot(axis) / rise)
        .fold((f64::MAX, f64::MIN), |(lo, hi), t| (lo.min(t), hi.max(t)));
    if to - from > 4.0 * step {
        return Vec::new();
    }
    (0..PROBES)
        .map(|i| from + (to - from) * (i as f64 + 0.5) / PROBES as f64)
        .collect()
}

/// Generic helper: sample a curve, test each sample point against a face,
/// and return parameter ranges where the curve is inside the face.
/// Uses binary search to refine boundary crossings for accuracy. `extra`
/// parameters are tested besides the evenly spaced ones.
fn sample_and_trim(
    eval: impl Fn(f64) -> Point3,
    t_min: f64,
    t_max: f64,
    n_samples: usize,
    extra: &[f64],
    face_id: FaceId,
    brep: &BRepSolid,
) -> Vec<TrimmedSegment> {
    let mut segments = Vec::new();
    let n = n_samples.max(2);
    let probe = FaceProbe::new(brep, face_id);

    // First pass: find sample transitions
    let mut samples: Vec<(f64, bool)> = Vec::with_capacity(n + 1);
    let even = (0..=n).map(|i| t_min + (t_max - t_min) * i as f64 / n as f64);
    let extra = extra.iter().copied().filter(|t| *t > t_min && *t < t_max);
    for t in even.chain(extra) {
        let p = eval(t);
        let inside = probe.contains(&p);
        samples.push((t, inside));
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Find transitions and refine them
    let mut in_segment = false;
    let mut seg_start = t_min;

    for i in 1..samples.len() {
        let (t_prev, inside_prev) = samples[i - 1];
        let (t_curr, inside_curr) = samples[i];

        if inside_curr && !inside_prev {
            // Transition from outside to inside - refine to find exact entry
            seg_start = refine_crossing(&eval, t_curr, t_prev, &probe, 20);
            in_segment = true;
        } else if !inside_curr && inside_prev {
            // Transition from inside to outside - refine to find exact exit
            let seg_end = refine_crossing(&eval, t_prev, t_curr, &probe, 20);
            if in_segment {
                segments.push(TrimmedSegment {
                    t_start: seg_start,
                    t_end: seg_end,
                });
                in_segment = false;
            }
        }
    }

    // Handle segment that extends to end
    if in_segment {
        // Check if we should refine the end or use t_max
        let (t_last, inside_last) = samples[samples.len() - 1];
        if inside_last {
            segments.push(TrimmedSegment {
                t_start: seg_start,
                t_end: t_last,
            });
        }
    }

    // Handle case where first sample is inside (segment starts from beginning)
    if !segments.is_empty() {
        return segments;
    }

    // If no transitions found but some samples are inside, the entire sampled range might be inside
    if samples.iter().any(|(_, inside)| *inside) && samples.iter().all(|(_, inside)| *inside) {
        return vec![TrimmedSegment {
            t_start: t_min,
            t_end: t_max,
        }];
    }

    segments
}

fn merge_segments(
    eval: impl Fn(f64) -> Point3,
    segments: &[TrimmedSegment],
    tolerance: f64,
) -> Vec<TrimmedSegment> {
    if segments.len() < 2 {
        return segments.to_vec();
    }
    let mut sorted = segments.to_vec();
    sorted.sort_by(|a, b| {
        a.t_start
            .partial_cmp(&b.t_start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut merged = Vec::new();
    let mut current = sorted[0].clone();
    for next in sorted.into_iter().skip(1) {
        let end = eval(current.t_end);
        let start = eval(next.t_start);
        if (start - end).norm() <= tolerance {
            current.t_end = next.t_end.max(current.t_end);
        } else {
            merged.push(current);
            current = next;
        }
    }
    merged.push(current);
    merged
}

fn sample_curve(points: &[Point3], t: f64) -> Point3 {
    if points.is_empty() {
        return Point3::origin();
    }
    if points.len() == 1 {
        return points[0];
    }
    let t = t.clamp(0.0, 1.0);
    let idx = (t * (points.len() - 1) as f64).round() as usize;
    points[idx.min(points.len() - 1)]
}

fn unwrap_cylindrical_loop(loop_uv: &[Point2]) -> (Vec<Point2>, f64) {
    let seam_cut = find_seam_cut(loop_uv);
    (
        unwrap_cylindrical_loop_with_cut(loop_uv, seam_cut),
        seam_cut,
    )
}

fn unwrap_cylindrical_loop_with_cut(loop_uv: &[Point2], seam_cut: f64) -> Vec<Point2> {
    loop_uv
        .iter()
        .map(|p| unwrap_cylindrical_uv(p, seam_cut))
        .collect()
}

fn unwrap_cylindrical_uv(uv: &Point2, seam_cut: f64) -> Point2 {
    let mut u = uv.x;
    if u < seam_cut {
        u += 2.0 * std::f64::consts::PI;
    }
    Point2::new(u, uv.y)
}

fn find_seam_cut(loop_uv: &[Point2]) -> f64 {
    if loop_uv.is_empty() {
        return 0.0;
    }
    let u_values: Vec<f64> = loop_uv.iter().map(|p| p.x).collect();
    find_seam_cut_for_values(&u_values)
}

/// Find the optimal seam cut angle for a set of periodic values in [0, 2pi).
///
/// Returns the cut angle such that all values, when unwrapped past the cut,
/// span the smallest angular range. Used for both U and V on periodic surfaces.
fn find_seam_cut_for_values(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut best_gap = -1.0;
    let mut cut = sorted[0];
    for w in sorted.windows(2) {
        let gap = w[1] - w[0];
        if gap > best_gap {
            best_gap = gap;
            cut = w[1];
        }
    }
    let wrap_gap = sorted[0] + 2.0 * std::f64::consts::PI - sorted[sorted.len() - 1];
    if wrap_gap > best_gap {
        cut = sorted[0];
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `dedup_positions` keeps exactly the points the first-seen linear scan
    /// keeps, in the same order, on both sides of its small-input cutoff and
    /// at both tolerances `point_in_face` uses.
    #[test]
    fn dedup_positions_matches_the_linear_scan() {
        let linear = |pts: &[Point3], tol: f64| {
            let mut kept: Vec<Point3> = Vec::new();
            for v in pts {
                if !kept.iter().any(|u| (*u - *v).norm() < tol) {
                    kept.push(*v);
                }
            }
            kept
        };
        let mut state = 0xdedu64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        for &tol in &[1e-6, 1e-9] {
            for &n in &[20usize, 33, 900] {
                for &scale in &[1.0, 35.7, 4096.0] {
                    let pts: Vec<Point3> = (0..n)
                        .map(|_| {
                            // A few dozen sites, jittered at the tolerance
                            // scale: near-duplicates on both sides of `tol`.
                            let site = (next() * 40.0).floor();
                            let j = |r: f64| (r - 0.5) * 3.0 * tol;
                            Point3::new(
                                scale * (site * 0.37).cos() + j(next()),
                                scale * (site * 0.37).sin() + j(next()),
                                site * 0.01 + j(next()),
                            )
                        })
                        .collect();
                    let got = dedup_positions(&pts, tol);
                    let want = linear(&pts, tol);
                    assert_eq!(got.len(), want.len(), "tol {tol} n {n} scale {scale}");
                    for (g, w) in got.iter().zip(&want) {
                        assert_eq!((g.x, g.y, g.z), (w.x, w.y, w.z));
                    }
                }
            }
        }
    }

    /// Every point of an untrimmed sphere is on its one face — not only the
    /// points near the seam.
    #[test]
    fn untrimmed_sphere_contains_all_of_itself() {
        let brep = vcad_kernel_primitives::make_sphere(8.0, 32);
        let face = brep.topology.faces.keys().next().expect("sphere face");
        for i in 0..12 {
            for j in 1..6 {
                let (lon, lat) = (i as f64 * 0.5236, -1.5 + j as f64 * 0.5);
                let p = Point3::new(
                    8.0 * lat.cos() * lon.cos(),
                    8.0 * lat.cos() * lon.sin(),
                    8.0 * lat.sin(),
                );
                assert!(point_in_face(&brep, face, &p), "lon {lon:.2} lat {lat:.2}");
            }
        }
        assert!(!point_in_face(&brep, face, &Point3::new(7.0, 0.0, 0.0)));
        assert!(!point_in_face(&brep, face, &Point3::new(0.0, 9.0, 0.0)));
    }

    #[test]
    fn test_point_in_polygon_square() {
        let square = vec![
            Point2::new(0.0, 0.0),
            Point2::new(10.0, 0.0),
            Point2::new(10.0, 10.0),
            Point2::new(0.0, 10.0),
        ];

        assert!(point_in_polygon(&Point2::new(5.0, 5.0), &square));
        assert!(point_in_polygon(&Point2::new(10.0, 5.0), &square));
        assert!(!point_in_polygon(&Point2::new(15.0, 5.0), &square));
        assert!(!point_in_polygon(&Point2::new(-1.0, 5.0), &square));
    }

    #[test]
    fn test_point_in_polygon_triangle() {
        let triangle = vec![
            Point2::new(0.0, 0.0),
            Point2::new(10.0, 0.0),
            Point2::new(5.0, 10.0),
        ];

        assert!(point_in_polygon(&Point2::new(5.0, 3.0), &triangle));
        assert!(!point_in_polygon(&Point2::new(0.0, 10.0), &triangle));
    }

    #[test]
    fn test_point_in_face_cube() {
        use vcad_kernel_primitives::make_cube;

        let brep = make_cube(10.0, 10.0, 10.0);
        // Pick the bottom face (z=0 plane)
        // Find a face whose vertices all have z=0
        let bottom_face = brep.topology.faces.iter().find(|(fid, _)| {
            let verts: Vec<Point3> = brep
                .topology
                .loop_half_edges(brep.topology.faces[*fid].outer_loop)
                .map(|he| brep.topology.vertices[brep.topology.half_edges[he].origin].point)
                .collect();
            verts.iter().all(|v| v.z.abs() < 1e-10)
        });

        if let Some((fid, _)) = bottom_face {
            // Point on the face interior
            let inside = point_in_face(&brep, fid, &Point3::new(5.0, 5.0, 0.0));
            assert!(inside);

            // Point outside the face
            let outside = point_in_face(&brep, fid, &Point3::new(15.0, 5.0, 0.0));
            assert!(!outside);
        }
    }

    #[test]
    fn test_unwrap_cylindrical_loop() {
        let loop_uv = vec![
            Point2::new(6.2, 0.0),
            Point2::new(0.1, 0.0),
            Point2::new(0.2, 0.0),
        ];
        let (unwrapped, seam_cut) = unwrap_cylindrical_loop(&loop_uv);
        assert!(unwrapped.iter().all(|p| p.x >= seam_cut));
        let min_u = unwrapped.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let max_u = unwrapped
            .iter()
            .map(|p| p.x)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(max_u - min_u < 2.0 * std::f64::consts::PI);
    }

    #[test]
    fn test_trim_empty_curve() {
        use vcad_kernel_primitives::make_cube;
        let brep = make_cube(10.0, 10.0, 10.0);
        let face_id = brep.topology.faces.iter().next().unwrap().0;

        let segments = trim_curve_to_face(&IntersectionCurve::Empty, face_id, &brep, 100);
        assert!(segments.is_empty());
    }

    /// A cone's side between the heights `z.0` and `z.1`, its slope 45°, over
    /// the angles `turn` in steps of a 64th.
    fn cone_piece(z: (f64, f64), turn: (f64, f64)) -> (BRepSolid, FaceId) {
        use vcad_kernel_math::{Dir3, Vec3};
        use vcad_kernel_topo::{Orientation, ShellType, Topology};
        let step = std::f64::consts::TAU / 64.0;
        let n = ((turn.1 - turn.0) / step).ceil() as usize;
        let at = |k: usize, z: f64| {
            let u = turn.0 + (turn.1 - turn.0) * k as f64 / n as f64;
            Point3::new(z * u.cos(), z * u.sin(), z)
        };
        let low = (0..=n).map(|k| at(k, z.0));
        let outline: Vec<Point3> = low.chain((0..=n).rev().map(|k| at(k, z.1))).collect();
        let mut topology = Topology::new();
        let edges: Vec<_> = outline
            .iter()
            .map(|p| {
                let v = topology.add_vertex(*p);
                topology.add_half_edge(v)
            })
            .collect();
        let outer = topology.add_loop(&edges);
        let mut geometry = vcad_kernel_geom::GeometryStore::new();
        let surface = geometry.add_surface(Box::new(vcad_kernel_geom::ConeSurface {
            apex: Point3::origin(),
            axis: Dir3::new_normalize(Vec3::new(0.0, 0.0, 1.0)),
            ref_dir: Dir3::new_normalize(Vec3::new(1.0, 0.0, 0.0)),
            half_angle: std::f64::consts::FRAC_PI_4,
        }));
        let face = topology.add_face(outer, surface, Orientation::Forward);
        let shell = topology.add_shell(vec![face], ShellType::Outer);
        let solid_id = topology.add_solid(shell);
        let solid = BRepSolid {
            topology,
            geometry,
            solid_id,
        };
        (solid, face)
    }

    /// A ring of a cone that leaves out a few degrees isn't a full ring.
    #[test]
    fn a_small_gap_in_a_ring_is_outside() {
        use std::f64::consts::TAU;
        let (ring, face) = cone_piece((20.0, 22.0), (0.2, TAU - 0.2));
        let at = |u: f64| Point3::new(21.0 * u.cos(), 21.0 * u.sin(), 21.0);
        for u in [0.0, 0.15, -0.15] {
            assert!(!point_in_face(&ring, face, &at(u)), "{u}");
        }
        for u in [0.25, 1.0, 3.0, 6.0] {
            assert!(point_in_face(&ring, face, &at(u)), "{u}");
        }
    }

    /// A line up a cone crosses a strip far lower than the step between the
    /// points looked at.
    #[test]
    fn a_line_crosses_a_low_strip() {
        let (strip, face) = cone_piece((20.0, 20.02), (0.5, 2.5));
        let (sin, cos) = 1.3_f64.sin_cos();
        let line = vcad_kernel_geom::Line3d {
            origin: Point3::origin(),
            direction: vcad_kernel_math::Vec3::new(cos, sin, 1.0),
        };
        let curve = IntersectionCurve::Line(line);
        let cut = trim_curve_to_face(&curve, face, &strip, 64);
        assert_eq!(cut.len(), 1);
        assert!((cut[0].t_start - 20.0).abs() < 1e-4, "{}", cut[0].t_start);
        assert!((cut[0].t_end - 20.02).abs() < 1e-4, "{}", cut[0].t_end);
    }
}
