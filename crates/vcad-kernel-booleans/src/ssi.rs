//! Surface-surface intersection (SSI) for analytic surfaces.
//!
//! Computes the intersection curve between two parametric surfaces.
//! For analytic surface pairs (Plane, Cylinder, Cone, Sphere), many
//! intersections have known closed-form solutions.

use vcad_kernel_geom::{
    BilinearSurface, Circle3d, ConeSurface, CylinderSurface, Line3d, Plane, SphereSurface, Surface,
    SurfaceKind, TorusSurface,
};
use vcad_kernel_math::{Dir3, Point2, Point3};

/// Typed error for surface-surface intersection failures.
///
/// These conditions used to be hard failures on the SSI path; in the browser
/// any panic poisons the WASM instance, so they are now plain values that
/// propagate through the boolean pipeline and surface as a clean error at
/// the FFI boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsiError {
    /// A surface's reported [`SurfaceKind`] does not match its concrete
    /// type, so the analytic intersection routine for the pair cannot run.
    /// This is a kernel invariant violation: downstream splitters dispatch
    /// on the reported kind, so falling back to sampling a surface that
    /// misreports its kind would risk silently wrong geometry.
    SurfaceKindMismatch {
        /// Reported kind of the first surface of the pair.
        a: SurfaceKind,
        /// Reported kind of the second surface of the pair.
        b: SurfaceKind,
    },
}

impl std::fmt::Display for SsiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SsiError::SurfaceKindMismatch { a, b } => write!(
                f,
                "surface-surface intersection failed for pair {a:?} × {b:?}: \
                 a surface's reported kind does not match its concrete type"
            ),
        }
    }
}

impl std::error::Error for SsiError {}

/// Build the mismatch error for a surface pair.
fn kind_mismatch(a: &dyn Surface, b: &dyn Surface) -> SsiError {
    SsiError::SurfaceKindMismatch {
        a: a.surface_type(),
        b: b.surface_type(),
    }
}

/// Result of a surface-surface intersection.
#[derive(Debug, Clone)]
pub enum IntersectionCurve {
    /// No intersection.
    Empty,
    /// Single point of tangency.
    Point(Point3),
    /// Line intersection (e.g. plane-plane).
    Line(Line3d),
    /// Two parallel line intersections (e.g. plane parallel to cylinder axis).
    TwoLines(Line3d, Line3d),
    /// Circle intersection (e.g. plane-sphere, sphere-sphere).
    Circle(Circle3d),
    /// Two parallel circles — a sphere centred on a cylinder's axis meets the
    /// cylinder at axial offsets `±√(R² − r²)` from its centre. Both lie on
    /// both infinite surfaces; the pipeline keeps the ones that lie on both
    /// FACES and applies each as an ordinary `Circle` split.
    TwoCircles(Circle3d, Circle3d),
    /// A circle together with the exact closed polyline (no repeated end
    /// point) the face it splits must realize it on. Never returned by
    /// [`intersect_surfaces`]: the pipeline builds it for the sphere side of
    /// a coaxial cylinder × sphere crossing, where the cylinder wall puts
    /// the circle on its own frozen columns and a sphere sampling the circle
    /// on its usual raw grid could never sew to it.
    Ring(Circle3d, Vec<Point3>),
    /// Sampled polyline for complex intersections.
    Sampled(Vec<Point3>),
    /// Two disjoint sampled curves — the typical output for two perpendicular
    /// cylinders of equal radius, whose intersection is the Steinmetz pair of
    /// ellipses. Each `Vec<Point3>` is a single closed polyline; the pipeline
    /// expands `TwoSampled` into two independent `Sampled` splits, mirroring
    /// the way `TwoLines` is unfolded.
    TwoSampled(Vec<Point3>, Vec<Point3>),
}

/// Compute the intersection of two surfaces.
///
/// Dispatches to specialized routines based on surface type. Analytic pairs
/// with no closed-form routine degrade gracefully to the sampled/marching
/// fallback. The only error is [`SsiError::SurfaceKindMismatch`], returned
/// when a surface's reported kind disagrees with its concrete type — a
/// condition that previously panicked and, in the browser, poisoned the
/// WASM instance.
pub fn intersect_surfaces(a: &dyn Surface, b: &dyn Surface) -> Result<IntersectionCurve, SsiError> {
    match (a.surface_type(), b.surface_type()) {
        (SurfaceKind::Plane, SurfaceKind::Plane) => match (downcast_plane(a), downcast_plane(b)) {
            (Some(pa), Some(pb)) => Ok(plane_plane(pa, pb)),
            _ => Err(kind_mismatch(a, b)),
        },
        (SurfaceKind::Plane, SurfaceKind::Sphere) => {
            match (downcast_plane(a), downcast_sphere(b)) {
                (Some(p), Some(s)) => Ok(plane_sphere(p, s)),
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Sphere, SurfaceKind::Plane) => {
            match (downcast_sphere(a), downcast_plane(b)) {
                (Some(s), Some(p)) => Ok(plane_sphere(p, s)),
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Plane, SurfaceKind::Cylinder) => {
            match (downcast_plane(a), downcast_cylinder(b)) {
                (Some(p), Some(c)) => Ok(plane_cylinder(p, c)),
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Cylinder, SurfaceKind::Plane) => {
            match (downcast_cylinder(a), downcast_plane(b)) {
                (Some(c), Some(p)) => Ok(plane_cylinder(p, c)),
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Plane, SurfaceKind::Cone) => match (downcast_plane(a), downcast_cone(b)) {
            (Some(p), Some(c)) => Ok(plane_cone(p, c)),
            _ => Err(kind_mismatch(a, b)),
        },
        (SurfaceKind::Cone, SurfaceKind::Plane) => match (downcast_cone(a), downcast_plane(b)) {
            (Some(c), Some(p)) => Ok(plane_cone(p, c)),
            _ => Err(kind_mismatch(a, b)),
        },
        (SurfaceKind::Sphere, SurfaceKind::Sphere) => {
            match (downcast_sphere(a), downcast_sphere(b)) {
                (Some(sa), Some(sb)) => Ok(sphere_sphere(sa, sb)),
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Cylinder, SurfaceKind::Cylinder) => {
            match (downcast_cylinder(a), downcast_cylinder(b)) {
                (Some(ca), Some(cb)) => Ok(cylinder_cylinder(ca, cb)),
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Cylinder, SurfaceKind::Sphere) => {
            match (downcast_cylinder(a), downcast_sphere(b)) {
                (Some(c), Some(s)) => {
                    Ok(coaxial_cylinder_sphere(c, s).unwrap_or_else(|| marching_ssi(a, b, 16)))
                }
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Sphere, SurfaceKind::Cylinder) => {
            match (downcast_sphere(a), downcast_cylinder(b)) {
                (Some(s), Some(c)) => {
                    Ok(coaxial_cylinder_sphere(c, s).unwrap_or_else(|| marching_ssi(a, b, 16)))
                }
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Cylinder, SurfaceKind::Cone) => {
            match (downcast_cylinder(a), downcast_cone(b)) {
                (Some(c), Some(k)) => {
                    Ok(coaxial_cylinder_cone(c, k).unwrap_or_else(|| marching_ssi(a, b, 16)))
                }
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Cone, SurfaceKind::Cylinder) => {
            match (downcast_cone(a), downcast_cylinder(b)) {
                (Some(k), Some(c)) => {
                    Ok(coaxial_cylinder_cone(c, k).unwrap_or_else(|| marching_ssi(a, b, 16)))
                }
                _ => Err(kind_mismatch(a, b)),
            }
        }
        (SurfaceKind::Cone, SurfaceKind::Cone) => match (downcast_cone(a), downcast_cone(b)) {
            (Some(ca), Some(cb)) => {
                Ok(coaxial_cones(ca, cb).unwrap_or_else(|| marching_ssi(a, b, 16)))
            }
            _ => Err(kind_mismatch(a, b)),
        },
        // Torus intersections
        (SurfaceKind::Plane, SurfaceKind::Torus) => match (downcast_plane(a), downcast_torus(b)) {
            (Some(p), Some(t)) => Ok(plane_torus(p, t)),
            _ => Err(kind_mismatch(a, b)),
        },
        (SurfaceKind::Torus, SurfaceKind::Plane) => match (downcast_torus(a), downcast_plane(b)) {
            (Some(t), Some(p)) => Ok(plane_torus(p, t)),
            _ => Err(kind_mismatch(a, b)),
        },
        (SurfaceKind::Cylinder, SurfaceKind::Torus)
        | (SurfaceKind::Torus, SurfaceKind::Cylinder)
        | (SurfaceKind::Sphere, SurfaceKind::Torus)
        | (SurfaceKind::Torus, SurfaceKind::Sphere)
        | (SurfaceKind::Torus, SurfaceKind::Torus) => {
            // Complex torus intersections: use marching/sampling method
            Ok(marching_ssi(a, b, 64))
        }
        // B-spline intersections: use marching/sampling method
        (SurfaceKind::BSpline, _) | (_, SurfaceKind::BSpline) => Ok(marching_ssi(a, b, 64)),
        // BilinearSurface (from sweep) — approximate as plane for fast analytic SSI
        (SurfaceKind::Bilinear, _) => match downcast_bilinear(a) {
            Some(bl) => match bl.to_approximate_plane() {
                Some(plane) => intersect_surfaces(&plane, b),
                // Degenerate patch with no plane approximation — sample.
                None => Ok(marching_ssi(a, b, 16)),
            },
            None => Err(kind_mismatch(a, b)),
        },
        (_, SurfaceKind::Bilinear) => match downcast_bilinear(b) {
            Some(bl) => match bl.to_approximate_plane() {
                Some(plane) => intersect_surfaces(a, &plane),
                None => Ok(marching_ssi(a, b, 16)),
            },
            None => Err(kind_mismatch(a, b)),
        },
        _ => {
            // Unsupported pair — use marching with fewer samples.
            Ok(marching_ssi(a, b, 16))
        }
    }
}

// =============================================================================
// Downcasting helpers (safe via as_any())
// =============================================================================

fn downcast_plane(s: &dyn Surface) -> Option<&Plane> {
    s.as_any().downcast_ref::<Plane>()
}

fn downcast_sphere(s: &dyn Surface) -> Option<&SphereSurface> {
    s.as_any().downcast_ref::<SphereSurface>()
}

fn downcast_cylinder(s: &dyn Surface) -> Option<&CylinderSurface> {
    s.as_any().downcast_ref::<CylinderSurface>()
}

fn downcast_cone(s: &dyn Surface) -> Option<&ConeSurface> {
    s.as_any().downcast_ref::<ConeSurface>()
}

fn downcast_torus(s: &dyn Surface) -> Option<&TorusSurface> {
    s.as_any().downcast_ref::<TorusSurface>()
}

fn downcast_bilinear(s: &dyn Surface) -> Option<&BilinearSurface> {
    s.as_any().downcast_ref::<BilinearSurface>()
}

// =============================================================================
// Plane-Plane intersection
// =============================================================================

/// Intersection of two planes.
///
/// - Parallel + distinct → Empty
/// - Parallel + coincident → Empty (coincident faces handled in classification)
/// - Non-parallel → Line along the cross product of normals
///
/// Uses exact orient3d predicate to robustly detect coincident planes.
fn plane_plane(a: &Plane, b: &Plane) -> IntersectionCurve {
    use vcad_kernel_math::predicates::{orient3d, Sign};

    let n1 = a.normal_dir;
    let n2 = b.normal_dir;

    // Direction of intersection line = n1 × n2
    let dir = n1.as_ref().cross(n2.as_ref());
    let dir_len = dir.norm();

    if dir_len < 1e-12 {
        // Planes are parallel - use exact predicate to check if coincident
        // Generate points on each plane and test coplanarity
        let p1 = a.origin;
        let p2 = a.origin + a.x_dir.into_inner();
        let p3 = a.origin + a.y_dir.into_inner();
        let p4 = b.origin;

        // If all 4 points are coplanar (orient3d returns zero), planes are coincident
        let sign = orient3d(&p1, &p2, &p3, &p4);
        if sign == Sign::Zero {
            // Coincident — treat as empty for boolean purposes
            // (coincident faces are handled in classification, not SSI)
            return IntersectionCurve::Empty;
        }

        // Parallel but distinct
        return IntersectionCurve::Empty;
    }

    // Find a point on the intersection line.
    // Solve the system: n1 · p = d1, n2 · p = d2
    // We pick the point closest to the origin by solving in the plane
    // perpendicular to dir.
    let d1 = n1.as_ref().dot(a.origin.to_vec());
    let d2 = n2.as_ref().dot(b.origin.to_vec());

    let n1n1 = n1.as_ref().dot(n1.as_ref());
    let n1n2 = n1.as_ref().dot(n2.as_ref());
    let n2n2 = n2.as_ref().dot(n2.as_ref());

    let det = n1n1 * n2n2 - n1n2 * n1n2;
    if det.abs() < 1e-15 {
        return IntersectionCurve::Empty;
    }

    let c1 = (d1 * n2n2 - d2 * n1n2) / det;
    let c2 = (d2 * n1n1 - d1 * n1n2) / det;

    let origin = Point3::from(c1 * n1.into_inner() + c2 * n2.into_inner());

    IntersectionCurve::Line(Line3d {
        origin,
        direction: dir,
    })
}

// =============================================================================
// Plane-Sphere intersection
// =============================================================================

/// Intersection of a plane and a sphere.
///
/// - Distance > radius → Empty
/// - Distance = radius → Point (tangent)
/// - Distance < radius → Circle
fn plane_sphere(plane: &Plane, sphere: &SphereSurface) -> IntersectionCurve {
    let dist = plane.signed_distance(&sphere.center);
    let abs_dist = dist.abs();

    if abs_dist > sphere.radius + 1e-9 {
        return IntersectionCurve::Empty;
    }

    if (abs_dist - sphere.radius).abs() < 1e-9 {
        // Tangent — single point
        let point = sphere.center - dist * plane.normal_dir.into_inner();
        return IntersectionCurve::Point(point);
    }

    // Circle
    let circle_radius = (sphere.radius * sphere.radius - dist * dist).sqrt();
    let circle_center = sphere.center - dist * plane.normal_dir.into_inner();

    IntersectionCurve::Circle(Circle3d::with_normal(
        circle_center,
        circle_radius,
        *plane.normal_dir.as_ref(),
    ))
}

// =============================================================================
// Plane-Cylinder intersection
// =============================================================================

/// Sample count for a sampled ellipse (oblique plane × cylinder) so the
/// polyline's chordal sag stays under ~1e-3 mm on the cylinder of radius `r`.
/// `n = π / acos(1 − sag/r)`, clamped to [64, 512].
///
/// The target is finer than `split::arc_segments` (5e-3) because the torr
/// A1 sliver case fails at that coarser value — trim boundaries derived
/// from this polyline need the extra accuracy. Sample count feeds band
/// vertex count and hence result triangle count, so this is not free;
/// `MAX_BOUNDARY_PROBES` in `classify` is what keeps classification cost
/// from scaling with it.
fn ellipse_samples(r: f64) -> usize {
    // NOTE: must stay in lockstep with split::arc_segments' SAG — SSI
    // polylines and canonical rings share vertices only at equal density.
    const SAG: f64 = 1e-3;
    let n = if r > SAG {
        let arg = (1.0 - SAG / r).clamp(-1.0, 1.0);
        (std::f64::consts::PI / arg.acos()).ceil() as usize
    } else {
        64
    };
    n.clamp(64, 512)
}

/// Intersection of a plane and a cylinder.
///
/// Three cases:
/// - Plane parallel to axis → 0, 1, or 2 lines
/// - Plane perpendicular to axis → Circle (or ellipse, but we approximate)
/// - General angle → Ellipse (we return sampled points)
fn plane_cylinder(plane: &Plane, cyl: &CylinderSurface) -> IntersectionCurve {
    let n = plane.normal_dir;
    let axis = cyl.axis;

    let cos_angle = n.as_ref().dot(axis.as_ref()).abs();

    if cos_angle < 1e-12 {
        // Plane is parallel to cylinder axis
        // Distance from cylinder axis to plane
        let axis_point = cyl.center;
        let dist = plane.signed_distance(&axis_point).abs();

        if dist > cyl.radius + 1e-9 {
            return IntersectionCurve::Empty;
        }

        if (dist - cyl.radius).abs() < 1e-9 {
            // Tangent — single line
            let closest =
                axis_point - plane.signed_distance(&axis_point) * plane.normal_dir.into_inner();
            return IntersectionCurve::Line(Line3d {
                origin: closest,
                direction: *axis.as_ref(),
            });
        }

        // Two parallel lines
        // Project axis onto plane, find the two points at distance=radius from axis
        let axis_on_plane =
            axis_point - plane.signed_distance(&axis_point) * plane.normal_dir.into_inner();

        // Handle the case where axis lies in the plane (dist ≈ 0)
        let offset = axis_on_plane - axis_point;
        let offset_len = offset.norm();

        // Find the direction perpendicular to both the plane normal and axis
        // This is the direction along which the intersection lines are offset from the axis
        let perp = if offset_len < 1e-12 {
            // Axis lies in plane - the perpendicular direction is axis × normal
            let perp = axis.as_ref().cross(plane.normal_dir.as_ref());
            if perp.norm() < 1e-12 {
                return IntersectionCurve::Empty;
            }
            perp.normalize()
        } else {
            // Normal case - perpendicular is the direction from axis to axis_on_plane
            // crossed with axis to get the tangent direction
            let offset_dir = offset / offset_len;
            offset_dir.cross(axis.as_ref()).normalize()
        };

        let lateral = (cyl.radius * cyl.radius - dist * dist).sqrt();

        let p1 = Point3::from(axis_on_plane.to_vec() + lateral * perp);
        let p2 = Point3::from(axis_on_plane.to_vec() - lateral * perp);

        // Sort the two lines deterministically so ordering doesn't depend on
        // cross-product sign (which flips with cylinder axis orientation).
        // Use lexicographic comparison on the origin coordinates.
        let (origin_a, origin_b) = {
            let cmp =
                p1.x.partial_cmp(&p2.x)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(p1.y.partial_cmp(&p2.y).unwrap_or(std::cmp::Ordering::Equal))
                    .then(p1.z.partial_cmp(&p2.z).unwrap_or(std::cmp::Ordering::Equal));
            if cmp == std::cmp::Ordering::Greater {
                (p2, p1)
            } else {
                (p1, p2)
            }
        };

        // Return both lines in deterministic order
        IntersectionCurve::TwoLines(
            Line3d {
                origin: origin_a,
                direction: *axis.as_ref(),
            },
            Line3d {
                origin: origin_b,
                direction: *axis.as_ref(),
            },
        )
    } else if (cos_angle - 1.0).abs() < 1e-12 {
        // Plane is perpendicular to cylinder axis → Circle
        let dist_along_axis =
            (plane.origin - cyl.center).dot(axis.as_ref()) / axis.as_ref().dot(axis.as_ref());
        let circle_center = cyl.center + dist_along_axis * axis.as_ref();

        // Align circle parameterization with the cylinder's ref_dir/y_dir
        // so that the circle's coordinate frame is consistent regardless of
        // plane normal orientation. Use the plane normal as the circle normal,
        // but derive x_dir from the cylinder's ref_dir.
        let circle_normal = *n.as_ref();
        let x_dir = cyl.ref_dir;
        let y_dir = Dir3::new_normalize(cyl.y_dir());
        IntersectionCurve::Circle(Circle3d {
            center: circle_center,
            radius: cyl.radius,
            x_dir,
            y_dir,
            normal: Dir3::new_normalize(circle_normal),
        })
    } else {
        // General case — ellipse. Sample densely enough that the polyline's
        // chordal sag stays below classification/probe tolerances: with a
        // fixed 64 samples a 45mm-radius ellipse deviates ~0.07mm from the
        // true curve, which places trim boundaries visibly inside the real
        // intersection (the torr A1/A2 trim-overshoot family). Target the
        // same sag the splitter's `arc_segments` uses.
        let n_samples = ellipse_samples(cyl.radius);
        let mut points = Vec::with_capacity(n_samples);

        for i in 0..n_samples {
            let angle = 2.0 * std::f64::consts::PI * i as f64 / n_samples as f64;
            let (sin_a, cos_a) = angle.sin_cos();
            let ref_dir = cyl.ref_dir;
            let y_dir = axis.as_ref().cross(ref_dir.as_ref());

            // Point on the cylinder surface at angle `a`, arbitrary height
            let radial = cyl.radius * (cos_a * ref_dir.into_inner() + sin_a * y_dir);
            let p_on_cyl_base = cyl.center + radial;

            // Find height where this radial line intersects the plane
            // P = p_on_cyl_base + t * axis
            // plane.normal · P = plane.normal · plane.origin
            let denom = n.as_ref().dot(axis.as_ref());
            if denom.abs() < 1e-15 {
                continue;
            }
            let t = (plane.origin - p_on_cyl_base).dot(n.as_ref()) / denom;
            let intersection_point = p_on_cyl_base + t * axis.into_inner();
            points.push(intersection_point);
        }

        if points.is_empty() {
            IntersectionCurve::Empty
        } else {
            // Close the loop explicitly: the ellipse is periodic, and a
            // polyline that stops one sample short of its start makes every
            // downstream trim whose inside-interval runs through the seam
            // end at the last sample — up to a full sample step (~1 mm)
            // away from the face boundary it should land on.
            let first = points[0];
            points.push(first);
            IntersectionCurve::Sampled(points)
        }
    }
}

// =============================================================================
// Plane-Cone intersection
// =============================================================================

/// Intersection of a plane and a cone.
///
/// Three cases:
/// - Plane perpendicular to cone axis → Circle (common case for cone base caps)
/// - Plane parallel to cone axis → Two lines (tangent-like case)
/// - General angle → Conic section (ellipse, parabola, hyperbola) — use sampling
fn plane_cone(plane: &Plane, cone: &ConeSurface) -> IntersectionCurve {
    let n = plane.normal_dir;
    let axis = cone.axis;

    let cos_angle = n.as_ref().dot(axis.as_ref()).abs();

    // Plane passing through the apex: the intersection is not a conic but
    // 0, 1, or 2 straight rulings through the apex (e.g. a box side plane
    // containing the cone axis). The marching fallback yields v=0 for every
    // sample here (numer=0) and returns Empty, silently dropping the cut.
    // Relative tolerance: at large coordinates the dot product's rounding
    // error scales with the operand magnitudes, so an absolute 1e-9 would
    // miss a genuinely apex-containing plane far from the origin.
    let apex_scale = cone
        .apex
        .to_vec()
        .norm()
        .max(plane.origin.to_vec().norm())
        .max(1.0);
    let apex_dist = (plane.origin - cone.apex).dot(n.as_ref());
    if apex_dist.abs() < 1e-9 * apex_scale {
        return plane_through_apex_cone(plane, cone);
    }

    if (cos_angle - 1.0).abs() < 1e-12 {
        // Plane is perpendicular to cone axis → Circle
        // Distance along axis from apex to plane
        let apex_to_plane = (plane.origin - cone.apex).dot(axis.as_ref());

        // The cone parameterization: P(u,v) = apex + v * dir(u)
        // v > 0 is the physical cone surface; v < 0 is the phantom extension.
        // apex_to_plane tells the signed distance along the axis.
        // For the V parameter, v_param = apex_to_plane / cos(half_angle).
        // Only intersections where v_param > 0 are on the physical cone.
        let ca = cone.half_angle.cos();
        let v_param = apex_to_plane / ca;

        if v_param.abs() < 1e-12 {
            // Plane passes through the apex → Point
            return IntersectionCurve::Point(cone.apex);
        }

        if v_param < 0.0 {
            // Plane is on the phantom side of the cone (behind apex)
            return IntersectionCurve::Empty;
        }

        // Radius at this height
        let radius = apex_to_plane.abs() * cone.half_angle.tan();

        // Circle center is the projection of apex onto the plane along the axis
        let circle_center = cone.apex + apex_to_plane * axis.into_inner();

        IntersectionCurve::Circle(Circle3d::with_normal(circle_center, radius, *n.as_ref()))
    } else if cos_angle < 1e-12 {
        // Plane is parallel to cone axis
        // Use sampling for this case since computing the exact lines is complex.
        marching_ssi_cone_plane(plane, cone, 64)
    } else {
        // General case → conic section (ellipse, parabola, or hyperbola)
        // Use sampling with higher density for accuracy
        marching_ssi_cone_plane(plane, cone, 64)
    }
}

/// Intersection of a cone with a plane that passes through its apex.
///
/// Writing the ruling direction as
/// `dir(u) = cos(α)·axis + sin(α)·(cos(u)·ref + sin(u)·y)`, a ruling lies in
/// the plane iff `n·dir(u) = 0`, i.e. `A·cos(u) + B·sin(u) = -C` with
/// `A = sin(α)·(n·ref)`, `B = sin(α)·(n·y)`, `C = cos(α)·(n·axis)`.
/// With `R = √(A²+B²)`: no solution (`R < |C|`) → the plane meets the cone
/// only at the apex; one solution → a single tangent ruling; two solutions
/// → two rulings through the apex.
fn plane_through_apex_cone(plane: &Plane, cone: &ConeSurface) -> IntersectionCurve {
    let n = plane.normal_dir;
    let ca = cone.half_angle.cos();
    let sa = cone.half_angle.sin();
    let y_dir = cone.y_dir();

    let a = sa * n.as_ref().dot(cone.ref_dir.as_ref());
    let b = sa * n.as_ref().dot(y_dir);
    let c = ca * n.as_ref().dot(cone.axis.as_ref());
    let r = (a * a + b * b).sqrt();

    if r < c.abs() - 1e-12 {
        return IntersectionCurve::Point(cone.apex);
    }

    let ruling = |u: f64| -> Line3d {
        let (sin_u, cos_u) = u.sin_cos();
        let dir =
            ca * cone.axis.into_inner() + sa * (cos_u * cone.ref_dir.into_inner() + sin_u * y_dir);
        Line3d {
            origin: cone.apex,
            direction: dir,
        }
    };

    let phi = b.atan2(a);
    if r < c.abs() + 1e-12 {
        // Tangent: exactly one ruling, at cos(u - phi) = ±1.
        let u = if c <= 0.0 {
            phi
        } else {
            phi + std::f64::consts::PI
        };
        return IntersectionCurve::Line(ruling(u));
    }

    let delta = (-c / r).clamp(-1.0, 1.0).acos();
    let l1 = ruling(phi + delta);
    let l2 = ruling(phi - delta);

    // Deterministic ordering (mirrors plane_cylinder's TwoLines sort).
    let (d1, d2) = (l1.direction, l2.direction);
    let cmp =
        d1.x.partial_cmp(&d2.x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(d1.y.partial_cmp(&d2.y).unwrap_or(std::cmp::Ordering::Equal))
            .then(d1.z.partial_cmp(&d2.z).unwrap_or(std::cmp::Ordering::Equal));
    if cmp == std::cmp::Ordering::Greater {
        IntersectionCurve::TwoLines(l2, l1)
    } else {
        IntersectionCurve::TwoLines(l1, l2)
    }
}

/// Sample-based SSI for plane-cone using parameter sweep.
fn marching_ssi_cone_plane(
    plane: &Plane,
    cone: &ConeSurface,
    n_samples: usize,
) -> IntersectionCurve {
    let mut points = Vec::new();

    // Sweep through U parameter (around the cone axis)
    for i in 0..n_samples {
        let u = 2.0 * std::f64::consts::PI * i as f64 / n_samples as f64;

        // For each U, find V where the cone intersects the plane.
        // P(u, v) = apex + v * (cos(α) * axis + sin(α) * (cos(u) * ref_dir + sin(u) * y_dir))
        // We need: plane.normal · (P(u,v) - plane.origin) = 0
        // plane.normal · (apex - plane.origin) + v * plane.normal · dir(u) = 0
        let (sin_u, cos_u) = u.sin_cos();
        let ca = cone.half_angle.cos();
        let sa = cone.half_angle.sin();
        let y_dir = cone.y_dir();
        let dir_u =
            ca * cone.axis.into_inner() + sa * (cos_u * cone.ref_dir.into_inner() + sin_u * y_dir);

        let denom = plane.normal_dir.as_ref().dot(dir_u);
        if denom.abs() < 1e-15 {
            continue;
        }

        let numer = (plane.origin - cone.apex).dot(plane.normal_dir.as_ref());
        let v = numer / denom;

        // Only consider points on the positive-v side of the cone
        if v > 1e-12 {
            let pt = cone.apex + v * dir_u;
            points.push(pt);
        }
    }

    if points.is_empty() {
        IntersectionCurve::Empty
    } else {
        IntersectionCurve::Sampled(points)
    }
}

// =============================================================================
// Sphere-Sphere intersection
// =============================================================================

/// Intersection of two spheres.
///
/// - Distance > r1 + r2 → Empty (too far apart)
/// - Distance < |r1 - r2| → Empty (one inside other)
/// - Distance = r1 + r2 or |r1 - r2| → Point (tangent)
/// - Otherwise → Circle
fn sphere_sphere(a: &SphereSurface, b: &SphereSurface) -> IntersectionCurve {
    let ab = b.center - a.center;
    let d = ab.norm();

    if d < 1e-12 {
        // Concentric spheres
        if (a.radius - b.radius).abs() < 1e-9 {
            // Identical — coincident
            return IntersectionCurve::Empty;
        }
        return IntersectionCurve::Empty;
    }

    if d > a.radius + b.radius + 1e-9 {
        return IntersectionCurve::Empty; // too far apart
    }

    if d < (a.radius - b.radius).abs() - 1e-9 {
        return IntersectionCurve::Empty; // one inside other
    }

    // Check tangent cases
    if (d - a.radius - b.radius).abs() < 1e-9 {
        // External tangent
        let point = a.center + (a.radius / d) * ab;
        return IntersectionCurve::Point(point);
    }

    if (d - (a.radius - b.radius).abs()).abs() < 1e-9 {
        // Internal tangent
        let point = if a.radius > b.radius {
            a.center + (a.radius / d) * ab
        } else {
            a.center - (a.radius / d) * ab
        };
        return IntersectionCurve::Point(point);
    }

    // General case — circle
    // The intersection circle lies in a plane perpendicular to the line
    // connecting the centers. Its distance from center A is:
    // h = (d² + r1² - r2²) / (2d)
    let h = (d * d + a.radius * a.radius - b.radius * b.radius) / (2.0 * d);

    let circle_center = a.center + (h / d) * ab;
    let circle_radius = (a.radius * a.radius - h * h).max(0.0).sqrt();
    let normal = Dir3::new_normalize(ab);

    IntersectionCurve::Circle(Circle3d::with_normal(
        circle_center,
        circle_radius,
        *normal.as_ref(),
    ))
}

// =============================================================================
// Cylinder-Sphere intersection (coaxial)
// =============================================================================

/// Is the sphere centred on the cylinder's axis?
///
/// This is the one cylinder × sphere arrangement with a closed form the
/// splitters can consume (circles); every other one is a quartic space curve
/// and goes to the marching sampler.
pub(crate) fn cylinder_sphere_coaxial(c: &CylinderSurface, s: &SphereSurface) -> bool {
    let axis = c.axis.into_inner();
    let d = s.center - c.center;
    let off = d - axis * d.dot(axis);
    off.norm() <= 1e-9 * (1.0 + c.radius.abs().max(s.radius.abs()))
}

/// Intersection of a cylinder with a sphere centred on its axis, or `None`
/// when the sphere is off-axis (no closed form here).
///
/// With cylinder radius `r` and sphere radius `R`:
///
/// - `r > R` — the sphere sits inside the infinite cylinder: `Empty`.
/// - `r = R` — the surfaces are TANGENT along the sphere's great circle and
///   do not cross: `Empty`. Whatever split that circle needs comes from the
///   faces that really cross there (a capsule's cylinder cap cuts the ball
///   along it; the wall's own rim already is it).
/// - `r < R` — two circles of radius `r` at axial offsets `±√(R² − r²)` from
///   the sphere's centre.
fn coaxial_cylinder_sphere(c: &CylinderSurface, s: &SphereSurface) -> Option<IntersectionCurve> {
    if !cylinder_sphere_coaxial(c, s) {
        return None;
    }
    let (r, big_r) = (c.radius.abs(), s.radius.abs());
    if r >= big_r - 1e-9 * (1.0 + big_r) {
        return Some(IntersectionCurve::Empty);
    }
    let axis = c.axis.into_inner();
    let h = (big_r * big_r - r * r).sqrt();
    // Both circles share the cylinder's own frame, so every consumer samples
    // them at the same phase as the cylinder's rims.
    let circle = |offset: f64| Circle3d {
        center: s.center + offset * axis,
        radius: r,
        x_dir: c.ref_dir,
        y_dir: Dir3::new_normalize(axis.cross(c.ref_dir.as_ref())),
        normal: c.axis,
    };
    Some(IntersectionCurve::TwoCircles(circle(-h), circle(h)))
}

// =============================================================================
// Coaxial cones (a countersink in its hole)
// =============================================================================

/// Do two axes lie on one line? `size` sets how far a point may be off it.
fn same_axis(p: Point3, axis: Dir3, q: Point3, other: Dir3, size: f64) -> bool {
    let (axis, other) = (axis.into_inner(), other.into_inner());
    let d = q - p;
    let off = d - axis * d.dot(axis);
    axis.cross(other).norm() <= 1e-9 && off.norm() <= 1e-9 * (1.0 + size)
}

/// Is the cone's axis the cylinder's?
pub(crate) fn cylinder_cone_coaxial(c: &CylinderSurface, k: &ConeSurface) -> bool {
    same_axis(
        c.center,
        c.axis,
        k.apex,
        k.axis,
        (k.apex - c.center).norm() + c.radius.abs(),
    )
}

/// Do two cones share their axis?
pub(crate) fn cones_coaxial(a: &ConeSurface, b: &ConeSurface) -> bool {
    same_axis(a.apex, a.axis, b.apex, b.axis, (b.apex - a.apex).norm())
}

/// Intersection of a cylinder with a cone on the same axis: the one circle
/// where the cone is as wide as the cylinder. `None` when the axes differ (no
/// closed form here).
fn coaxial_cylinder_cone(c: &CylinderSurface, k: &ConeSurface) -> Option<IntersectionCurve> {
    if !cylinder_cone_coaxial(c, k) {
        return None;
    }
    let up = c.radius.abs() / k.half_angle.tan();
    // On the cylinder's own frame, so every consumer samples the circle at the
    // same phase as the cylinder's rims.
    let apex = c.center + c.axis.into_inner() * (k.apex - c.center).dot(c.axis.into_inner());
    Some(IntersectionCurve::Circle(Circle3d {
        center: apex + k.axis.into_inner() * up,
        radius: c.radius.abs(),
        x_dir: c.ref_dir,
        y_dir: Dir3::new_normalize(c.axis.into_inner().cross(c.ref_dir.as_ref())),
        normal: c.axis,
    }))
}

/// Intersection of two cones on the same axis: at most one circle, or `None`
/// when the axes differ (no closed form here). Cones that touch everywhere or
/// only in their tips don't cross.
fn coaxial_cones(a: &ConeSurface, b: &ConeSurface) -> Option<IntersectionCurve> {
    if !cones_coaxial(a, b) {
        return None;
    }
    let axis = a.axis.into_inner();
    let way = axis.dot(b.axis.into_inner()).signum();
    let apart = (b.apex - a.apex).dot(axis);
    let (wide_a, wide_b) = (a.half_angle.tan(), way * b.half_angle.tan());
    // At the height h over a's tip a is h·wide_a wide and b (h − apart)·wide_b.
    let differ = wide_a - wide_b;
    if differ.abs() <= 1e-9 {
        return Some(IntersectionCurve::Empty);
    }
    let h = -apart * wide_b / differ;
    let radius = h * wide_a;
    if radius <= 1e-9 * (1.0 + apart.abs()) {
        return Some(IntersectionCurve::Empty);
    }
    Some(IntersectionCurve::Circle(Circle3d {
        center: a.apex + axis * h,
        radius,
        x_dir: a.ref_dir,
        y_dir: Dir3::new_normalize(axis.cross(a.ref_dir.as_ref())),
        normal: a.axis,
    }))
}

// =============================================================================
// Cylinder-Cylinder intersection
// =============================================================================

/// Intersection of two cylinders.
///
/// Cases handled analytically:
/// - **Coaxial** → `Empty` (coincident-face logic in classification).
/// - **Parallel, distinct axes** → 0, 1 or 2 shared generators, see
///   [`parallel_cylinders`].
/// - **Perpendicular intersecting axes, equal radii** → two ellipses
///   (the Steinmetz curves). Emitted as `TwoSampled`. Each ellipse is a
///   closed polyline that, on cylinder A's surface, traces
///   `v = c_b ± r·cos(θ)` as θ sweeps `[0, 2π]`, where `c_b` is the height
///   of B's axis along A's axis. The two curves cross at the saddle points
///   `(u = π/2, v = c_b)` and `(u = 3π/2, v = c_b)`.
///
/// All other cylinder × cylinder geometries (skew axes, non-perpendicular
/// intersecting, perpendicular with unequal radii) fall through to
/// `marching_ssi`.
/// Two cylinders with parallel, distinct axes: the circle–circle intersection
/// of their cross-sections, extruded along the shared axis direction. A
/// counterbore breaking out into an off-axis bore is this case; returning
/// `Empty` here silently dropped the break-out generators, and the
/// difference came back as the unmodified target.
///
/// Tolerances are relative to the radii, not absolute coordinates, so the
/// answer does not change when both cylinders are translated.
fn parallel_cylinders(a: &CylinderSurface, b: &CylinderSurface) -> IntersectionCurve {
    let axis = *a.axis.as_ref();
    let delta = b.center - a.center;
    // Component of the centre offset perpendicular to the axis.
    let perp = delta - delta.dot(axis) * axis;
    let d = perp.norm();
    let (ra, rb) = (a.radius, b.radius);
    let tol = 1e-9 * ra.max(rb).max(1.0);
    if d < tol {
        return IntersectionCurve::Empty; // coaxial
    }
    if d > ra + rb + tol || d < (ra - rb).abs() - tol {
        return IntersectionCurve::Empty;
    }
    let u = perp / d;
    let w = axis.cross(u);
    let along = (ra * ra - rb * rb + d * d) / (2.0 * d);
    let h2 = ra * ra - along * along;
    let base = a.center + along * u;
    // Tangent or near-tangent contact (a fillet hugging a bore): the walls
    // touch along a generator but do not cross, so there is nothing to cut.
    // Splitting along sliver-close generators only manufactures slivers.
    let h = h2.max(0.0).sqrt();
    let depth = (ra + rb - d).min(d - (ra - rb).abs());
    if depth < 1e-3 * ra.min(rb) {
        return IntersectionCurve::Empty;
    }
    let (p1, p2) = (base + h * w, base - h * w);
    // Deterministic order, independent of axis sign.
    let key = |p: &Point3| (p.x, p.y, p.z);
    let (p1, p2) = if key(&p1) <= key(&p2) {
        (p1, p2)
    } else {
        (p2, p1)
    };
    IntersectionCurve::TwoLines(
        Line3d {
            origin: p1,
            direction: axis,
        },
        Line3d {
            origin: p2,
            direction: axis,
        },
    )
}

/// Perpendicular cylinders of unequal radius where the smaller one passes
/// wholly through the larger (a radial hole or boss: `d + r ≤ R`, with `d`
/// the distance between the axes). The intersection is two closed loops,
/// one where the small cylinder enters the big one and one where it leaves.
/// On the small cylinder, with `e1` along the big axis and `e2` along the
/// common perpendicular, `p(φ) = c + r·cosφ·e1 + r·sinφ·e2 ± s(φ)·axis`,
/// where `(d + r·sinφ)² + s² = R²`.
///
/// The marching sampler this replaces returned an unordered point cloud,
/// which no splitter can follow: a blind radial hole into a cylinder lost
/// its floor and fell back to a mesh boolean (the K1 counterbore).
/// Where the small one only partly enters (`d + r > R`) it is one loop.
fn perpendicular_unequal_cylinders(
    a: &CylinderSurface,
    b: &CylinderSurface,
) -> Option<IntersectionCurve> {
    let (big, small) = if a.radius > b.radius { (a, b) } else { (b, a) };
    let (rr, r) = (big.radius, small.radius);
    let ax_big = *big.axis.as_ref();
    let ax_small = *small.axis.as_ref();
    let e2 = ax_big.cross(ax_small);
    let e2 = e2 / e2.norm();
    // Signed offset of the small axis from the big one along e2, and the
    // point on the small axis closest to the big axis.
    let delta = small.center - big.center;
    let d = delta.dot(e2);
    let s0 = -delta.dot(ax_small);
    let c = small.center + s0 * ax_small;
    let n = ellipse_samples(r);
    if d.abs() + r > rr - 1e-9 * rr {
        // The small one runs only partly through the big one: one loop round
        // the part of it inside, there and back along its length. It turns
        // where the two walls touch, so step it by the angle of the turn.
        let sin_turn = (rr - d.abs()) / r;
        if !(-1.0 + 1e-6..=1.0 - 1e-6).contains(&sin_turn) {
            return None;
        }
        let side = if d < 0.0 { -1.0 } else { 1.0 };
        let half = std::f64::consts::FRAC_PI_2 + sin_turn.asin();
        let points = (0..=2 * n).map(|i| {
            let turn = std::f64::consts::PI * (i % (2 * n)) as f64 / n as f64;
            let phi = half * turn.cos() - std::f64::consts::FRAC_PI_2;
            let lateral = d.abs() + r * phi.sin();
            let s = (rr * rr - lateral * lateral).max(0.0).sqrt() * turn.sin().signum();
            let s = if i % n == 0 { 0.0 } else { s };
            c + r * phi.cos() * ax_big + side * r * phi.sin() * e2 + s * ax_small
        });
        return Some(IntersectionCurve::Sampled(points.collect()));
    }
    let mut plus = Vec::with_capacity(n + 1);
    let mut minus = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let phi = 2.0 * std::f64::consts::PI * i as f64 / n as f64;
        let (sin_p, cos_p) = phi.sin_cos();
        let lateral = d + r * sin_p;
        let s = (rr * rr - lateral * lateral).max(0.0).sqrt();
        let ring = c + r * cos_p * ax_big + r * sin_p * e2;
        plus.push(ring + s * ax_small);
        minus.push(ring - s * ax_small);
    }
    Some(IntersectionCurve::TwoSampled(plus, minus))
}

#[allow(clippy::similar_names)]
fn cylinder_cylinder(a: &CylinderSurface, b: &CylinderSurface) -> IntersectionCurve {
    use vcad_kernel_math::Vec3;

    let axis_a = a.axis.as_ref();
    let axis_b = b.axis.as_ref();
    let dot_ab = axis_a.dot(*axis_b);

    // Parallel axes: coaxial is handled by coincident-face logic; distinct
    // parallel axes meet in 0, 1 or 2 shared generators.
    if (1.0 - dot_ab.abs()).abs() < 1e-9 {
        return parallel_cylinders(a, b);
    }

    // Only equal radii with intersecting axes have a clean analytic form.
    // Everything else: fall through to the marching sampler
    // with a denser grid than the catch-all.
    if dot_ab.abs() <= 1e-6 && (a.radius - b.radius).abs() > 1e-6 {
        if let Some(curve) = perpendicular_unequal_cylinders(a, b) {
            return curve;
        }
    }
    if (a.radius - b.radius).abs() > 1e-6 {
        return marching_ssi(a as &dyn Surface, b as &dyn Surface, 64);
    }

    // Closest points on the two axis lines.
    let cb_minus_ca = b.center - a.center;
    let (da, db) = (cb_minus_ca.dot(*axis_a), cb_minus_ca.dot(*axis_b));
    let sin_sq = 1.0 - dot_ab * dot_ab;
    let p_a = a.center + (da - dot_ab * db) / sin_sq * (*axis_a);
    let p_b = b.center + (dot_ab * da - db) / sin_sq * (*axis_b);
    let skew_distance = (p_a - p_b).norm();

    // Skew (axes don't actually intersect) — sample.
    if skew_distance > 1e-6 {
        return marching_ssi(a as &dyn Surface, b as &dyn Surface, 64);
    }

    // Intersecting axes, equal radii. The SSI is two ellipses, on the planes
    // through the meeting point that halve the angle between the axes.
    // Parametrise each on cylinder A:
    //
    //     point(θ) = p_intersect + r·cos(θ)·ref_a + r·sin(θ)·y_a + k·r·cos(θ)·axis_a
    //
    // Here `ref_a` is the unit vector perpendicular to `axis_a` in the plane of
    // the two axes, and `k` is how steeply the halving plane leans along A:
    // ±1 for perpendicular axes.
    let p_intersect = p_a;
    let r = a.radius;
    let ref_a: Vec3 = (*axis_b - dot_ab * *axis_a) / sin_sq.sqrt();
    let y_a = axis_a.cross(ref_a);
    let lean_plus = (1.0 + dot_ab) / sin_sq.sqrt();
    let lean_minus = (dot_ab - 1.0) / sin_sq.sqrt();

    let n_samples = 64;
    let mut curve_plus = Vec::with_capacity(n_samples + 1);
    let mut curve_minus = Vec::with_capacity(n_samples + 1);
    for i in 0..=n_samples {
        let theta = 2.0 * std::f64::consts::PI * i as f64 / n_samples as f64;
        let (sin_t, cos_t) = theta.sin_cos();
        // Lateral offset on A's surface at angle θ measured from axis_b.
        let lateral = r * cos_t * ref_a + r * sin_t * y_a;
        let axial = r * cos_t * (*axis_a);
        curve_plus.push(p_intersect + lateral + lean_plus * axial);
        curve_minus.push(p_intersect + lateral + lean_minus * axial);
    }

    IntersectionCurve::TwoSampled(curve_plus, curve_minus)
}

// =============================================================================
// Plane-Torus intersection
// =============================================================================

/// Intersection of a plane and a torus.
///
/// Four cases:
/// - No intersection: plane doesn't reach the torus
/// - Tangent: single point or circle (degenerate)
/// - One circle: plane cuts through the torus once
/// - Two circles: plane cuts through outer and inner portions (Villarceau circles)
///
/// For simplicity, we use sampling for all cases since the analytic solution
/// involves quartic equations. The most common case (fillet) is plane
/// perpendicular to axis, which gives two circles.
fn plane_torus(plane: &Plane, torus: &TorusSurface) -> IntersectionCurve {
    let dist = plane.signed_distance(&torus.center).abs();
    let max_dist = torus.major_radius + torus.minor_radius;

    // Quick rejection: plane too far from torus
    if dist > max_dist + 1e-9 {
        return IntersectionCurve::Empty;
    }

    // Check if plane is perpendicular to torus axis (common case for fillets)
    let cos_angle = plane.normal_dir.as_ref().dot(torus.axis.as_ref()).abs();

    if (cos_angle - 1.0).abs() < 1e-12 {
        // Plane perpendicular to torus axis
        // The intersection is 0, 1, or 2 circles depending on distance
        let z = plane.signed_distance(&torus.center);
        let abs_z = z.abs();

        if abs_z > torus.minor_radius + 1e-9 {
            return IntersectionCurve::Empty;
        }

        if (abs_z - torus.minor_radius).abs() < 1e-9 {
            // Tangent: single circle at R from center
            let circle_center = torus.center - z * plane.normal_dir.into_inner();
            return IntersectionCurve::Circle(Circle3d::with_normal(
                circle_center,
                torus.major_radius,
                *plane.normal_dir.as_ref(),
            ));
        }

        // Two circles: inner and outer
        // r_circle = sqrt(r² - z²) is the radius contribution from the tube cross-section
        let r_offset = (torus.minor_radius * torus.minor_radius - z * z).sqrt();
        let r_outer = torus.major_radius + r_offset;
        let _r_inner = (torus.major_radius - r_offset).abs();

        let circle_center = torus.center - z * plane.normal_dir.into_inner();

        // For simplicity, return the outer circle (most relevant for filleting)
        // A more complete implementation would return both circles
        return IntersectionCurve::Circle(Circle3d::with_normal(
            circle_center,
            r_outer,
            *plane.normal_dir.as_ref(),
        ));
    }

    // General case: sample the intersection
    // The plane-torus intersection can be complex (Villarceau circles, spiric sections)
    // We use parameter-space sampling
    marching_ssi_torus_plane(plane, torus, 64)
}

/// Sample-based SSI specifically for plane-torus using UV parameter sweep.
fn marching_ssi_torus_plane(
    plane: &Plane,
    torus: &TorusSurface,
    n_samples: usize,
) -> IntersectionCurve {
    let mut points = Vec::new();

    // Sweep through U parameter (around the main axis)
    for i in 0..n_samples {
        let u = 2.0 * std::f64::consts::PI * i as f64 / n_samples as f64;

        // For each U, find V values where the torus intersects the plane
        // P(u, v) is on plane when plane.normal · (P - plane.origin) = 0
        // This is a transcendental equation in v, so we sample and find crossings

        let mut prev_dist = None;
        let n_v = 32;

        for j in 0..=n_v {
            let v = 2.0 * std::f64::consts::PI * j as f64 / n_v as f64;
            let pt = torus.evaluate(Point2::new(u, v));
            let dist = plane.signed_distance(&pt);

            if let Some(prev_d) = prev_dist {
                // Check for sign change
                if prev_d * dist < 0.0 {
                    // Refine the crossing using bisection
                    let v_prev = 2.0 * std::f64::consts::PI * (j - 1) as f64 / n_v as f64;
                    let v_refined = refine_crossing_v(torus, plane, u, v_prev, v);
                    let pt_refined = torus.evaluate(Point2::new(u, v_refined));
                    points.push(pt_refined);
                }
            }
            prev_dist = Some(dist);
        }
    }

    if points.is_empty() {
        IntersectionCurve::Empty
    } else {
        IntersectionCurve::Sampled(points)
    }
}

/// Binary search to refine the V parameter where torus crosses plane.
fn refine_crossing_v(torus: &TorusSurface, plane: &Plane, u: f64, v_a: f64, v_b: f64) -> f64 {
    let mut lo = v_a;
    let mut hi = v_b;

    for _ in 0..20 {
        let mid = 0.5 * (lo + hi);
        let pt = torus.evaluate(Point2::new(u, mid));
        let dist = plane.signed_distance(&pt);
        let pt_lo = torus.evaluate(Point2::new(u, lo));
        let dist_lo = plane.signed_distance(&pt_lo);

        if dist_lo * dist < 0.0 {
            hi = mid;
        } else {
            lo = mid;
        }
    }

    0.5 * (lo + hi)
}

// =============================================================================
// General marching SSI for complex surface pairs
// =============================================================================

/// Sample-based surface-surface intersection using a grid march approach.
///
/// This is used for complex surface pairs (torus-torus, B-spline, etc.)
/// where no closed-form solution exists.
fn marching_ssi(a: &dyn Surface, b: &dyn Surface, n_samples: usize) -> IntersectionCurve {
    let mut points = Vec::new();

    let ((u_min_a, u_max_a), (v_min_a, v_max_a)) = a.domain();
    // Clamp domains to reasonable bounds
    let u_min_a = u_min_a.max(-100.0);
    let u_max_a = u_max_a.min(100.0);
    let v_min_a = v_min_a.max(-100.0);
    let v_max_a = v_max_a.min(100.0);

    // Sample surface A and find closest points on surface B
    let n = n_samples;

    for i in 0..=n {
        let u = u_min_a + (u_max_a - u_min_a) * i as f64 / n as f64;
        for j in 0..=n {
            let v = v_min_a + (v_max_a - v_min_a) * j as f64 / n as f64;
            let pt_a = a.evaluate(Point2::new(u, v));

            // Find closest point on B to this point
            // Simple approach: check if distance is small
            let (closest_pt, dist) = closest_point_on_surface(b, &pt_a);

            if dist < 1e-3 {
                // Refine using Newton-Raphson or gradient descent
                let refined = refine_intersection_point(a, b, &pt_a, &closest_pt);
                if let Some(pt) = refined {
                    // Check for duplicates
                    let is_dup = points.iter().any(|p: &Point3| (*p - pt).norm() < 1e-6);
                    if !is_dup {
                        points.push(pt);
                    }
                }
            }
        }
    }

    if points.is_empty() {
        IntersectionCurve::Empty
    } else {
        // Sort points by some criterion to form a curve
        // For now, just return the sampled points
        IntersectionCurve::Sampled(points)
    }
}

/// Find the closest point on a surface to a given 3D point.
fn closest_point_on_surface(surface: &dyn Surface, target: &Point3) -> (Point3, f64) {
    let ((u_min, u_max), (v_min, v_max)) = surface.domain();
    let u_min = u_min.max(-100.0);
    let u_max = u_max.min(100.0);
    let v_min = v_min.max(-100.0);
    let v_max = v_max.min(100.0);

    let mut best_pt = Point3::origin();
    let mut best_dist = f64::INFINITY;

    let n = 16;
    for i in 0..=n {
        let u = u_min + (u_max - u_min) * i as f64 / n as f64;
        for j in 0..=n {
            let v = v_min + (v_max - v_min) * j as f64 / n as f64;
            let pt = surface.evaluate(Point2::new(u, v));
            let dist = (pt - target).norm();
            if dist < best_dist {
                best_dist = dist;
                best_pt = pt;
            }
        }
    }

    (best_pt, best_dist)
}

/// Refine an intersection point using iterative projection.
fn refine_intersection_point(
    _a: &dyn Surface,
    _b: &dyn Surface,
    pt_a: &Point3,
    pt_b: &Point3,
) -> Option<Point3> {
    // Simple approach: return midpoint if close enough
    let mid = Point3::new(
        0.5 * (pt_a.x + pt_b.x),
        0.5 * (pt_a.y + pt_b.y),
        0.5 * (pt_a.z + pt_b.z),
    );
    let dist = (pt_a - pt_b).norm();

    if dist < 1e-2 {
        Some(mid)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_kernel_math::Vec3;

    #[test]
    fn test_plane_plane_perpendicular() {
        let xy = Plane::xy();
        let xz = Plane::xz();

        let result = plane_plane(&xy, &xz);
        match result {
            IntersectionCurve::Line(line) => {
                // Intersection of XY and XZ planes is the X axis
                // The direction should be along X (cross of Z and Y normals)
                assert!(line.direction.x.abs() > 0.5);
                assert!(line.direction.y.abs() < 1e-10);
                assert!(line.direction.z.abs() < 1e-10);
            }
            _ => panic!("Expected Line intersection"),
        }
    }

    #[test]
    fn test_plane_plane_parallel() {
        let a = Plane::xy();
        let b = Plane::new(Point3::new(0.0, 0.0, 5.0), Vec3::x(), Vec3::y());

        let result = plane_plane(&a, &b);
        assert!(matches!(result, IntersectionCurve::Empty));
    }

    #[test]
    fn test_plane_sphere_through_center() {
        let plane = Plane::xy();
        let sphere = SphereSurface::new(10.0); // centered at origin

        let result = plane_sphere(&plane, &sphere);
        match result {
            IntersectionCurve::Circle(circle) => {
                assert!((circle.radius - 10.0).abs() < 1e-10);
                assert!(circle.center.z.abs() < 1e-10);
            }
            _ => panic!("Expected Circle intersection"),
        }
    }

    #[test]
    fn test_plane_sphere_tangent() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 10.0), Vec3::x(), Vec3::y());
        let sphere = SphereSurface::new(10.0);

        let result = plane_sphere(&plane, &sphere);
        match result {
            IntersectionCurve::Point(p) => {
                assert!((p.z - 10.0).abs() < 1e-9);
            }
            _ => panic!("Expected Point tangency, got {:?}", result),
        }
    }

    #[test]
    fn test_plane_sphere_no_intersection() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 15.0), Vec3::x(), Vec3::y());
        let sphere = SphereSurface::new(10.0);

        let result = plane_sphere(&plane, &sphere);
        assert!(matches!(result, IntersectionCurve::Empty));
    }

    #[test]
    fn test_sphere_sphere_intersect() {
        let a = SphereSurface::new(10.0); // at origin
        let b = SphereSurface::with_center(Point3::new(15.0, 0.0, 0.0), 10.0);

        let result = sphere_sphere(&a, &b);
        match result {
            IntersectionCurve::Circle(circle) => {
                // Circle should be between the two centers
                assert!(circle.center.x > 0.0 && circle.center.x < 15.0);
                assert!(circle.radius > 0.0);
            }
            _ => panic!("Expected Circle intersection"),
        }
    }

    #[test]
    fn test_sphere_sphere_too_far() {
        let a = SphereSurface::new(5.0);
        let b = SphereSurface::with_center(Point3::new(100.0, 0.0, 0.0), 5.0);

        let result = sphere_sphere(&a, &b);
        assert!(matches!(result, IntersectionCurve::Empty));
    }

    #[test]
    fn test_sphere_sphere_tangent() {
        let a = SphereSurface::new(5.0);
        let b = SphereSurface::with_center(Point3::new(10.0, 0.0, 0.0), 5.0);

        let result = sphere_sphere(&a, &b);
        match result {
            IntersectionCurve::Point(p) => {
                assert!((p.x - 5.0).abs() < 1e-9);
            }
            _ => panic!("Expected Point tangency"),
        }
    }

    #[test]
    fn test_plane_cylinder_perpendicular() {
        // Plane perpendicular to Z axis, cylinder along Z
        let plane = Plane::new(Point3::new(0.0, 0.0, 5.0), Vec3::x(), Vec3::y());
        let cyl = CylinderSurface::new(10.0);

        let result = plane_cylinder(&plane, &cyl);
        match result {
            IntersectionCurve::Circle(circle) => {
                assert!((circle.radius - 10.0).abs() < 1e-10);
                assert!((circle.center.z - 5.0).abs() < 1e-10);
            }
            _ => panic!("Expected Circle intersection, got {:?}", result),
        }
    }

    #[test]
    fn test_intersect_surfaces_dispatch() {
        let a: Box<dyn Surface> = Box::new(Plane::xy());
        let b: Box<dyn Surface> = Box::new(SphereSurface::new(10.0));

        let result = intersect_surfaces(a.as_ref(), b.as_ref()).expect("supported pair");
        assert!(matches!(result, IntersectionCurve::Circle(_)));
    }

    /// A surface that reports [`SurfaceKind::Plane`] but whose concrete type
    /// is not `Plane` — the downcast-mismatch condition that used to be a
    /// hard failure on the SSI path.
    #[derive(Debug, Clone)]
    struct LyingSurface(SphereSurface);

    impl Surface for LyingSurface {
        fn evaluate(&self, uv: Point2) -> Point3 {
            self.0.evaluate(uv)
        }
        fn normal(&self, uv: Point2) -> Dir3 {
            self.0.normal(uv)
        }
        fn d_du(&self, uv: Point2) -> vcad_kernel_math::Vec3 {
            self.0.d_du(uv)
        }
        fn d_dv(&self, uv: Point2) -> vcad_kernel_math::Vec3 {
            self.0.d_dv(uv)
        }
        fn domain(&self) -> ((f64, f64), (f64, f64)) {
            self.0.domain()
        }
        fn surface_type(&self) -> SurfaceKind {
            SurfaceKind::Plane // the lie
        }
        fn clone_box(&self) -> Box<dyn Surface> {
            Box::new(self.clone())
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn transform(&self, t: &vcad_kernel_math::Transform) -> Box<dyn Surface> {
            Box::new(LyingSurface(
                self.0
                    .transform(t)
                    .as_any()
                    .downcast_ref::<SphereSurface>()
                    .expect("sphere transform yields sphere")
                    .clone(),
            ))
        }
    }

    #[test]
    fn test_mismatched_surface_kind_returns_err_not_panic() {
        let liar: Box<dyn Surface> = Box::new(LyingSurface(SphereSurface::new(5.0)));
        let plane: Box<dyn Surface> = Box::new(Plane::xy());

        // Both orders must fail cleanly with the typed error.
        let r1 = intersect_surfaces(liar.as_ref(), plane.as_ref());
        assert!(matches!(
            r1,
            Err(SsiError::SurfaceKindMismatch {
                a: SurfaceKind::Plane,
                b: SurfaceKind::Plane,
            })
        ));
        let r2 = intersect_surfaces(plane.as_ref(), liar.as_ref());
        assert!(matches!(r2, Err(SsiError::SurfaceKindMismatch { .. })));
    }

    #[test]
    fn test_plane_torus_perpendicular() {
        // Plane through the center of a torus (perpendicular to axis)
        let plane = Plane::xy();
        let torus = TorusSurface::new(10.0, 3.0); // R=10, r=3

        let result = plane_torus(&plane, &torus);
        match result {
            IntersectionCurve::Circle(circle) => {
                // Outer circle should have radius R+r = 13
                assert!((circle.radius - 13.0).abs() < 1e-10);
                assert!(circle.center.z.abs() < 1e-10);
            }
            _ => panic!("Expected Circle intersection, got {:?}", result),
        }
    }

    #[test]
    fn test_plane_torus_no_intersection() {
        // Plane far from torus
        let plane = Plane::new(Point3::new(0.0, 0.0, 20.0), Vec3::x(), Vec3::y());
        let torus = TorusSurface::new(10.0, 3.0); // max extent is R+r = 13

        let result = plane_torus(&plane, &torus);
        assert!(matches!(result, IntersectionCurve::Empty));
    }

    #[test]
    fn test_plane_torus_tangent() {
        // Plane tangent to top of torus tube
        let plane = Plane::new(Point3::new(0.0, 0.0, 3.0), Vec3::x(), Vec3::y());
        let torus = TorusSurface::new(10.0, 3.0);

        let result = plane_torus(&plane, &torus);
        // Should be a circle of radius R
        match result {
            IntersectionCurve::Circle(circle) => {
                assert!((circle.radius - 10.0).abs() < 1e-10);
            }
            _ => panic!("Expected Circle intersection at tangent"),
        }
    }
}
