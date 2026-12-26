//! Outlines that cross because their arcs were cut into chords.
//!
//! The reader replaces every arc by a few straight pieces. A piece runs
//! inside the arc, by 0.04 mm on a circle of radius 31 cut into 64, so a ring
//! narrower than that has its two outlines run through each other. The face
//! then can't be meshed and the part comes out open. The reader looks for
//! such places here and reads those arcs again in shorter pieces.

use vcad_kernel_geom::Plane;
use vcad_kernel_math::hash::{HashMap, HashSet};
use vcad_kernel_math::predicates::{orient2d, Sign};
use vcad_kernel_math::Point2;
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::EdgeId;

/// One straight piece of an outline.
struct Piece {
    ends: [Point2; 2],
    /// The arc it was cut from, `None` if it is straight in the file too.
    arc: Option<u64>,
}

/// The flat faces whose outlines cross, by their place in the solid, each with
/// the arcs that take part. `arc_of` names the file's edge each piece of a
/// curved edge came from. Crossings between lines that are straight in the
/// file are not counted, shorter pieces can't cure those.
pub(crate) fn crossed_faces(
    solid: &BRepSolid,
    arc_of: &HashMap<EdgeId, u64>,
) -> Vec<(usize, HashSet<u64>)> {
    let topo = &solid.topology;
    let mut found = Vec::new();
    for (place, face) in topo.faces.values().enumerate() {
        let surface = solid.geometry.surfaces[face.surface_index].as_any();
        let Some(plane) = surface.downcast_ref::<Plane>() else {
            continue;
        };
        let mut pieces = Vec::new();
        for &l in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
            for he in topo.loop_half_edges(l) {
                let end = |v| {
                    let d = topo.vertices[v].point - plane.origin;
                    Point2::new(d.dot(plane.x_dir.as_ref()), d.dot(plane.y_dir.as_ref()))
                };
                pieces.push(Piece {
                    ends: [
                        end(topo.half_edges[he].origin),
                        end(topo.half_edge_dest(he)),
                    ],
                    arc: topo.half_edges[he]
                        .edge
                        .and_then(|e| arc_of.get(&e).copied()),
                });
            }
        }
        let pairs = crossing_pairs(&mut pieces);
        if !pairs.is_empty() {
            let arcs = pairs.into_iter().flat_map(|(a, b)| [a, b]).flatten();
            found.push((place, arcs.collect()));
        }
    }
    found
}

/// The arcs of every two pieces that cross, at least one of each pair cut
/// from an arc.
fn crossing_pairs(pieces: &mut [Piece]) -> Vec<(Option<u64>, Option<u64>)> {
    if pieces.iter().all(|p| p.arc.is_none()) {
        return Vec::new();
    }
    let xs = |p: &Piece| (p.ends[0].x.min(p.ends[1].x), p.ends[0].x.max(p.ends[1].x));
    let ys = |p: &Piece| (p.ends[0].y.min(p.ends[1].y), p.ends[0].y.max(p.ends[1].y));
    pieces.sort_by(|a, b| xs(a).0.total_cmp(&xs(b).0));
    let mut pairs = Vec::new();
    for (i, a) in pieces.iter().enumerate() {
        for b in &pieces[i + 1..] {
            if xs(b).0 > xs(a).1 {
                break;
            }
            let apart = ys(b).0 > ys(a).1 || ys(a).0 > ys(b).1;
            if !apart && (a.arc.is_some() || b.arc.is_some()) && cross(a, b) {
                pairs.push((a.arc, b.arc));
            }
        }
    }
    pairs
}

/// Whether two pieces run through each other. Touching doesn't count.
fn cross(a: &Piece, b: &Piece) -> bool {
    let parted = |line: &[Point2; 2], ends: &[Point2; 2]| {
        matches!(
            (
                orient2d(&line[0], &line[1], &ends[0]),
                orient2d(&line[0], &line[1], &ends[1]),
            ),
            (Sign::Positive, Sign::Negative) | (Sign::Negative, Sign::Positive)
        )
    };
    parted(&a.ends, &b.ends) && parted(&b.ends, &a.ends)
}
