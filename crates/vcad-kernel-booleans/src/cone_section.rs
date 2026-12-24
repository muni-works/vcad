//! Where a plane cuts through the side of a cone.
//!
//! The section of the two infinite surfaces is a conic, and the marching
//! sampler in [`crate::ssi`] only strews points along it. A split needs more:
//! one polyline that both faces cut along, with a vertex exactly where the
//! section meets the cone's rims and the flat face's edges, because the faces
//! next door have a vertex there too.

use std::f64::consts::PI;

use vcad_kernel_geom::{ConeSurface, Plane};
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
/// the conical face does not reach comes back empty: it belongs to the cone's
/// extension and would only cut the flat face to pieces.
pub(crate) fn section(
    a: (&BRepSolid, FaceId),
    b: (&BRepSolid, FaceId),
    curve: &IntersectionCurve,
) -> Option<IntersectionCurve> {
    if !matches!(
        curve,
        IntersectionCurve::Circle(_) | IntersectionCurve::Sampled(_)
    ) {
        return None;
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

    // At angle u the section lies at the height d / (n·axis + tan·n·radial(u)).
    let n = plane.normal_dir.into_inner();
    let d = (plane.origin - cone.apex).dot(n);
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
    let round_faces: Vec<Vec<(Point3, Point3)>> = round
        .0
        .topology
        .faces
        .keys()
        .filter(|&f| {
            surface_of::<ConeSurface>(round.0, f).is_some_and(|c| {
                (c.apex - cone.apex).norm() < SAME
                    && (c.axis.into_inner() - axis).norm() < 1e-9
                    && (c.half_angle - cone.half_angle).abs() < 1e-9
            })
        })
        .map(|f| edges_of(round.0, f))
        .collect();
    // Past the rim, and past the flat face: a cut has to reach its edge.
    let far = flat_edges.iter().map(|(p, _)| height(p)).fold(hi, f64::max);
    let top = far + 0.05 * (hi - lo);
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
    let mut stops = Vec::new();
    for edges in &round_faces {
        let (lo, hi) = extent(edges);
        for rim in [lo, hi].into_iter().filter(|h| *h > SAME) {
            let k = reach(rim);
            if k.abs() < 1.0 {
                stops.extend([-k.acos(), k.acos()]);
            }
        }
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
    // Where the flat face's edges run through the cone.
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
            if t < -slack || t > 1.0 + slack || hit.dot(axis) <= SAME {
                continue;
            }
            stops.push(turn_of(hit));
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
}
