//! Countersinks in the mesh of a solid.
//!
//! A flat pattern only has cuts straight through the sheet, so a countersunk
//! hole is drawn as its through hole and the countersink is told beside it.
//! Here the countersinks are found and filled in, and the rest of the solid is
//! unfolded as if they weren't there. The fold check then looks for each of
//! them on the untouched part ([`crate::fold_check`]).
//!
//! Only a round cone that opens to one flat face, and narrows to the hole it is
//! centred on, is a countersink. A straight bore above it, for a head sunk
//! below the face, belongs to it. Anything else stays as it is and is refused.

use crate::cut::round_hole;
use crate::flatten::{boundary_loops, edge_map, plane_axes, Cluster, Tri};
use std::collections::{BTreeMap, BTreeSet};
use vcad_kernel_math::hash::HashMap;
use vcad_kernel_math::{Point2, Point3, Vec3};

/// How exactly corners must lie on the countersink's circles (mm).
const EXACT: f64 = 0.02;

/// A flat face has at least this share of the largest one's area.
const FACE_SHARE: f64 = 0.01;

/// Included angles that a countersink has (degrees), with a little to spare.
const ANGLES: [f64; 2] = [59.0, 131.0];

/// A countersink on one face of the sheet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Countersink {
    /// Middle of its opening, on the face, in the part's coordinates.
    pub at: Point3,
    /// The way that face faces.
    pub normal: Vec3,
    /// Diameter of the through hole (mm).
    pub hole: f64,
    /// Large diameter (mm).
    pub width: f64,
    /// Included angle (radians).
    pub angle: f64,
    /// Depth of the straight bore above the cone, 0 for a flush head (mm).
    pub sunk: f64,
    /// Depth of the cone alone (mm).
    pub cone: f64,
}

impl Countersink {
    /// Depth below the face and distance from the axis.
    pub(crate) fn place(&self, p: Point3) -> (f64, f64) {
        let d = p - self.at;
        let deep = -d.dot(self.normal);
        (deep, (d + self.normal * deep).norm())
    }

    /// How far a point is from the cone or the bore above it.
    pub(crate) fn off(&self, p: Point3) -> f64 {
        let (deep, out) = self.place(p);
        let half = 0.5 * self.angle;
        let below = deep - self.sunk;
        if below < 0.0 {
            return (out - 0.5 * self.width).abs().max(-deep);
        }
        let slope = (out - 0.5 * self.width + below * half.tan()) * half.cos();
        slope.abs().max(below - self.cone)
    }

    /// Area of the cone and the bore above it (mm²).
    pub(crate) fn area(&self) -> f64 {
        let slant = self.cone / (0.5 * self.angle).cos();
        std::f64::consts::PI * (0.5 * (self.width + self.hole) * slant + self.width * self.sunk)
    }
}

/// A countersink and the triangles it is made of.
struct Found {
    sink: Countersink,
    cone: Vec<usize>,
    bore: Vec<usize>,
    /// Edges around the hole at the cone's narrow end.
    hole: BTreeSet<(usize, usize)>,
    /// Corners on the face, around the opening.
    opening: Vec<usize>,
}

/// A part's mesh, and which triangles share an edge.
struct Mesh<'a> {
    verts: &'a [Point3],
    tri: &'a [Tri],
    by_edge: HashMap<(usize, usize), Vec<usize>>,
}

impl Mesh<'_> {
    fn across(&self, a: usize, b: usize) -> &[usize] {
        let key = if a < b { (a, b) } else { (b, a) };
        self.by_edge.get(&key).map_or(&[], Vec::as_slice)
    }

    /// `set` with every triangle that hangs on it by its edges and `belongs`.
    fn grow(&self, set: &[usize], belongs: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut all = set.to_vec();
        let mut seen: BTreeSet<usize> = set.iter().copied().collect();
        let mut next = 0;
        while let Some(&t) = all.get(next) {
            next += 1;
            let v = self.tri[t].v;
            for k in 0..3 {
                for &t in self.across(v[k], v[(k + 1) % 3]) {
                    if !seen.contains(&t) && belongs(t) {
                        seen.insert(t);
                        all.push(t);
                    }
                }
            }
        }
        all
    }
}

/// Read a patch of slopes as a countersink in the face with the normal `n` at
/// the height `d`.
fn read_cone(slopes: &[usize], n: Vec3, d: f64, mesh: &Mesh<'_>) -> Option<Found> {
    let (verts, tri) = (mesh.verts, mesh.tri);
    let origin = verts[tri[slopes[0]].v[0]];
    let (ex, ey) = plane_axes(n);
    let flat = |v: usize| {
        let d = verts[v] - origin;
        Point2::new(d.dot(ex), d.dot(ey))
    };
    let circle = |ring: &[usize]| {
        let ring: Vec<Point2> = ring.iter().map(|&v| flat(v)).collect();
        round_hole(&ring)
    };
    let deep = |v: usize| d - (verts[v] - Point3::origin()).dot(n);

    // The wide end is the highest loop, and round.
    let loops = boundary_loops(tri, slopes);
    let height = |l: &Vec<usize>| l.iter().map(|&v| deep(v)).sum::<f64>() / l.len() as f64;
    let rim = loops
        .iter()
        .min_by(|a, b| height(a).total_cmp(&height(b)))?;
    let (middle, wide) = circle(rim)?;
    let out = |v: usize| (flat(v) - middle).norm();
    let corners: BTreeSet<usize> = slopes.iter().flat_map(|&t| tri[t].v).collect();
    let thin = corners
        .iter()
        .map(|&v| out(v))
        .fold(f64::INFINITY, f64::min);
    if wide - thin < 5.0 * EXACT {
        return None;
    }
    let low: Vec<f64> = corners
        .iter()
        .filter(|&&v| out(v) - thin <= EXACT)
        .map(|&v| deep(v))
        .collect();
    let (top, bottom) = (height(rim), low.iter().sum::<f64>() / low.len() as f64);

    // Above it the face, or a straight bore as wide as the cone.
    let in_face =
        |t: usize| tri[t].n.dot(n) > 0.9 && tri[t].v.iter().all(|&v| deep(v).abs() <= EXACT);
    let on_rim = |t: usize| {
        tri[t].n.dot(n).abs() < 0.02 && tri[t].v.iter().all(|&v| (out(v) - wide).abs() <= EXACT)
    };
    let sunk = top > EXACT;
    let with_bore = match sunk {
        true => mesh.grow(slopes, on_rim),
        false => slopes.to_vec(),
    };
    let bore = with_bore[slopes.len()..].to_vec();

    // A round cone on a hole drawn with corners leaves a ledge around it, a
    // hundredth wide.
    let on_ledge =
        |v: usize| (deep(v) - bottom).abs() <= EXACT && (out(v) - thin).abs() <= 1.5 * EXACT;
    let cone = mesh.grow(slopes, |t| {
        tri[t].n.dot(n) > 0.02 && tri[t].v.iter().all(|&v| on_ledge(v))
    });

    let at = origin + ex * middle.x + ey * middle.y;
    let sink = Countersink {
        at: at + n * below(at, n, d),
        normal: n,
        hole: 0.0,
        width: 2.0 * wide,
        angle: 2.0 * (wide - thin).atan2(bottom - top),
        sunk: if sunk { top } else { 0.0 },
        cone: bottom - top,
    };
    let own = with_bore.iter().flat_map(|&t| tri[t].v);
    let exact = bottom > top
        && (ANGLES[0]..=ANGLES[1]).contains(&sink.angle.to_degrees())
        && own.into_iter().all(|v| sink.off(verts[v]) <= EXACT);
    if !exact {
        return None;
    }

    // Two round ends and nothing else: the opening, in the face, and the hole.
    let ends = |set: &[usize]| <[Vec<usize>; 2]>::try_from(boundary_loops(tri, set)).ok();
    let [a, b] = ends(&cone)?;
    let hole = if a.iter().all(|&v| on_ledge(v)) { a } else { b };
    let (centre, radius) = circle(&hole).filter(|_| hole.iter().all(|&v| on_ledge(v)))?;
    let [a, b] = ends(&with_bore)?;
    let opening = if height(&a) < height(&b) { a } else { b };
    if (centre - middle).norm() > EXACT || circle(&opening).is_none() {
        return None;
    }
    let own: BTreeSet<usize> = cone.iter().chain(&bore).copied().collect();
    let beyond = |ring: &[usize], fine: &dyn Fn(usize) -> bool| {
        (0..ring.len()).all(|i| {
            let two = mesh.across(ring[i], ring[(i + 1) % ring.len()]);
            two.len() == 2 && two.iter().all(|t| own.contains(t) || fine(*t))
        })
    };
    // Below the hole comes its wall, the other face, or that one's countersink.
    if !beyond(&opening, &in_face) || !beyond(&hole, &|t| tri[t].n.dot(n) < 0.02) {
        return None;
    }
    Some(Found {
        sink: Countersink {
            hole: 2.0 * radius,
            ..sink
        },
        cone,
        bore,
        hole: (0..hole.len())
            .map(|i| (hole[i], hole[(i + 1) % hole.len()]))
            .collect(),
        opening,
    })
}

/// Depth of a point below the face with the normal `n` at the height `d`.
fn below(p: Point3, n: Vec3, d: f64) -> f64 {
    d - (p - Point3::origin()).dot(n)
}

/// Find the countersinks of a solid and fill them in: `verts` and `faces` then
/// have the plain through hole in their place.
pub(crate) fn fill_countersinks(
    verts: &mut Vec<Point3>,
    faces: &mut Vec<[usize; 3]>,
    tri: &[Tri],
    clusters: &[Cluster],
) -> Vec<Countersink> {
    let mesh = Mesh {
        verts,
        tri,
        by_edge: edge_map(faces),
    };
    let widest = clusters.iter().map(|c| c.area).fold(0.0, f64::max);
    let mut sides: Vec<(Vec3, f64)> = Vec::new();
    for c in clusters.iter().filter(|c| c.area >= FACE_SHARE * widest) {
        let known = |&(n, d): &(Vec3, f64)| n.dot(c.n) > 1.0 - 1e-6 && (d - c.d).abs() <= EXACT;
        if !sides.iter().any(known) {
            sides.push((c.n, c.d));
        }
    }
    let mut found: Vec<Found> = Vec::new();
    for (n, d) in sides {
        // Narrow triangles of the face itself can be tilted: cuts leave its
        // corners a few thousandths off.
        let slope = |t: usize| {
            (0.4..0.95).contains(&tri[t].n.dot(n))
                && tri[t]
                    .v
                    .iter()
                    .any(|&v| below(verts[v], n, d).abs() > EXACT)
        };
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        for t in (0..tri.len()).filter(|&t| slope(t)) {
            if seen.contains(&t) {
                continue;
            }
            let patch = mesh.grow(&[t], slope);
            seen.extend(&patch);
            found.extend(read_cone(&patch, n, d, &mesh));
        }
    }
    // The same order on every run.
    found.sort_by(|a, b| {
        let key = |f: &Found| [f.sink.at.x, f.sink.at.y, f.sink.at.z, f.sink.normal.z];
        let (a, b) = (key(a), key(b));
        let first = a.iter().zip(&b).map(|(x, y)| x.total_cmp(y));
        first.fold(std::cmp::Ordering::Equal, |o, next| o.then(next))
    });

    let mut gone: BTreeSet<usize> = BTreeSet::new();
    let mut filled = Vec::new();
    for f in &found {
        // Corners of the cone, moved straight up to the face. Those on the rim
        // are there already.
        let mut lifted: BTreeMap<usize, usize> = BTreeMap::new();
        for v in f.cone.iter().flat_map(|&t| tri[t].v) {
            if lifted.contains_key(&v) {
                continue;
            }
            let (deep, _) = f.sink.place(verts[v]);
            let up = verts[v] + f.sink.normal * deep;
            let there = f.opening.iter().find(|&&o| (verts[o] - up).norm() <= EXACT);
            let id = there.copied().unwrap_or_else(|| {
                verts.push(up);
                verts.len() - 1
            });
            lifted.insert(v, id);
        }
        for &t in &f.cone {
            let v = tri[t].v;
            filled.push(v.map(|v| lifted[&v]));
            // The hole's wall goes on up to the face.
            for k in 0..3 {
                let (a, b) = (v[k], v[(k + 1) % 3]);
                if f.hole.contains(&(a, b)) || f.hole.contains(&(b, a)) {
                    filled.push([a, b, lifted[&b]]);
                    filled.push([a, lifted[&b], lifted[&a]]);
                }
            }
        }
        gone.extend(f.cone.iter().chain(&f.bore));
    }
    if !gone.is_empty() {
        let mut t = 0..;
        faces.retain(|_| t.next().is_some_and(|t| !gone.contains(&t)));
        faces.extend(
            filled
                .into_iter()
                .filter(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0]),
        );
    }
    found.into_iter().map(|f| f.sink).collect()
}
