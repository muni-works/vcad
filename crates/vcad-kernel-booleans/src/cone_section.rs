//! Where a plane cuts through the side of a cone.
//!
//! The section of the two infinite surfaces is a conic, and the marching
//! sampler in [`crate::ssi`] only strews points along it. A split needs more:
//! one polyline that both faces cut along, with a vertex exactly where the
//! section meets the cone's rims and the flat face's edges, because the faces
//! next door have a vertex there too.

use std::f64::consts::PI;

use vcad_kernel_geom::{Circle3d, ConeSurface, CylinderSurface, Plane};
use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::FaceId;

use crate::ssi::IntersectionCurve;

/// Largest distance (mm) between the section and its polyline.
const SAG: f64 = 1e-3;
/// Points closer than this (mm) are one point.
const SAME: f64 = 1e-6;
/// A section that leaves a cone's rim by no more than this (mm) runs along it:
/// drawings give their corners to four or five decimals.
const GRAZE: f64 = 2e-4;
/// Trimmed ends this close (mm) to a point of the section are that point.
const SNAP: f64 = 1e-5;
/// A sample this close (mm) to a corner makes way for it.
const CROWDED: f64 = 1e-4;

fn surface_of<T: 'static + Clone>(solid: &BRepSolid, face: FaceId) -> Option<T> {
    solid.geometry.surfaces[solid.topology.faces[face].surface_index]
        .as_any()
        .downcast_ref::<T>()
        .cloned()
}

/// The edges of a face as pairs of points, holes included.
fn edges_of(solid: &BRepSolid, face: FaceId) -> Vec<(Point3, Point3)> {
    let topo = &solid.topology;
    let f = &topo.faces[face];
    let mut out = Vec::new();
    for lp in std::iter::once(f.outer_loop).chain(f.inner_loops.iter().copied()) {
        let pts: Vec<Point3> = topo
            .loop_half_edges(lp)
            .map(|he| topo.vertices[topo.half_edges[he].origin].point)
            .collect();
        out.extend((0..pts.len()).map(|i| (pts[i], pts[(i + 1) % pts.len()])));
    }
    out
}

/// The part of `curve` that matters to a flat face and a conical face.
///
/// `None` for every other pair of faces, and for the sections that already
/// have a closed form the splitters use (rulings through the tip). A circle
/// the round face does not reach comes back empty: it belongs to the wall's
/// extension and would only cut the flat face to pieces.
pub(crate) fn section(
    a: (&BRepSolid, FaceId),
    b: (&BRepSolid, FaceId),
    curve: &IntersectionCurve,
) -> Option<IntersectionCurve> {
    if let (Some(first), Some(second)) = (
        surface_of::<ConeSurface>(a.0, a.1),
        surface_of::<ConeSurface>(b.0, b.1),
    ) {
        return between_cones((a.0, &first), (b.0, &second));
    }
    for (round, wall) in [(a, b), (b, a)] {
        if let (Some(cone), Some(cylinder)) = (
            surface_of::<ConeSurface>(round.0, round.1),
            surface_of::<CylinderSurface>(wall.0, wall.1),
        ) {
            return through_round_wall((round.0, &cone), (wall.0, &cylinder));
        }
    }
    if !matches!(
        curve,
        IntersectionCurve::Circle(_) | IntersectionCurve::Sampled(_)
    ) {
        return None;
    }
    if let IntersectionCurve::Circle(circle) = curve {
        for (wall, flat) in [(a, b), (b, a)] {
            if surface_of::<Plane>(flat.0, flat.1).is_some() && ends_short_of(wall, circle) {
                return Some(IntersectionCurve::Empty);
            }
        }
    }
    let ((flat, plane), (round, cone)) = match (
        surface_of::<Plane>(a.0, a.1),
        surface_of::<ConeSurface>(b.0, b.1),
    ) {
        (Some(p), Some(c)) => ((a, p), (b, c)),
        _ => (
            (b, surface_of::<Plane>(b.0, b.1)?),
            (a, surface_of::<ConeSurface>(a.0, a.1)?),
        ),
    };
    let axis = cone.axis.into_inner();
    let height = |p: &Point3| (*p - cone.apex).dot(axis);
    let extent = |edges: &[(Point3, Point3)]| {
        edges
            .iter()
            .map(|(p, _)| height(p))
            .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)))
    };
    let (lo, hi) = extent(&edges_of(round.0, round.1));
    if hi <= lo {
        return None;
    }
    if let IntersectionCurve::Circle(c) = curve {
        let h = height(&c.center);
        let missed = h < lo - SAME || h > hi + SAME;
        return missed.then_some(IntersectionCurve::Empty);
    }

    let n = plane.normal_dir.into_inner();
    let tan = cone.half_angle.tan();
    // Every face on this cone and in this plane has to see the same line, so
    // its corners come from all of them and not only from the pair at hand.
    let flat_edges: Vec<(Point3, Point3)> = flat
        .0
        .topology
        .faces
        .keys()
        .filter(|&f| {
            surface_of::<Plane>(flat.0, f).is_some_and(|p| {
                p.normal_dir.as_ref().cross(n).norm() < 1e-9
                    && (p.origin - plane.origin).dot(n).abs() < SAME
            })
        })
        .flat_map(|f| edges_of(flat.0, f))
        .collect();
    // Past the rim, and past the flat face: a cut has to reach its edge.
    let far = flat_edges.iter().map(|(p, _)| height(p)).fold(hi, f64::max);
    // Where the flat face's edges run through the cone.
    let mut hits = Vec::new();
    let k2 = 1.0 + tan * tan;
    for (p, q) in flat_edges {
        let (s, e) = (p - cone.apex, q - p);
        let (sh, eh) = (s.dot(axis), e.dot(axis));
        let qa = e.norm_squared() - k2 * eh * eh;
        let qb = s.dot(e) - k2 * sh * eh;
        let qc = s.norm_squared() - k2 * sh * sh;
        let roots = if qa.abs() < 1e-12 * e.norm_squared().max(1e-12) {
            [(qb.abs() > 1e-15).then_some(-qc / (2.0 * qb)), None]
        } else {
            let disc = qb * qb - qa * qc;
            let root = disc.max(0.0).sqrt();
            [
                (disc >= 0.0).then_some((-qb - root) / qa),
                (disc >= 0.0).then_some((-qb + root) / qa),
            ]
        };
        let slack = SAME / e.norm().max(SAME);
        for t in roots.into_iter().flatten() {
            let hit = s + t * e;
            if (-slack..=1.0 + slack).contains(&t) && hit.dot(axis) > SAME {
                hits.push(hit);
            }
        }
    }
    let round_faces = faces_on(round.0, &cone);
    through(
        &cone,
        &round_faces,
        (plane.origin, n),
        far + 0.05 * (hi - lo),
        &[],
        &hits,
    )
}

/// Give the line a flat face cuts into a round wall a corner exactly where the
/// wall goes over into a cone.
///
/// The cone's own section has a corner there. Where the two meet at a few
/// degrees, their chords would otherwise cross some microns beside it, and the
/// flat face would get a corner that neither round face has.
pub(crate) fn corners_at_cones(
    a: (&BRepSolid, FaceId),
    b: (&BRepSolid, FaceId),
    curve: IntersectionCurve,
) -> IntersectionCurve {
    /// Farthest a corner can lie off the chord it goes into.
    const RISE: f64 = 5e-3;
    let IntersectionCurve::Sampled(mut points) = curve else {
        return curve;
    };
    for (round, flat) in [(a, b), (b, a)] {
        let (Some(wall), Some(plane)) = (
            surface_of::<CylinderSurface>(round.0, round.1),
            surface_of::<Plane>(flat.0, flat.1),
        ) else {
            continue;
        };
        for p in rim_points(&wall, &rims_at_cones(round, &wall), &plane) {
            let nearest = points
                .windows(2)
                .map(|w| {
                    let side = w[1] - w[0];
                    let t = ((p - w[0]).dot(side) / side.norm_squared().max(1e-30)).clamp(0.0, 1.0);
                    (p - (w[0] + t * side)).norm()
                })
                .enumerate()
                .min_by(|x, y| x.1.total_cmp(&y.1));
            let Some((i, _)) = nearest.filter(|(_, off)| *off < RISE) else {
                continue;
            };
            let last = points.len() - 1;
            // A sample right beside the corner becomes the corner.
            match [i, i + 1]
                .into_iter()
                .find(|&k| (points[k] - p).norm() < CROWDED)
            {
                Some(k) => {
                    let closed = (points[0] - points[last]).norm() < 1e-9;
                    points[k] = p;
                    if closed && (k == 0 || k == last) {
                        (points[0], points[last]) = (p, p);
                    }
                }
                None => points.insert(i + 1, p),
            }
        }
    }
    IntersectionCurve::Sampled(points)
}

/// The heights along a round wall's axis where its face ends at a cone.
fn rims_at_cones((solid, face): (&BRepSolid, FaceId), wall: &CylinderSurface) -> Vec<f64> {
    let axis = wall.axis.into_inner();
    let heights = edges_of(solid, face)
        .into_iter()
        .map(|(p, _)| (p - wall.center).dot(axis));
    let (lo, hi) = heights.fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)));
    let mut ends = vec![lo, hi];
    ends.retain(|h| {
        solid.geometry.surfaces.iter().any(|surface| {
            let Some(cone) = surface.as_any().downcast_ref::<ConeSurface>() else {
                return false;
            };
            let from_tip = wall.center + axis * *h - cone.apex;
            let up = cone.axis.into_inner();
            up.cross(axis).norm() < 1e-9
                && from_tip.cross(up).norm() < SAME
                && (from_tip.dot(up) * cone.half_angle.tan() - wall.radius).abs() < SAME
        })
    });
    ends
}

/// Where a plane meets a round wall at these heights.
fn rim_points(wall: &CylinderSurface, heights: &[f64], plane: &Plane) -> Vec<Point3> {
    let n = plane.normal_dir.into_inner();
    let (axis, x) = (wall.axis.into_inner(), wall.ref_dir.into_inner());
    let y = axis.cross(x);
    let (nx, ny) = (n.dot(x), n.dot(y));
    let swing = wall.radius * nx.hypot(ny);
    if swing < SAME {
        return Vec::new();
    }
    let mut out = Vec::new();
    for h in heights {
        let middle = wall.center + axis * *h;
        let k = (plane.origin - middle).dot(n) / swing;
        if k.abs() >= 1.0 {
            continue;
        }
        for turn in [-k.acos(), k.acos()] {
            let (sin, cos) = (ny.atan2(nx) + turn).sin_cos();
            out.push(middle + wall.radius * (cos * x + sin * y));
        }
    }
    out
}

/// Whether a cylinder wall ends before the plane of a circle around it.
fn ends_short_of((solid, face): (&BRepSolid, FaceId), circle: &Circle3d) -> bool {
    let Some(wall) = surface_of::<CylinderSurface>(solid, face) else {
        return false;
    };
    let axis = wall.axis.into_inner();
    let heights = edges_of(solid, face)
        .into_iter()
        .map(|(p, _)| (p - circle.center).dot(axis));
    let (lo, hi) = heights.fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)));
    lo < hi && (lo > SAME || hi < -SAME)
}

/// The edges of every face of a solid lying on one cone, face by face.
fn faces_on(solid: &BRepSolid, cone: &ConeSurface) -> Vec<Vec<(Point3, Point3)>> {
    let same = |c: ConeSurface| {
        (c.apex - cone.apex).norm() < SAME
            && (c.axis.into_inner() - cone.axis.into_inner()).norm() < 1e-9
            && (c.half_angle - cone.half_angle).abs() < 1e-9
    };
    let faces = solid.topology.faces.keys();
    faces
        .filter(|&f| surface_of::<ConeSurface>(solid, f).is_some_and(same))
        .map(|f| edges_of(solid, f))
        .collect()
}

/// Where two cones of one angle meet whose axes run side by side: a
/// countersink through a chamfer, say. The points on both lie in a plane.
/// `None` for all other cones.
fn between_cones(
    (solid, cone): (&BRepSolid, &ConeSurface),
    (other_solid, other): (&BRepSolid, &ConeSurface),
) -> Option<IntersectionCurve> {
    let (axis, other_axis) = (cone.axis.into_inner(), other.axis.into_inner());
    let apart = other.apex - cone.apex;
    let sideways = apart - axis * apart.dot(axis);
    if axis.cross(other_axis).norm() > 1e-9
        || (cone.half_angle - other.half_angle).abs() > 1e-9
        || sideways.norm() < SAME
    {
        return None;
    }
    // Both read |p - apex|² = k (height)², so their difference is flat.
    let k = 1.0 + cone.half_angle.tan().powi(2);
    let (up, normal) = (apart.dot(axis), apart - axis * (k * apart.dot(axis)));
    let distance = 0.5 * (apart.norm_squared() - k * up * up) / normal.norm();
    let normal = normal.normalize();
    let origin = cone.apex + normal * distance;

    let height = |p: &Point3| (*p - cone.apex).dot(axis);
    let (own, others) = (faces_on(solid, cone), faces_on(other_solid, other));
    let bounds = |faces: &[Vec<(Point3, Point3)>]| {
        let heights = faces.iter().flatten().map(|(p, _)| height(p));
        heights.fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)))
    };
    let (mine, theirs) = (bounds(&own), bounds(&others));
    let (lo, hi) = (mine.0.min(theirs.0), mine.1.max(theirs.1));
    // The other cone's rims are level on this one, and its sides are straight.
    let mut levels = Vec::new();
    let mut hits = Vec::new();
    for edges in &others {
        let (low, high) = bounds(std::slice::from_ref(edges));
        levels.extend([low, high]);
        for (p, q) in edges {
            let side = *q - *p;
            let out = if (height(p) - height(&other.apex)).abs() > SAME {
                *p - other.apex
            } else {
                *q - other.apex
            };
            let fall = side.dot(normal);
            if side.dot(axis).abs() < SAME
                || out.cross(side).norm() > SAME * out.norm()
                || fall.abs() < 1e-12
            {
                continue;
            }
            let hit = *p + side * ((origin - *p).dot(normal) / fall);
            hits.push(hit - cone.apex);
        }
    }
    let line = through(
        cone,
        &own,
        (origin, normal),
        hi + 0.05 * (hi - lo),
        &levels,
        &hits,
    )?;

    let IntersectionCurve::Sampled(mut points) = line else {
        return Some(IntersectionCurve::Empty);
    };
    // On the far side of the other tip runs that cone's mirror image.
    if points
        .iter()
        .any(|p| (*p - other.apex).dot(other_axis) <= SAME)
    {
        return Some(IntersectionCurve::Empty);
    }
    // A closed line starts as far as can be from where both cones have faces,
    // so that no stretch there comes in two halves.
    if points[0] == points[points.len() - 1] {
        points.pop();
        let middle = 0.5 * (mine.0.max(theirs.0) + mine.1.min(theirs.1));
        let away = |p: &Point3| (height(p) - middle).abs();
        let start =
            (0..points.len()).max_by(|&i, &j| away(&points[i]).total_cmp(&away(&points[j])));
        points.rotate_left(start.unwrap_or(0));
        points.push(points[0]);
    }
    Some(IntersectionCurve::Sampled(points))
}

/// Whether every line along the wall meets the cone just once, and the cone's
/// tip lies outside it: then the section is a loop beside the tip.
fn runs_beside_tip(cone: &ConeSurface, wall: &CylinderSurface) -> bool {
    let along = wall.axis.into_inner();
    let tip = cone.apex - wall.center;
    let tip = tip - along * tip.dot(along);
    wall.radius.powi(2) - tip.norm_squared() < SAME * wall.radius
        && along.dot(cone.axis.as_ref()).abs() > cone.half_angle.cos() + 1e-6
}

/// The one or two stretches of a section beside the cone's tip as the loop
/// they belong to. It is closed past the rims, where it cuts nothing. `None`
/// for all other sections.
pub(crate) fn loop_beside_tip(
    a: (&BRepSolid, FaceId),
    b: (&BRepSolid, FaceId),
    curve: &IntersectionCurve,
) -> Option<IntersectionCurve> {
    let pair = |round: (&BRepSolid, FaceId), wall: (&BRepSolid, FaceId)| {
        Some((
            surface_of::<ConeSurface>(round.0, round.1)?,
            surface_of::<CylinderSurface>(wall.0, wall.1)?,
        ))
    };
    let (cone, wall) = pair(a, b).or_else(|| pair(b, a))?;
    if crate::ssi::cylinder_cone_coaxial(&wall, &cone) || !runs_beside_tip(&cone, &wall) {
        return None;
    }
    let mut points = match curve {
        IntersectionCurve::Sampled(one) => one.clone(),
        IntersectionCurve::TwoSampled(one, two) => [&one[..], &two[..]].concat(),
        _ => return None,
    };
    if points.first() != points.last() {
        points.push(points[0]);
    }
    Some(IntersectionCurve::Sampled(points))
}

/// Where a cone runs through a round wall that has its tip inside: a
/// countersink beside the crown of a shaft, say. Every line down the cone
/// passes the wall once, so the section is a height for each angle. The same
/// goes for a tip outside that points away from the wall while the cone ends
/// inside it: a countersink cut from within a bore. With the tip outside
/// otherwise, a wall steeper than the cone is taken the other way around:
/// every line down the wall passes the cone once, as for a hole that drops
/// through the slanted rim of a recess. The section leaves the cone through
/// its rims where the wall is beyond them, and comes in two stretches where it
/// does so on both sides. `None` for all other pairs.
fn through_round_wall(
    (solid, cone): (&BRepSolid, &ConeSurface),
    (other, wall): (&BRepSolid, &CylinderSurface),
) -> Option<IntersectionCurve> {
    /// Steps around the cone in which a stretch has to show.
    const STEPS: usize = 128;
    if crate::ssi::cylinder_cone_coaxial(wall, cone) {
        return None;
    }
    let (axis, along) = (cone.axis.into_inner(), wall.axis.into_inner());
    let (x, y, tan) = (
        cone.ref_dir.into_inner(),
        cone.y_dir(),
        cone.half_angle.tan(),
    );
    let off = |v: Vec3| v - along * v.dot(along);
    let tip = off(cone.apex - wall.center);
    let inside = wall.radius.powi(2) - tip.norm_squared();
    let own = faces_on(solid, cone);
    let height = |p: &Point3| (*p - cone.apex).dot(axis);
    let (lo, hi) = own
        .iter()
        .flatten()
        .map(|(p, _)| height(p))
        .fold((f64::MAX, f64::MIN), |(l, h), z| (l.min(z), h.max(z)));
    if hi <= lo || lo < -SAME {
        return None;
    }
    let top = hi + 0.05 * (hi - lo);
    let ruling = |t: f64| axis + tan * (t.cos() * x + t.sin() * y);
    // From a tip outside, a line that comes in on the cone's own side and has
    // not left again. Where the section runs over a rim, the cone's end cuts
    // the wall too, and the pieces don't fit together.
    let comes_in = inside < 0.0
        && (0..STEPS).all(|step| {
            let d = off(ruling(step as f64 * 2.0 * PI / STEPS as f64));
            let (k, half) = (d.norm_squared(), tip.dot(d));
            let disc = half * half + k * inside;
            half < 0.0
                && disc > 1e-6 * half * half
                && disc.sqrt() - half > k * top
                && (lo + GRAZE..hi - GRAZE).contains(&(-inside / (disc.sqrt() - half)))
        });
    let from_tip = comes_in || inside >= SAME * wall.radius;
    let slope = along.dot(axis);
    if !from_tip && !runs_beside_tip(cone, wall) {
        return None;
    }
    let reach = |t: f64| {
        let d = off(ruling(t));
        let (k, half) = (d.norm_squared(), tip.dot(d));
        let root = (half * half + k * inside).sqrt();
        if comes_in {
            return -inside / (root - half);
        }
        // Written so that a line along the wall gives infinity, not 0/0.
        if half > 0.0 {
            inside / (root + half)
        } else {
            (root - half) / k
        }
    };
    let (wall_x, wall_y) = (
        wall.ref_dir.into_inner(),
        along.cross(wall.ref_dir.as_ref()),
    );
    let at = |t: f64| {
        if from_tip {
            return cone.apex + reach(t) * ruling(t);
        }
        let foot = wall.center + wall.radius * (t.cos() * wall_x + t.sin() * wall_y);
        let (v, k) = (foot - cone.apex, 1.0 + tan * tan);
        let a = 1.0 - k * slope * slope;
        let b = v.dot(along) - k * v.dot(axis) * slope;
        let c = v.norm_squared() - k * v.dot(axis).powi(2);
        let root = (b * b - a * c).max(0.0).sqrt();
        // The other solution lies on the cone's mirror image beyond its tip.
        foot + (-b - root * slope.signum()) / a * along
    };
    let reach = |t: f64| if from_tip { reach(t) } else { height(&at(t)) };
    let bottom = if from_tip {
        f64::MIN
    } else {
        (lo - 0.05 * (hi - lo)).max(0.5 * lo)
    };

    // Functions of the angle that are zero where the section has a corner.
    let mut zeros: Vec<Box<dyn Fn(f64) -> f64 + '_>> = Vec::new();
    let mut stops: Vec<f64> = Vec::new();
    let turn_of = |v: Vec3| v.dot(y).atan2(v.dot(x)).rem_euclid(2.0 * PI);
    let mut levels: Vec<f64> = Vec::new();
    for edges in &own {
        for (p, q) in edges {
            levels.push(height(p));
            let (v, side) = (*p - cone.apex, *q - *p);
            if side.dot(axis).abs() > SAME && v.cross(side).norm() < SAME * v.norm() {
                if from_tip {
                    stops.push(turn_of(v));
                } else {
                    let side = v - axis * v.dot(axis);
                    zeros.push(Box::new(move |t| (at(t) - cone.apex).cross(side).dot(axis)));
                }
            }
        }
    }
    levels.sort_by(f64::total_cmp);
    levels.dedup_by(|p, q| (*p - *q).abs() < SAME);
    // More than a few: a rim that itself is some section.
    if levels.len() > 8 {
        levels = vec![lo, hi];
    }
    for level in levels.into_iter().filter(|h| *h > SAME) {
        zeros.push(Box::new(move |t| reach(t).min(4.0 * top) - level));
    }
    let beside = |p: &Point3| (*p - wall.center).dot(along);
    let mut ends: Vec<f64> = Vec::new();
    let mut sides: Vec<Vec3> = Vec::new();
    for face in other.topology.faces.keys() {
        if !surface_of::<CylinderSurface>(other, face).is_some_and(|c| {
            (c.radius - wall.radius).abs() < SAME
                && c.axis.as_ref().cross(along).norm() < 1e-9
                && off(c.center - wall.center).norm() < SAME
        }) {
            continue;
        }
        for (p, q) in edges_of(other, face) {
            let (level, side) = (beside(&p), beside(&q) - beside(&p));
            if side.abs() < SAME {
                ends.push(level);
            } else if off(q - p).norm() < SAME {
                sides.push(off(p - wall.center));
            }
        }
    }
    ends.sort_by(f64::total_cmp);
    ends.dedup_by(|p, q| (*p - *q).abs() < SAME);
    for level in ends {
        zeros.push(Box::new(move |t| beside(&at(t)) - level));
    }
    for side in sides {
        zeros.push(Box::new(move |t| {
            off(at(t) - wall.center).cross(side).dot(along)
        }));
    }
    let mut crossings = Vec::new();
    let find = |zero: &dyn Fn(f64) -> f64, out: &mut Vec<f64>| {
        for k in 0..STEPS {
            let step = 2.0 * PI / STEPS as f64;
            let (mut from, mut to) = (k as f64 * step, (k + 1) as f64 * step);
            let below = zero(from) <= 0.0;
            if below == (zero(to) <= 0.0) {
                continue;
            }
            for _ in 0..60 {
                let mid = 0.5 * (from + to);
                if (zero(mid) <= 0.0) == below {
                    from = mid;
                } else {
                    to = mid;
                }
            }
            out.push(0.5 * (from + to));
        }
    };
    find(&|t| reach(t).min(4.0 * top) - top, &mut crossings);
    if !from_tip {
        find(&|t| reach(t) - bottom, &mut crossings);
    }
    for zero in &zeros {
        find(zero.as_ref(), &mut stops);
    }
    let valid = |t: f64| (bottom..top).contains(&reach(t));
    let mut samples = Vec::new();
    for k in 0..STEPS {
        let step = 2.0 * PI / STEPS as f64;
        let (from, to) = (k as f64 * step, (k + 1) as f64 * step);
        if valid(from) {
            samples.push(from);
        }
        sample(&at, &valid, from, to, 0, &mut samples);
    }
    // One stretch, from one angle up to a larger one.
    let stretch = |from: f64, to: f64, ends: bool| -> Vec<Point3> {
        let lift = |t: &f64| {
            let t = from + (t - from).rem_euclid(2.0 * PI);
            (t < to).then_some(t)
        };
        // The cone's own straight sides come first in `stops`. Whatever hits
        // the same spot again, a hair beside it, would leave an edge too short
        // to read back, also across the start of a closed line.
        let mut corners: Vec<(f64, Point3)> = Vec::new();
        if ends {
            corners.extend([from, to].map(|t| (t, at(t))));
        }
        for t in stops.iter().filter_map(lift) {
            let p = at(t);
            if corners.iter().all(|c| (c.1 - p).norm() > SNAP) {
                corners.push((t, p));
            }
        }
        let mut points = corners.clone();
        for t in samples.iter().filter_map(lift) {
            let p = at(t);
            let crowded = corners.iter().any(|c| (c.1 - p).norm() < CROWDED);
            if !crowded {
                points.push((t, p));
            }
        }
        points.sort_by(|p, q| p.0.total_cmp(&q.0));
        points.into_iter().map(|p| p.1).collect()
    };
    crossings.sort_by(f64::total_cmp);
    if crossings.is_empty() {
        if !valid(0.0) {
            return Some(IntersectionCurve::Empty);
        }
        let mut line = stretch(0.0, 2.0 * PI, false);
        line.push(line[0]);
        return Some(IntersectionCurve::Sampled(line));
    }
    let mut stretches = Vec::new();
    for (i, &from) in crossings.iter().enumerate() {
        let to = crossings
            .get(i + 1)
            .copied()
            .unwrap_or(crossings[0] + 2.0 * PI);
        if valid(0.5 * (from + to)) {
            stretches.push(stretch(from, to, true));
        }
    }
    match (stretches.pop(), stretches.pop(), stretches.pop()) {
        (None, ..) => Some(IntersectionCurve::Empty),
        (Some(one), None, _) => Some(IntersectionCurve::Sampled(one)),
        (Some(one), Some(two), None) => Some(IntersectionCurve::TwoSampled(one, two)),
        _ => None,
    }
}

/// Where a plane runs through a cone, up to the height `top`. The line gets
/// corners at the rims and straight sides of the cone's `faces`, at the
/// heights `levels` and beside the points `hits`, given from the tip.
fn through(
    cone: &ConeSurface,
    round_faces: &[Vec<(Point3, Point3)>],
    (origin, n): (Point3, Vec3),
    top: f64,
    levels: &[f64],
    hits: &[Vec3],
) -> Option<IntersectionCurve> {
    let axis = cone.axis.into_inner();
    let height = |p: &Point3| (*p - cone.apex).dot(axis);
    // At angle u the section lies at the height d / (n·axis + tan·n·radial(u)).
    let d = (origin - cone.apex).dot(n);
    let (n, d) = if d < 0.0 { (-n, -d) } else { (n, d) };
    let (x, y, tan) = (
        cone.ref_dir.into_inner(),
        cone.y_dir(),
        cone.half_angle.tan(),
    );
    let (nx, ny, along) = (n.dot(x), n.dot(y), n.dot(axis));
    let (swing, middle) = (tan * nx.hypot(ny), ny.atan2(nx));
    if swing < 1e-12 {
        return None;
    }
    let at = |t: f64| -> Point3 {
        let (s, c) = (middle + t).sin_cos();
        let h = d / (along + swing * t.cos());
        cone.apex + h * (axis + tan * (c * x + s * y))
    };
    // Half the angle over which the section stays below a height.
    let reach = |h: f64| (d / h - along) / swing;
    let k = reach(top);
    if k >= 1.0 {
        return Some(IntersectionCurve::Empty);
    }
    let closed = k <= -1.0;
    let end = if closed { PI } else { k.acos() };

    let turn_of = |v: Vec3| {
        let turn = v.dot(y).atan2(v.dot(x)) - middle;
        (turn + PI).rem_euclid(2.0 * PI) - PI
    };
    let mut levels = levels.to_vec();
    let mut stops: Vec<f64> = hits.iter().map(|v| turn_of(*v)).collect();
    for edges in round_faces {
        let heights = edges.iter().map(|(p, _)| height(p));
        let (lo, hi) = heights.fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)));
        levels.extend([lo, hi]);
        // Sides that run straight up the cone, its seam among them.
        for (p, q) in edges {
            let (low, high) = if height(p) < height(q) {
                (p, q)
            } else {
                (q, p)
            };
            let v = *high - cone.apex;
            let across = v.cross(*high - *low).norm();
            if height(high) - height(low) > SAME && across < SAME * v.norm() {
                stops.push(turn_of(v));
            }
        }
    }
    for level in levels.into_iter().filter(|h| *h > SAME) {
        let k = reach(level);
        if k.abs() < 1.0 {
            stops.extend([-k.acos(), k.acos()]);
        }
    }
    stops.retain(|t| t.abs() < end);
    stops.extend([-end, end]);
    stops.sort_by(f64::total_cmp);
    let mut corners: Vec<(f64, Point3)> = Vec::new();
    for t in stops {
        let p = at(t);
        if corners.last().is_none_or(|c| (p - c.1).norm() > SAME) {
            corners.push((t, p));
        }
    }
    let mut points = corners.clone();
    let valid = |t: f64| t.abs() < end;
    let mut samples = Vec::new();
    sample(&at, &valid, -PI, 0.0, 0, &mut samples);
    samples.push(0.0);
    sample(&at, &valid, 0.0, PI, 0, &mut samples);
    for t in samples {
        let p = at(t);
        let next = corners.partition_point(|c| c.0 < t);
        let crowded = corners[next.saturating_sub(1)..(next + 1).min(corners.len())]
            .iter()
            .any(|c| (c.1 - p).norm() < CROWDED);
        if !crowded {
            points.push((t, p));
        }
    }
    points.sort_by(|p, q| p.0.total_cmp(&q.0));
    if closed {
        // The two ends are one point; say so exactly.
        let first = points[0].1;
        let last = points.len() - 1;
        points[last].1 = first;
    }
    Some(IntersectionCurve::Sampled(
        points.into_iter().map(|p| p.1).collect(),
    ))
}

/// The stretch of a section between two points on it, both snapped to its own
/// vertices where they are one.
fn stretch(points: &[Point3], entry: &Point3, exit: &Point3) -> Vec<Point3> {
    let place = |p: &Point3| {
        let mut best = (f64::MAX, 0.0);
        for (i, w) in points.windows(2).enumerate() {
            let side = w[1] - w[0];
            let f = ((*p - w[0]).dot(side) / side.norm_squared().max(1e-30)).clamp(0.0, 1.0);
            let off = (*p - (w[0] + f * side)).norm();
            if off < best.0 {
                best = (off, i as f64 + f);
            }
        }
        best.1
    };
    let snap = |p: &Point3| {
        points
            .iter()
            .find(|q| (**q - *p).norm() < SNAP)
            .copied()
            .unwrap_or(*p)
    };
    let (from, to) = (place(entry), place(exit));
    let (first, last) = (snap(entry), snap(exit));
    let mut out = vec![first];
    out.extend(
        points
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                let i = *i as f64;
                i > from && i < to && (**p - first).norm() > SNAP && (**p - last).norm() > SNAP
            })
            .map(|(_, p)| *p),
    );
    out.push(last);
    out
}

/// Whether a section stays on one of the rims of a conical face between the
/// two points: the flat face ends at the rim, give or take the last decimal of
/// the drawing, and cuts nothing.
pub(crate) fn runs_along_rim(
    solid: &BRepSolid,
    face: FaceId,
    points: &[Point3],
    entry: &Point3,
    exit: &Point3,
) -> bool {
    let Some(cone) = surface_of::<ConeSurface>(solid, face) else {
        return false;
    };
    let height = |p: &Point3| (*p - cone.apex).dot(cone.axis.into_inner());
    let (lo, hi) = edges_of(solid, face)
        .iter()
        .map(|(p, _)| height(p))
        .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)));
    let part = stretch(points, entry, exit);
    [lo, hi]
        .iter()
        .any(|rim| part.iter().all(|p| (height(p) - rim).abs() < GRAZE))
}

/// One cut for the sections that go around a conical face together.
///
/// The walls of a many-sided hole each cut the cone along their own section,
/// and only as far as the wall reaches. Cut one by one, every section would run
/// on over the whole cone and split it into a grid that grows with the square
/// of the number of walls. Laid end to end the stretches form one closed line.
/// Where the walls leave the cone in between, that line runs just past the
/// rim they left through, where it cuts nothing.
pub(crate) fn join_around(
    solid: &BRepSolid,
    face: FaceId,
    cuts: Vec<(IntersectionCurve, Point3, Point3)>,
) -> Vec<(IntersectionCurve, Point3, Point3)> {
    let is_part = |cut: &(IntersectionCurve, Point3, Point3)| {
        matches!(cut.0, IntersectionCurve::Sampled(_)) && (cut.1 - cut.2).norm() > SNAP
    };
    if cuts.iter().filter(|c| is_part(c)).count() < 3 {
        return cuts;
    }
    let Some(cone) = surface_of::<ConeSurface>(solid, face) else {
        return cuts;
    };
    let Some(line) = around(
        &cone,
        &edges_of(solid, face),
        cuts.iter().filter(|c| is_part(c)),
    ) else {
        return cuts;
    };
    let start = line[0];
    std::iter::once((IntersectionCurve::Sampled(line), start, start))
        .chain(cuts.iter().filter(|c| !is_part(c)).cloned())
        .collect()
}

/// The closed line [`join_around`] cuts along, `None` unless the stretches
/// follow each other once around the cone.
fn around<'a>(
    cone: &ConeSurface,
    edges: &[(Point3, Point3)],
    cuts: impl Iterator<Item = &'a (IntersectionCurve, Point3, Point3)>,
) -> Option<Vec<Point3>> {
    let axis = cone.axis.into_inner();
    let (x, y) = (cone.ref_dir.into_inner(), cone.y_dir());
    let height = |p: &Point3| (*p - cone.apex).dot(axis);
    let turn = |p: &Point3| {
        let v = *p - cone.apex;
        v.dot(y).atan2(v.dot(x)).rem_euclid(2.0 * PI)
    };
    let (lo, hi) = edges
        .iter()
        .map(|(p, _)| height(p))
        .fold((f64::MAX, f64::MIN), |(l, h), z| (l.min(z), h.max(z)));
    let mut parts: Vec<(f64, Vec<Point3>)> = cuts
        .filter_map(|(curve, entry, exit)| match curve {
            IntersectionCurve::Sampled(points) => {
                let mut part = stretch(points, entry, exit);
                if (turn(&part[1]) - turn(&part[0])).rem_euclid(2.0 * PI) > PI {
                    part.reverse();
                }
                let grazes = [lo, hi]
                    .iter()
                    .any(|rim| part.iter().all(|p| (height(p) - rim).abs() < GRAZE));
                (!grazes).then(|| (turn(&part[0]), part))
            }
            _ => None,
        })
        .collect();
    parts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut line: Vec<Point3> = Vec::new();
    let mut covered = 0.0;
    for (i, (from, part)) in parts.iter().enumerate() {
        let (next_from, next) = &parts[(i + 1) % parts.len()];
        let (end, start) = (part[part.len() - 1], next[0]);
        let own = (turn(&end) - from).rem_euclid(2.0 * PI);
        line.extend(&part[..part.len() - 1]);
        covered += own;
        if (start - end).norm() < SNAP {
            continue;
        }
        let past = 0.05 * (hi - lo);
        let (_, beyond) = [(lo, (lo - past).max(0.5 * lo)), (hi, hi + past)]
            .into_iter()
            .find(|(rim, _)| [end, start].iter().all(|p| (height(p) - rim).abs() < GRAZE))?;
        let gap = (next_from - turn(&end)).rem_euclid(2.0 * PI);
        covered += gap;
        line.push(end);
        let steps = (gap / 0.5).ceil() as usize + 1;
        line.extend((1..steps).map(|k| {
            let u = turn(&end) + gap * k as f64 / steps as f64;
            let out = cone.half_angle.tan() * (u.cos() * x + u.sin() * y);
            cone.apex + beyond * (axis + out)
        }));
    }
    line.push(line[0]);
    // More than one turn: stretches that lie over each other.
    ((covered - 2.0 * PI).abs() < 1e-3).then_some(line)
}

/// Angles between `from` and `to` that keep every chord within [`SAG`] of the
/// section. They come from halving fixed intervals, so they don't depend on
/// how much of the section a face needs.
fn sample(
    at: &impl Fn(f64) -> Point3,
    valid: &impl Fn(f64) -> bool,
    from: f64,
    to: f64,
    depth: u32,
    out: &mut Vec<f64>,
) {
    let mid = 0.5 * (from + to);
    let inside = [from, mid, to].map(valid);
    // The section is one stretch around 0, so its near end tells.
    if depth > 14 || !(inside[0] || inside[2]) {
        return;
    }
    if inside == [true; 3] && to - from < 0.1 {
        let (a, b, p) = (at(from), at(to), at(mid));
        let chord = b - a;
        let along = (p - a).dot(chord) / chord.norm_squared().max(1e-30);
        if (p - (a + along * chord)).norm() <= SAG {
            return;
        }
    }
    sample(at, valid, from, mid, depth + 1, out);
    if inside[1] {
        out.push(mid);
    }
    sample(at, valid, mid, to, depth + 1, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_kernel_geom::{Circle3d, SurfaceKind};
    use vcad_kernel_primitives::{make_cone, make_cube};

    fn face(solid: &BRepSolid, want: impl Fn(FaceId) -> bool) -> FaceId {
        solid.topology.faces.keys().find(|&f| want(f)).unwrap()
    }

    /// The side of a cone, 4 wide at z 0 and 8 at z 10, and the flat face of a
    /// cube with side 20 that faces `-axis`, the cube's corner at the origin.
    fn pair(axis: Vec3) -> ((BRepSolid, FaceId), (BRepSolid, FaceId)) {
        let cone = make_cone(4.0, 8.0, 10.0, 32);
        let side = face(&cone, |f| {
            let s = &cone.geometry.surfaces[cone.topology.faces[f].surface_index];
            s.surface_type() == SurfaceKind::Cone
        });
        let cube = make_cube(20.0, 20.0, 20.0);
        let flat = face(&cube, |f| {
            edges_of(&cube, f)
                .iter()
                .all(|(p, _)| p.to_vec().dot(axis).abs() < 1e-9)
        });
        ((cube, flat), (cone, side))
    }

    #[test]
    fn a_circle_beyond_the_rims_is_no_section() {
        let up = Vec3::new(0.0, 0.0, 1.0);
        let (flat, side) = pair(up);
        let at = |z: f64, r: f64| {
            let circle = Circle3d::with_normal(Point3::new(0.0, 0.0, z), r, up);
            section(
                (&flat.0, flat.1),
                (&side.0, side.1),
                &IntersectionCurve::Circle(circle),
            )
        };
        assert!(at(5.0, 6.0).is_none(), "cuts the cone");
        assert!(at(0.0, 4.0).is_none(), "the rim itself");
        assert!(matches!(at(-1.0, 3.6), Some(IntersectionCurve::Empty)));
        assert!(matches!(at(11.0, 8.4), Some(IntersectionCurve::Empty)));
    }

    #[test]
    fn a_section_has_corners_at_the_rims_and_edges_and_hugs_the_cone() {
        // The plane x = 0 runs through the axis, so move the cone aside.
        let (flat, (mut cone, side)) = pair(Vec3::new(1.0, 0.0, 0.0));
        let by = Vec3::new(-3.0, 5.0, 0.0);
        for v in cone.topology.vertices.values_mut() {
            v.point += by;
        }
        for s in &mut cone.geometry.surfaces {
            *s = s.transform(&vcad_kernel_math::Transform::translation(by.x, by.y, by.z));
        }
        let any = IntersectionCurve::Sampled(Vec::new());
        let Some(IntersectionCurve::Sampled(line)) =
            section((&cone, side), (&flat.0, flat.1), &any)
        else {
            panic!("no section");
        };
        let radius = |z: f64| 4.0 + 0.4 * z;
        let off = |p: &Point3| (p.x + 3.0).hypot(p.y - 5.0) - radius(p.z);
        for p in &line {
            assert!(p.x.abs() < 1e-9 && off(p).abs() < 1e-9, "{p:?}");
        }
        for w in line.windows(2) {
            let mid = w[0] + 0.5 * (w[1] - w[0]);
            assert!(off(&mid).abs() < 1.5 * SAG, "{mid:?}");
        }
        // Rims at z 0 and 10, the cube's edge at y 0.
        let has = |y: f64, z: f64| {
            let at = Point3::new(0.0, y, z);
            line.iter().any(|p| (*p - at).norm() < 1e-6)
        };
        for z in [0.0, 10.0] {
            let half = (radius(z).powi(2) - 9.0).sqrt();
            assert!(has(5.0 - half, z) && has(5.0 + half, z), "rim at {z}");
        }
        let z = (34.0f64.sqrt() - 4.0) / 0.4;
        assert!(has(0.0, z), "edge at {z}");
    }

    /// The flat face x = 0 cuts a round wall whose bottom rim is also the wide
    /// end of a cone, with a line that passes 2 microns beside the rim's point.
    #[test]
    fn a_line_on_a_round_wall_has_a_corner_where_a_cone_begins() {
        let up = Vec3::new(0.0, 0.0, 1.0);
        let (flat, _) = pair(Vec3::new(1.0, 0.0, 0.0));
        let mut round = vcad_kernel_primitives::make_cylinder(5.0, 10.0, 32);
        for v in round.topology.vertices.values_mut() {
            v.point.x += 3.0;
        }
        for s in &mut round.geometry.surfaces {
            *s = s.transform(&vcad_kernel_math::Transform::translation(3.0, 0.0, 0.0));
        }
        let wall = face(&round, |f| {
            surface_of::<CylinderSurface>(&round, f).is_some()
        });
        let line = |round: &BRepSolid| {
            let beside = [-1.0, 1.0, 9.0].map(|z| Point3::new(0.0, 4.000_002, z));
            let line = IntersectionCurve::Sampled(beside.to_vec());
            match corners_at_cones((&flat.0, flat.1), (round, wall), line) {
                IntersectionCurve::Sampled(points) => points,
                _ => panic!("still a line"),
            }
        };
        assert_eq!(line(&round).len(), 3, "no cone, no corner");

        let mut cone = ConeSurface::new(std::f64::consts::FRAC_PI_4);
        cone.apex = Point3::new(3.0, 0.0, -5.0);
        assert_eq!(cone.axis.into_inner(), up);
        round.geometry.add_surface(Box::new(cone));
        let points = line(&round);
        assert_eq!(points.len(), 4);
        let rim = Point3::new(0.0, 4.0, 0.0);
        assert!((points[1] - rim).norm() < 1e-9, "{:?}", points[1]);
    }
}
