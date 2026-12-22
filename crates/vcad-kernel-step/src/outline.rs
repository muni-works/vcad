//! Which way round a face's outlines run in a written STEP file.
//!
//! ISO 10303-42 fixes it: with `n` the face normal (the surface normal,
//! turned over when `same_sense` is `.F.`) and `t` the direction of travel,
//! `n × t` points into the face. The outer outline is counter-clockwise about
//! `n`, a hole clockwise, and two neighbours use their shared edge in
//! opposite directions.
//!
//! vcad's own loops carry no such promise. Modelling operations wind a
//! `Reversed` face about its *surface* normal, a face read from another
//! program's file about its *face* normal. So the writer measures each loop
//! and sets the bound's `orientation` flag from the result. The reader asks the
//! same question about a file it has read, see [`runs_the_standard_way`].

use std::collections::VecDeque;
use std::f64::consts::PI;

use vcad_kernel_geom::{
    BilinearSurface, ConeSurface, CylinderSurface, SphereSurface, Surface, SurfaceKind,
    TorusSurface,
};
use vcad_kernel_math::hash::HashMap;
use vcad_kernel_math::{Dir3, Point2, Point3, Vec3};

use crate::reader::winding_in_uv;

/// Straight pieces an arc is measured with.
const ARC_STEPS: usize = 16;

/// The course of one written `EDGE_CURVE`, from its start to its end vertex.
pub(crate) struct EdgePath {
    pub start: Point3,
    pub end: Point3,
    /// Centre and normal of a circular edge, which runs counter-clockwise
    /// about the normal. `None` for a straight edge.
    pub arc: Option<(Point3, Dir3)>,
    /// Whether start and end are the same vertex (a full circle).
    pub closed: bool,
}

impl EdgePath {
    /// Points along the edge in the direction of travel, without the last.
    pub(crate) fn points(&self, forward: bool) -> Vec<Point3> {
        let mut points = vec![self.start];
        if let Some((center, normal)) = self.arc {
            let x = self.start - center;
            let y = normal.as_ref().cross(x);
            let to_end = self.end - center;
            let sweep = if self.closed {
                2.0 * PI
            } else {
                to_end.dot(y).atan2(to_end.dot(x)).rem_euclid(2.0 * PI)
            };
            points.extend((1..ARC_STEPS).map(|i| {
                let a = sweep * i as f64 / ARC_STEPS as f64;
                center + x * a.cos() + y * a.sin()
            }));
        }
        points.push(self.end);
        if !forward {
            points.reverse();
        }
        points.pop();
        points
    }
}

/// One outline of a face.
pub(crate) struct Outline<'a> {
    /// `(edge id, travelled from its start to its end)` in loop order.
    pub edges: Vec<(u64, bool)>,
    /// Points along it in the direction of travel.
    pub points: Vec<Point3>,
    pub surface: &'a dyn Surface,
    /// The face's `same_sense`.
    pub same_sense: bool,
    pub is_outer: bool,
}

impl Outline<'_> {
    /// The flag this outline needs, given which way it was found to turn.
    fn flag(&self, about_surface_normal: bool) -> bool {
        (about_surface_normal == self.same_sense) == self.is_outer
    }

    fn is_flat(&self) -> bool {
        match self.surface.surface_type() {
            SurfaceKind::Plane => true,
            SurfaceKind::Bilinear => self
                .surface
                .as_any()
                .downcast_ref::<BilinearSurface>()
                .is_some_and(BilinearSurface::is_planar),
            _ => false,
        }
    }
}

/// The `orientation` flag of every outline's `FACE_BOUND`.
///
/// Flat faces come first, because their outlines can always be measured. From
/// there the answer spreads over shared edges. Only a loop no flat face leads
/// to is measured on its curved surface, where a loop once around the axis
/// has no inside of its own. If that fails too, the loop is taken to run the
/// way modelling operations leave it, about the surface normal.
pub(crate) fn bound_flags(outlines: &[Outline]) -> Vec<bool> {
    let users = users(outlines);
    let mut flags = flags_from_flat_faces(outlines, &users);

    for (i, outline) in outlines.iter().enumerate() {
        if flags[i].is_some() {
            continue;
        }
        if let Some(turn) = turn_on_surface(&outline.points, outline.surface) {
            flags[i] = Some(outline.flag(turn));
            spread(outlines, &users, &mut flags, VecDeque::from([i]));
        }
    }

    outlines
        .iter()
        .zip(flags)
        .map(|(outline, flag)| flag.unwrap_or(outline.same_sense))
        .collect()
}

/// Whether each outline of a file that was read runs the way the standard asks.
///
/// Up to 0.11 vcad wrote every outline of a `.F.` face the other way round.
/// Its other faces were right, so where no flat face leads, the `.T.` ones do.
/// What is left has no neighbour to contradict it.
pub(crate) fn runs_the_standard_way(outlines: &[Outline]) -> Vec<bool> {
    let users = users(outlines);
    let mut flags = flags_from_flat_faces(outlines, &users);
    let mut queue = VecDeque::new();
    for (i, outline) in outlines.iter().enumerate() {
        if flags[i].is_none() && outline.same_sense {
            flags[i] = Some(true);
            queue.push_back(i);
        }
    }
    spread(outlines, &users, &mut flags, queue);
    flags.into_iter().map(|flag| flag.unwrap_or(true)).collect()
}

/// The outlines on each edge, and which way they travel it.
type Users = HashMap<u64, Vec<(usize, bool)>>;

fn users(outlines: &[Outline]) -> Users {
    let mut users = Users::default();
    for (i, outline) in outlines.iter().enumerate() {
        for &(edge, sense) in &outline.edges {
            users.entry(edge).or_default().push((i, sense));
        }
    }
    users
}

/// Measure the flat outlines and settle all that they lead to.
fn flags_from_flat_faces(outlines: &[Outline], users: &Users) -> Vec<Option<bool>> {
    let mut flags: Vec<Option<bool>> = vec![None; outlines.len()];
    let mut queue = VecDeque::new();
    for (i, outline) in outlines.iter().enumerate().filter(|(_, o)| o.is_flat()) {
        let normal = outline.surface.normal(Point2::new(0.0, 0.0));
        if let Some(turn) = turn_in_plane(&outline.points, normal) {
            flags[i] = Some(outline.flag(turn));
            queue.push_back(i);
        }
    }
    spread(outlines, users, &mut flags, queue);
    flags
}

/// Settle the neighbours of the outlines in `queue`, then theirs, so that
/// shared edges are used in opposite directions.
fn spread(
    outlines: &[Outline],
    users: &Users,
    flags: &mut [Option<bool>],
    mut queue: VecDeque<usize>,
) {
    // The other outline on an edge that has exactly two.
    let across = |edge: u64, me: usize| match users[&edge][..] {
        [(a, _), (b, sense)] if a == me && b != me => Some((b, sense)),
        [(b, sense), (a, _)] if a == me && b != me => Some((b, sense)),
        _ => None,
    };
    while let Some(i) = queue.pop_front() {
        for &(edge, _) in &outlines[i].edges {
            let Some((next, _)) = across(edge, i) else {
                continue;
            };
            if flags[next].is_some() {
                continue;
            }
            let votes: i64 = outlines[next]
                .edges
                .iter()
                .filter_map(|&(edge, sense)| {
                    let (other, other_sense) = across(edge, next)?;
                    let other_runs_forward = other_sense == flags[other]?;
                    Some(if sense != other_runs_forward { 1 } else { -1 })
                })
                .sum();
            if votes != 0 {
                flags[next] = Some(votes > 0);
                queue.push_back(next);
            }
        }
    }
}

/// Whether a flat loop runs counter-clockwise about `normal`. `None` if it
/// encloses nothing.
fn turn_in_plane(points: &[Point3], normal: Dir3) -> Option<bool> {
    let first = *points.first()?;
    let (mut area, mut length) = (Vec3::zeros(), 0.0);
    for (i, p) in points.iter().enumerate() {
        let next = points[(i + 1) % points.len()];
        area += (*p - first).cross(next - first);
        length += (next - *p).norm();
    }
    let area = area.dot(normal.as_ref());
    (area.abs() > 1e-9 * length * length).then_some(area > 0.0)
}

/// Whether a loop on a curved surface runs counter-clockwise about the
/// surface normal. `None` if it goes around the axis (or a torus's tube) or
/// encloses nothing.
fn turn_on_surface(points: &[Point3], surface: &dyn Surface) -> Option<bool> {
    let any = surface.as_any();
    // All four have their normal pointing away from the axis (the tube, on a
    // torus), so (angle about the axis, height) is right-handed about it.
    let (origin, axis, ref_dir, tube) = if let Some(s) = any.downcast_ref::<CylinderSurface>() {
        (s.center, s.axis, s.ref_dir, None)
    } else if let Some(s) = any.downcast_ref::<ConeSurface>() {
        (s.apex, s.axis, s.ref_dir, None)
    } else if let Some(s) = any.downcast_ref::<SphereSurface>() {
        (s.center, s.axis, s.ref_dir, None)
    } else if let Some(s) = any.downcast_ref::<TorusSurface>() {
        (s.center, s.axis, s.ref_dir, Some(s.major_radius))
    } else {
        return winding_in_uv(points.to_vec(), surface).map(|area| area > 0.0);
    };
    let (axis, x) = (*axis.as_ref(), *ref_dir.as_ref());
    let y = axis.cross(x);
    let size = points
        .iter()
        .map(|p| (*p - origin).norm())
        .fold(0.0, f64::max);

    // (angle, height or tube angle); a pole or an apex has no angle.
    let uv: Vec<(Option<f64>, f64)> = points
        .iter()
        .map(|p| {
            let d = *p - origin;
            let (along, out) = (d.dot(axis), d.dot(x).hypot(d.dot(y)));
            let angle = (out > 1e-7 * size).then(|| d.dot(y).atan2(d.dot(x)));
            (angle, tube.map_or(along, |r| along.atan2(out - r)))
        })
        .collect();
    let start = uv.iter().position(|(angle, _)| angle.is_some())?;
    let short_way = |from: f64, to: f64| (to - from + PI).rem_euclid(2.0 * PI) - PI;

    let (mut u, mut v) = (uv[start].0?, uv[start].1);
    let (u0, v0) = (u, v);
    let (mut area, mut height) = (0.0, 0.0_f64);
    let mut pole = None;
    for k in 1..=uv.len() {
        let (angle, along) = uv[(start + k) % uv.len()];
        let du = angle.map_or(0.0, |a| short_way(u, a));
        if du.abs() > PI - 1e-6 {
            return None; // straight across a pole: either way is as short
        }
        // Leaving a pole, the turn happens there and not on the way down.
        let turn_height = if uv[(start + k - 1) % uv.len()].0.is_none() {
            v
        } else {
            f64::NAN
        };
        let next_v = if tube.is_some() {
            v + short_way(v, along)
        } else {
            along
        };
        let mean = if turn_height.is_nan() {
            0.5 * (v + next_v)
        } else {
            turn_height
        };
        area -= du * (mean - v0);
        height = height.max((next_v - v0).abs());
        if angle.is_none() {
            pole = Some(next_v);
        }
        u += du;
        v = next_v;
    }
    // Once around the axis and back through a pole: the pole takes the turn.
    if let Some(at) = pole.filter(|_| (u - u0).abs() > 1.0) {
        area -= (u0 - u) * (at - v0);
        u = u0;
    }
    if (u - u0).abs() > 1.0 || (v - v0).abs() > 1e-6 * height.max(1e-300) {
        return None;
    }
    (area.abs() > 1e-9 * height).then_some(area > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A patch `u` by `v` wide on `surface`, counter-clockwise about its
    /// normal, with points close enough together to follow the curve.
    fn patch(surface: &dyn Surface, u: (f64, f64), v: (f64, f64)) -> Vec<Point3> {
        let corners = [(u.0, v.0), (u.1, v.0), (u.1, v.1), (u.0, v.1)];
        let mut points = Vec::new();
        for (i, a) in corners.iter().enumerate() {
            let b = corners[(i + 1) % 4];
            points.extend((0..24).map(|k| {
                let t = k as f64 / 24.0;
                surface.evaluate(Point2::new(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
            }));
        }
        points
    }

    #[test]
    fn a_patch_turns_about_the_surface_normal() {
        let full = 2.0 * PI;
        let cases: Vec<(&str, Box<dyn Surface>, (f64, f64), (f64, f64))> = vec![
            (
                "cylinder",
                Box::new(CylinderSurface::new(5.0)),
                (0.3, 1.2),
                (1.0, 4.0),
            ),
            (
                "cylinder over the seam",
                Box::new(CylinderSurface::new(5.0)),
                (5.9, 7.0),
                (1.0, 4.0),
            ),
            (
                "whole cylinder",
                Box::new(CylinderSurface::new(5.0)),
                (0.0, full),
                (1.0, 4.0),
            ),
            (
                "cone",
                Box::new(ConeSurface::new(0.4)),
                (0.3, 1.2),
                (1.0, 4.0),
            ),
            (
                "cone to its tip",
                Box::new(ConeSurface::new(0.4)),
                (0.0, full),
                (0.0, 4.0),
            ),
            (
                "sphere",
                Box::new(SphereSurface::new(5.0)),
                (0.3, 1.2),
                (-0.5, 0.7),
            ),
            (
                "sphere to a pole",
                Box::new(SphereSurface::new(5.0)),
                (0.3, 1.2),
                (0.2, PI / 2.0),
            ),
            (
                "torus outside",
                Box::new(TorusSurface::new(9.0, 2.0)),
                (0.3, 1.2),
                (-0.5, 0.7),
            ),
            (
                "torus inside",
                Box::new(TorusSurface::new(9.0, 2.0)),
                (0.3, 1.2),
                (2.5, 3.9),
            ),
            (
                "whole torus",
                Box::new(TorusSurface::new(9.0, 2.0)),
                (0.0, full),
                (0.0, full),
            ),
        ];
        for (what, surface, u, v) in cases {
            let mut points = patch(surface.as_ref(), u, v);
            assert_eq!(
                turn_on_surface(&points, surface.as_ref()),
                Some(true),
                "{what}"
            );
            points.reverse();
            assert_eq!(
                turn_on_surface(&points, surface.as_ref()),
                Some(false),
                "{what}"
            );
        }
    }

    /// Its outline runs up the seam and back down the same way.
    #[test]
    fn a_whole_sphere_has_no_turn_to_measure() {
        let surface = SphereSurface::new(5.0);
        let points = patch(&surface, (0.0, 2.0 * PI), (-PI / 2.0, PI / 2.0));
        assert_eq!(turn_on_surface(&points, &surface), None);
    }

    #[test]
    fn a_loop_around_the_axis_has_no_side_of_its_own() {
        let surface = CylinderSurface::new(5.0);
        let ring: Vec<Point3> = (0..40)
            .map(|i| surface.evaluate(Point2::new(PI * i as f64 / 20.0, 3.0)))
            .collect();
        assert_eq!(turn_on_surface(&ring, &surface), None);
        let up = Dir3::new_normalize(Vec3::z());
        assert_eq!(turn_in_plane(&ring, up), Some(true));
    }

    #[test]
    fn arcs_are_followed_the_right_way() {
        let point = |x: f64, y: f64| Point3::new(x, y, 0.0);
        let up = Dir3::new_normalize(Vec3::z());
        let arc = |end: Point3, closed: bool| EdgePath {
            start: point(1.0, 0.0),
            end,
            arc: Some((point(0.0, 0.0), up)),
            closed,
        };
        // Three quarters of a circle, not the short way back.
        let long = arc(point(0.0, -1.0), false).points(true);
        assert!((long[ARC_STEPS / 2] - point(-0.5_f64.sqrt(), 0.5_f64.sqrt())).norm() < 1e-9);
        let circle = arc(point(1.0, 0.0), true);
        assert_eq!(turn_in_plane(&circle.points(true), up), Some(true));
        assert_eq!(turn_in_plane(&circle.points(false), up), Some(false));
    }
}
