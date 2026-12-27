//! Edges too short for other programs to read.
//!
//! Where a plane cuts a cone, or two round walls meet at a corner, a boolean
//! can leave two vertices a few millionths of a millimetre apart. Some STEP
//! readers take the edge between them for a single point and drop the whole
//! face. So the writer joins such vertices first. The solid itself, its mesh
//! and every file without such an edge stay as they are.

use std::borrow::Cow;

use vcad_kernel_math::hash::HashMap;
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::{EdgeId, HalfEdgeId, LoopId, Topology, VertexId};

use crate::reconstruct::{plan_edge_merges, SegEnd};

/// Edges shorter than this (mm) are joined. Well above the 1e-6 mm the file
/// states as its accuracy, well below anything that can be made.
const SHORT: f64 = 1e-4;

/// `solid` without the edges that would be written shorter than [`SHORT`].
pub(crate) fn without_short_edges(solid: &BRepSolid) -> Cow<'_, BRepSolid> {
    let mut solid = Cow::Borrowed(solid);
    // Joining two vertices can let the next edge pass for a line or an arc
    // that is short itself, so look again until nothing changes.
    loop {
        let short = short_edges(&solid);
        if short.is_empty() {
            return solid;
        }
        let mut joined = solid.clone().into_owned();
        let mut at = half_edges_by_origin(&joined.topology);
        let mut changed = false;
        for edge in short {
            changed |= join_ends(&mut joined.topology, &mut at, edge);
        }
        if !changed {
            return solid;
        }
        solid = Cow::Owned(joined);
    }
}

fn is_short(topo: &Topology, a: VertexId, b: VertexId) -> bool {
    a != b && (topo.vertices[a].point - topo.vertices[b].point).norm() < SHORT
}

/// The edges that end up in the file with two ends closer than [`SHORT`].
/// Short chords of a longer line or arc don't: the writer merges those.
fn short_edges(solid: &BRepSolid) -> Vec<EdgeId> {
    let topo = &solid.topology;
    let ends = |e: EdgeId| {
        let he = topo.edges[e].half_edge;
        topo.half_edge_dest_opt(he)
            .map(|to| (topo.half_edges[he].origin, to))
    };
    let candidates: Vec<EdgeId> = topo
        .edges
        .keys()
        .filter(|&e| ends(e).is_some_and(|(a, b)| is_short(topo, a, b)))
        .filter(|&e| both_loops_stay(topo, e))
        .collect();
    if candidates.is_empty() {
        return candidates;
    }
    let plan = plan_edge_merges(solid);
    let short_chain: Vec<bool> = plan
        .chains
        .iter()
        .map(|chain| {
            chain.segments.iter().any(|s| match (s.start, s.end) {
                (SegEnd::Topo(a), SegEnd::Topo(b)) => is_short(topo, a, b),
                _ => false,
            })
        })
        .collect();
    candidates
        .into_iter()
        .filter(|e| plan.edge_chain.get(e).is_none_or(|&c| short_chain[c]))
        .collect()
}

/// Whether the loops on both sides of `edge` still enclose something without it.
fn both_loops_stay(topo: &Topology, edge: EdgeId) -> bool {
    let one = topo.edges[edge].half_edge;
    let long_enough = |he: HalfEdgeId| {
        let l = topo.half_edges[he].loop_id;
        l.is_some_and(|l| topo.loop_len(l) > 3)
    };
    let twin = topo.half_edges[one].twin;
    long_enough(one) && twin.is_some_and(long_enough)
}

fn half_edges_by_origin(topo: &Topology) -> HashMap<VertexId, Vec<HalfEdgeId>> {
    let mut at: HashMap<VertexId, Vec<HalfEdgeId>> = HashMap::default();
    for (id, he) in &topo.half_edges {
        at.entry(he.origin).or_default().push(id);
    }
    at
}

/// Join the two ends of `edge`. Every edge between them goes: an outline that
/// runs in to a point and straight back out has two. Leaves everything as it is
/// and returns false where that would fold a face up.
fn join_ends(
    topo: &mut Topology,
    at: &mut HashMap<VertexId, Vec<HalfEdgeId>>,
    edge: EdgeId,
) -> bool {
    // An earlier join may have taken this edge along, or moved an end away.
    let Some(half_edge) = topo.edges.get(edge).map(|e| e.half_edge) else {
        return false;
    };
    let a = topo.half_edges[half_edge].origin;
    let Some(b) = topo.half_edge_dest_opt(half_edge) else {
        return false;
    };
    if !is_short(topo, a, b) {
        return false;
    }
    let between: Vec<HalfEdgeId> = at[&a]
        .iter()
        .chain(&at[&b])
        .copied()
        .filter(|&he| {
            let to = topo.half_edge_dest_opt(he);
            to == Some(a) || to == Some(b)
        })
        .collect();
    // At least a triangle has to stay of every outline.
    let mut left: HashMap<LoopId, usize> = HashMap::default();
    for &he in &between {
        let Some(l) = topo.half_edges[he].loop_id else {
            return false;
        };
        let n = left.entry(l).or_insert_with(|| topo.loop_len(l));
        if *n <= 3 {
            return false;
        }
        *n -= 1;
    }
    if left.keys().any(|&l| folds_flat(topo, l, &between, (a, b))) {
        return false;
    }
    // A third vertex next to both ends would be left with two edges on one spot.
    let next_to = |v: VertexId| -> Vec<VertexId> {
        at[&v]
            .iter()
            .flat_map(|&he| {
                let h = &topo.half_edges[he];
                let before = h.prev.map(|p| topo.half_edges[p].origin);
                let after = h.next.map(|n| topo.half_edges[n].origin);
                [before, after]
            })
            .flatten()
            .filter(|&v| v != a && v != b)
            .collect()
    };
    let around_a = next_to(a);
    if next_to(b).iter().any(|v| around_a.contains(v)) {
        return false;
    }
    // Keep the corner where more faces meet; the other is then only a point
    // along one of its edges.
    let (keep, drop) = if at[&b].len() > at[&a].len() {
        (b, a)
    } else {
        (a, b)
    };
    for &he in &between {
        let h = topo.half_edges.remove(he).expect("listed at its origin");
        let (Some(prev), Some(next), Some(l)) = (h.prev, h.next, h.loop_id) else {
            unreachable!("in a loop of more than three");
        };
        topo.half_edges[prev].next = Some(next);
        topo.half_edges[next].prev = Some(prev);
        if topo.loops[l].half_edge == he {
            topo.loops[l].half_edge = next;
        }
        if let Some(e) = h.edge {
            topo.edges.remove(e);
        }
    }
    let moved = at.remove(&drop).unwrap_or_default();
    let kept = at.entry(keep).or_default();
    kept.extend(moved);
    kept.retain(|he| !between.contains(he));
    for &he in kept.iter() {
        topo.half_edges[he].origin = keep;
    }
    topo.vertices[keep].half_edge = kept.first().copied();
    topo.vertices.remove(drop);
    true
}

/// Whether outline `l` encloses nothing once the half-edges `gone` are out and
/// `ends` are one point: a strip narrower than [`SHORT`]. Such an outline has
/// at most two points that don't lie on another of its edges.
fn folds_flat(topo: &Topology, l: LoopId, gone: &[HalfEdgeId], ends: (VertexId, VertexId)) -> bool {
    let one = |v: VertexId| if v == ends.1 { ends.0 } else { v };
    let near =
        |v: VertexId, w: VertexId| (topo.vertices[v].point - topo.vertices[w].point).norm() < SHORT;
    let mut points: Vec<VertexId> = Vec::new();
    for he in topo.loop_half_edges(l).filter(|he| !gone.contains(he)) {
        let from = one(topo.half_edges[he].origin);
        if topo.half_edge_dest_opt(he).map(one) == Some(from) {
            // A closed curve encloses something by itself.
            return false;
        }
        // Points on one spot count once: more short edges may follow.
        if points.last().is_none_or(|&last| !near(last, from)) {
            points.push(from);
        }
    }
    while points.len() > 1 && near(points[0], points[points.len() - 1]) {
        points.pop();
    }
    let n = points.len();
    let on_another_edge = |i: usize| {
        (0..n).any(|k| {
            let j = (k + 1) % n;
            if k == i || j == i {
                return false;
            }
            let (p, q) = (
                topo.vertices[points[k]].point,
                topo.vertices[points[j]].point,
            );
            let (along, off) = (q - p, topo.vertices[points[i]].point - p);
            let t = (off.dot(along) / along.dot(along)).clamp(0.0, 1.0);
            (off - along * t).norm() < SHORT
        })
    };
    (0..n).filter(|&i| !on_another_edge(i)).nth(2).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::write_step_to_buffer;
    use vcad_kernel_geom::{GeometryStore, Plane};
    use vcad_kernel_math::Point3;
    use vcad_kernel_topo::{Orientation, ShellType};

    /// A solid with flat faces: its corners, and per face the corners
    /// counter-clockwise from outside.
    fn flat_faced(corners: &[[f64; 3]], faces: &[&[usize]]) -> BRepSolid {
        let mut topo = Topology::new();
        let mut geom = GeometryStore::new();
        let v: Vec<VertexId> = corners
            .iter()
            .map(|c| topo.add_vertex(Point3::new(c[0], c[1], c[2])))
            .collect();
        let mut open: Vec<(usize, usize, HalfEdgeId)> = Vec::new();
        let mut ids = Vec::new();
        for face in faces {
            let at = |i: usize| topo.vertices[v[face[i]]].point;
            let plane = Plane::new(at(0), at(1) - at(0), at(2) - at(0));
            let surface = geom.add_surface(Box::new(plane));
            let hes: Vec<HalfEdgeId> = face.iter().map(|&c| topo.add_half_edge(v[c])).collect();
            for (i, &he) in hes.iter().enumerate() {
                let (from, to) = (face[i], face[(i + 1) % face.len()]);
                match open.iter().position(|&(f, t, _)| (f, t) == (to, from)) {
                    Some(k) => {
                        topo.add_edge(open.remove(k).2, he);
                    }
                    None => open.push((from, to, he)),
                }
            }
            let l = topo.add_loop(&hes);
            ids.push(topo.add_face(l, surface, Orientation::Forward));
        }
        assert!(open.is_empty(), "every edge has two sides");
        let shell = topo.add_shell(ids, ShellType::Outer);
        let solid_id = topo.add_solid(shell);
        BRepSolid {
            topology: topo,
            geometry: geom,
            solid_id,
        }
    }

    /// Corners of a hip roof, 10 by 10 and 5 high, with a ridge this long.
    fn roof_corners(ridge: f64) -> [[f64; 3]; 6] {
        [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
            [5.0 - ridge / 2.0, 5.0, 5.0],
            [5.0 + ridge / 2.0, 5.0, 5.0],
        ]
    }

    fn roof(ridge: f64) -> BRepSolid {
        flat_faced(
            &roof_corners(ridge),
            &[
                &[0, 3, 2, 1],
                &[0, 1, 5, 4],
                &[1, 2, 5],
                &[2, 3, 4, 5],
                &[3, 0, 4],
            ],
        )
    }

    /// A right prism, 10 high, over an outline.
    fn prism(outline: &[[f64; 2]]) -> BRepSolid {
        let n = outline.len();
        let level = |z: f64| outline.iter().map(move |p| [p[0], p[1], z]);
        let corners: Vec<[f64; 3]> = level(0.0).chain(level(10.0)).collect();
        let mut faces: Vec<Vec<usize>> = vec![(0..n).rev().collect(), (n..2 * n).collect()];
        faces.extend((0..n).map(|i| vec![i, (i + 1) % n, n + (i + 1) % n, n + i]));
        let faces: Vec<&[usize]> = faces.iter().map(Vec::as_slice).collect();
        flat_faced(&corners, &faces)
    }

    /// Corners, edges and faces in the written file.
    fn written(solid: &BRepSolid) -> [usize; 3] {
        let file = String::from_utf8(write_step_to_buffer(solid).unwrap()).unwrap();
        ["VERTEX_POINT", "EDGE_CURVE", "ADVANCED_FACE"]
            .map(|what| file.matches(&format!("{what}(")).count())
    }

    /// Every half-edge is linked both ways and sits on corners that exist.
    fn assert_sound(topo: &Topology) {
        for (id, he) in &topo.half_edges {
            assert!(topo.vertices.contains_key(he.origin));
            assert_eq!(topo.half_edges[he.next.unwrap()].prev, Some(id));
            assert_eq!(topo.half_edges[he.prev.unwrap()].next, Some(id));
            assert_eq!(topo.half_edges[he.twin.unwrap()].twin, Some(id));
            let to = topo.half_edges[he.next.unwrap()].origin;
            assert_eq!(topo.half_edges[he.twin.unwrap()].origin, to);
        }
        for (_, l) in &topo.loops {
            assert!(topo.half_edges.contains_key(l.half_edge));
        }
    }

    #[test]
    fn a_short_ridge_becomes_a_point() {
        assert_eq!(written(&roof(5e-3)), [6, 9, 5]);
        assert_eq!(written(&roof(5e-5)), [5, 8, 5]);
        assert_sound(&without_short_edges(&roof(5e-5)).topology);
    }

    #[test]
    fn an_outline_that_runs_out_and_back_loses_both_edges() {
        let solid = flat_faced(
            &roof_corners(5e-5),
            &[
                &[0, 3, 2, 1],
                &[0, 1, 5, 4, 5, 4],
                &[1, 2, 5],
                &[2, 3, 4, 5],
                &[3, 0, 4],
            ],
        );
        let joined = without_short_edges(&solid);
        assert_eq!(joined.topology.edges.len(), 8);
        assert_eq!(joined.topology.vertices.len(), 5);
        assert_sound(&joined.topology);
    }

    #[test]
    fn a_solid_without_short_edges_is_not_touched() {
        assert!(matches!(without_short_edges(&roof(5e-3)), Cow::Borrowed(_)));
    }

    #[test]
    fn a_strip_is_not_folded_flat() {
        // The wall over the short side is 5e-5 wide and 10 high.
        let four = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [10.0 - 5e-5, 10.0],
            [0.0, 10.0],
        ];
        assert!(matches!(
            without_short_edges(&prism(&four)),
            Cow::Borrowed(_)
        ));
        // The same strip with one more corner halfway up a long side.
        let mut five = prism(&four);
        let upright = five
            .topology
            .edges
            .values()
            .map(|e| e.half_edge)
            .find(|&he| {
                let topo = &five.topology;
                let p = topo.vertices[topo.half_edges[he].origin].point;
                let q = topo.vertices[topo.half_edge_dest(he)].point;
                (p - q).norm() > 9.0 && p.x == 10.0 && p.y == 10.0 && q.x == p.x && q.y == p.y
            })
            .unwrap();
        five.topology
            .make_edge_vertex(upright, Point3::new(10.0, 10.0, 5.0));
        assert!(matches!(without_short_edges(&five), Cow::Borrowed(_)));
    }

    #[test]
    fn two_short_edges_in_a_row_both_go() {
        // The ridge runs round a corner: two pieces, 5e-5 each.
        let mut corners = roof_corners(1e-4).to_vec();
        corners[5] = [5.0, 5.0 + 5e-5, 5.0];
        corners.push([5.0, 5.0, 5.0]);
        let solid = flat_faced(
            &corners,
            &[
                &[0, 3, 2, 1],
                &[0, 1, 5, 6, 4],
                &[1, 2, 5],
                &[2, 3, 4, 6, 5],
                &[3, 0, 4],
            ],
        );
        let joined = without_short_edges(&solid);
        assert_eq!(joined.topology.edges.len(), 8);
        assert_eq!(joined.topology.vertices.len(), 5);
        assert_sound(&joined.topology);
    }

    #[test]
    fn a_triangle_keeps_its_three_corners() {
        // One corner of a block cut off 5e-5 away from it.
        let c = 5e-5 / 2f64.sqrt();
        let solid = flat_faced(
            &[
                [c, 0.0, 0.0],
                [0.0, c, 0.0],
                [0.0, 0.0, c],
                [10.0, 0.0, 0.0],
                [0.0, 10.0, 0.0],
                [0.0, 0.0, 10.0],
            ],
            &[
                &[0, 1, 2],
                &[0, 3, 4, 1][..],
                &[1, 4, 5, 2],
                &[2, 5, 3, 0],
                &[3, 5, 4],
            ]
            .map(|f| f),
        );
        assert!(matches!(without_short_edges(&solid), Cow::Borrowed(_)));
    }
}
