//! Flat faces of two solids lying in one plane.
//!
//! Which copy of a flush face stays depends on how much of it the other solid
//! covers. The other solid's side of it may be in several pieces, cut in other
//! places than this one's, so one face against one face doesn't tell.

use vcad_kernel_geom::Plane;
use vcad_kernel_math::hash::HashMap;
use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::{FaceId, Orientation};

/// Most edges to compare. Past it the answer isn't worth its time.
const MAX_EDGES: usize = 1500;

/// Widest slit (mm) between two outlines along one arc.
const SLIT: f64 = 2e-3;

type Edge = ([f64; 2], [f64; 2]);

/// A flat face seen from outside, as the edges of all its loops.
struct Flat {
    origin: Point3,
    normal: Vec3,
    edges: Vec<(Point3, Point3)>,
}

/// `None` for a face that isn't flat, or has a full circle for an outline.
fn flat(solid: &BRepSolid, id: FaceId) -> Option<Flat> {
    let topo = &solid.topology;
    let face = &topo.faces[id];
    let plane = solid.geometry.surfaces[face.surface_index]
        .as_any()
        .downcast_ref::<Plane>()?;
    let mut edges = Vec::new();
    for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
        let before = edges.len();
        edges.extend(topo.loop_half_edges(lp).map(|he| {
            (
                topo.vertices[topo.half_edges[he].origin].point,
                topo.vertices[topo.half_edge_dest(he)].point,
            )
        }));
        if edges.len() < before + 3 {
            return None;
        }
    }
    let normal = *plane.normal_dir.as_ref();
    Some(Flat {
        origin: edges[0].0,
        normal: match face.orientation {
            Orientation::Forward => normal,
            Orientation::Reversed => -normal,
        },
        edges,
    })
}

impl Flat {
    /// The other one lies in this one's plane: `Some(true)` facing the same way.
    fn flush_with(&self, other: &Flat) -> Option<bool> {
        let dot = self.normal.dot(other.normal);
        let level = |p: &Point3| (*p - self.origin).dot(self.normal).abs() < 1e-6;
        (dot.abs() > 1.0 - 1e-4 && other.edges.iter().all(|(p, _)| level(p))).then_some(dot > 0.0)
    }

    /// Two directions in the plane, askew so that few edges run along either.
    fn axes(&self) -> (Vec3, Vec3) {
        let n = self.normal;
        let askew = Vec3::new(0.3713, 0.5571, 0.7429);
        let u = askew - n * askew.dot(n);
        let u = if u.norm() > 0.1 {
            u.normalize()
        } else {
            n.cross(Vec3::new(1.0, 0.0, 0.0)).normalize()
        };
        (u, n.cross(u))
    }
}

/// The flat faces of a solid.
pub(crate) struct Flats(HashMap<FaceId, Flat>);

impl Flats {
    pub(crate) fn of(solid: &BRepSolid) -> Self {
        let faces = solid.topology.faces.keys();
        Self(
            faces
                .filter_map(|id| Some((id, flat(solid, id)?)))
                .collect(),
        )
    }

    /// The faces flush with `own` and sharing area with it.
    fn overlapping(&self, own: &Flat, same: bool) -> Option<Vec<&Flat>> {
        let mut flush = self
            .0
            .values()
            .filter(|theirs| own.flush_with(theirs) == Some(same))
            .peekable();
        flush.peek()?;
        let axes = own.axes();
        let mine = project(own, own, axes);
        let bounds = extent(&mine);
        let mut found = Vec::new();
        for theirs in flush {
            let edges = project(own, theirs, axes);
            let (a, b) = (bounds, extent(&edges));
            if (0..2).any(|k| a.0[k] >= b.1[k] || b.0[k] >= a.1[k]) {
                continue;
            }
            if mine.len() + edges.len() > MAX_EDGES {
                return None;
            }
            if shared_area(&mine, &edges) > slits(&mine).min(slits(&edges)).max(1e-6) {
                found.push(theirs);
            }
        }
        (!found.is_empty()).then_some(found)
    }
}

/// How a face lies against the flush faces of the other solid.
pub(crate) struct Cover {
    /// They face the same way.
    pub same: bool,
    /// One of them reaches past everything flush on this side.
    pub reaches_past: bool,
}

/// Do the flush faces of `theirs`, all together, cover the whole of `face`?
pub(crate) fn covered(ours: &Flats, face: FaceId, theirs: &Flats) -> Option<Cover> {
    let own = ours.0.get(&face)?;
    [true, false].into_iter().find_map(|same| {
        let over = theirs.overlapping(own, same)?;
        if !covers(own, &over) {
            return None;
        }
        // Seen from there, this side faces the same way or the opposite.
        let reaches_past = over.iter().any(|t| {
            ours.overlapping(t, same)
                .is_none_or(|back| !covers(t, &back))
        });

        Some(Cover { same, reaches_past })
    })
}

/// Do the flush faces of `ours` cover the whole of `face` on the other side?
pub(crate) fn covered_from(theirs: &Flats, face: FaceId, ours: &Flats) -> bool {
    theirs
        .0
        .get(&face)
        .and_then(|own| Some(covers(own, &ours.overlapping(own, true)?)))
        .unwrap_or(false)
}

/// The outlines of the flush faces covering a part of `face` and no more than
/// that, and whether they face the same way.
pub(crate) fn partly_covered(
    ours: &Flats,
    face: FaceId,
    theirs: &Flats,
) -> Option<(bool, Vec<(Point3, Point3)>)> {
    let own = ours.0.get(&face)?;
    [true, false].into_iter().find_map(|same| {
        let over = theirs.overlapping(own, same)?;
        let part = share(own, &over);
        (1e-3..1.0 - 1e-3).contains(&part).then(|| {
            let edges = over.iter().flat_map(|t| t.edges.iter().copied());
            (same, edges.collect())
        })
    })
}

/// Two sides can follow a common arc with chords of different length, which
/// leaves slits of up to [`SLIT`] between them. On a small face they add up to
/// more than a rounding error.
fn covers(own: &Flat, theirs: &[&Flat]) -> bool {
    let edges = project(own, own, own.axes());
    let slits = slits(&edges) / shared_area(&edges, &edges).max(1e-9);
    (share(own, theirs) - 1.0).abs() < slits.max(1e-3)
}

/// The most area slits all around an outline can come to, though never much
/// of the face.
fn slits(edges: &[Edge]) -> f64 {
    let around: f64 = edges
        .iter()
        .map(|(p, q)| (q[0] - p[0]).hypot(q[1] - p[1]))
        .sum();
    (SLIT * around).min(0.05 * shared_area(edges, edges))
}

/// How much of a face the others cover, 1 being all of it.
fn share(own: &Flat, theirs: &[&Flat]) -> f64 {
    let axes = own.axes();
    let mine = project(own, own, axes);
    let shared: f64 = theirs
        .iter()
        .map(|t| shared_area(&mine, &project(own, t, axes)))
        .sum();
    shared / shared_area(&mine, &mine).max(1e-9)
}

fn project(plane: &Flat, face: &Flat, (u, v): (Vec3, Vec3)) -> Vec<Edge> {
    let flat = |p: &Point3| {
        let d = *p - plane.origin;
        [d.dot(u), d.dot(v)]
    };
    face.edges.iter().map(|(p, q)| (flat(p), flat(q))).collect()
}

fn extent(edges: &[Edge]) -> ([f64; 2], [f64; 2]) {
    let mut out = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for (p, _) in edges {
        out.0 = [out.0[0].min(p[0]), out.0[1].min(p[1])];
        out.1 = [out.1[0].max(p[0]), out.1[1].max(p[1])];
    }
    out
}

/// The area two outlines, holes included, have in common.
///
/// Cut into strips at every corner and every crossing. Within a strip no two
/// edges meet, so the length shared half way across is its mean.
fn shared_area(a: &[Edge], b: &[Edge]) -> f64 {
    let (ea, eb) = (extent(a), extent(b));
    let (from, to) = (ea.0[0].max(eb.0[0]), ea.1[0].min(eb.1[0]));
    if from >= to {
        return 0.0;
    }
    let between = |edges: &[Edge]| -> Vec<Edge> {
        let near = |(p, q): &&Edge| p[0].max(q[0]) >= from && p[0].min(q[0]) <= to;
        let mut edges: Vec<Edge> = edges.iter().filter(near).copied().collect();
        edges.sort_by(|e, f| e.0[0].min(e.1[0]).total_cmp(&f.0[0].min(f.1[0])));
        edges
    };
    let (a, b) = (&between(a), &between(b));
    let mut cuts: Vec<f64> = a.iter().chain(b).map(|(p, _)| p[0]).collect();
    for (p, q) in a {
        let (left, right) = (p[0].min(q[0]), p[0].max(q[0]));
        for (r, s) in b {
            if r[0].min(s[0]) > right + 1e-9 {
                break;
            }
            if r[0].max(s[0]) < left - 1e-9 {
                continue;
            }
            let (d, e) = ([q[0] - p[0], q[1] - p[1]], [s[0] - r[0], s[1] - r[1]]);
            let det = d[0] * e[1] - d[1] * e[0];
            if det.abs() < 1e-15 {
                continue;
            }
            let t = ((r[0] - p[0]) * e[1] - (r[1] - p[1]) * e[0]) / det;
            let k = ((r[0] - p[0]) * d[1] - (r[1] - p[1]) * d[0]) / det;
            if (0.0..=1.0).contains(&t) && (-1e-9..=1.0 + 1e-9).contains(&k) {
                cuts.push(p[0] + t * d[0]);
            }
        }
    }
    cuts.retain(|x| (from..=to).contains(x));
    cuts.extend([from, to]);
    cuts.sort_by(f64::total_cmp);
    // The strips go from left to right, so an edge comes in once and goes once.
    let spans = |(waiting, open): &mut (&[Edge], Vec<Edge>), x: f64| {
        let come = waiting.partition_point(|(p, q)| p[0].min(q[0]) < x);
        open.extend(&waiting[..come]);
        *waiting = &waiting[come..];
        open.retain(|(p, q)| p[0].max(q[0]) >= x);
        let mut at: Vec<f64> = open
            .iter()
            .filter(|(p, q)| (p[0] < x) != (q[0] < x))
            .map(|(p, q)| p[1] + (q[1] - p[1]) * (x - p[0]) / (q[0] - p[0]))
            .collect();
        at.sort_by(f64::total_cmp);
        at
    };
    let (mut in_a, mut in_b) = ((&a[..], Vec::new()), (&b[..], Vec::new()));
    cuts.windows(2)
        .filter(|w| w[1] - w[0] > 1e-12)
        .map(|w| {
            let x = 0.5 * (w[0] + w[1]);
            let (ya, yb) = (spans(&mut in_a, x), spans(&mut in_b, x));
            let shared: f64 = ya
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| {
                    yb.as_chunks::<2>()
                        .0
                        .iter()
                        .map(move |q| p[1].min(q[1]) - p[0].max(q[0]))
                })
                .filter(|len| *len > 0.0)
                .sum();
            shared * (w[1] - w[0])
        })
        .sum()
}
