//! Post-boolean topology repair utilities.
//!
//! Repairs are conservative and operate on topology only. The goal is to
//! heal small gaps and inconsistencies caused by tolerance issues:
//! - collapse zero-length half-edges
//! - remove local A-B-A spikes in loops
//! - pair orphan half-edges into edges when endpoints match

use vcad_kernel_math::hash::HashMap;

use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_topo::{FaceId, HalfEdgeId, LoopId, Topology};

/// Repair common topology issues in-place.
pub fn repair_topology(topo: &mut Topology, tolerance: f64) {
    repair_topology_impl(topo, tolerance, true)
}

/// Repair without the coarse seam-snap round. Used before classification,
/// where the split solids are almost entirely unpaired — the coarse round's
/// unpaired-only guard is vacuous there and snapping through the vertices
/// of tangent-but-distinct features fuses them.
pub fn repair_topology_fine(topo: &mut Topology, tolerance: f64) {
    repair_topology_impl(topo, tolerance, false)
}

fn repair_topology_impl(topo: &mut Topology, tolerance: f64, coarse: bool) {
    collapse_degenerate_half_edges(topo, tolerance);
    cleanup_loop_spikes(topo, tolerance);
    collapse_degenerate_half_edges(topo, tolerance);
    split_edges_at_interior_vertices(topo, tolerance);
    // An outline that runs along a line and part of the way back only shows
    // as a spike once the longer leg is split at the point it turns back to.
    // Left in, its two halves pair with each other and the edge has two more
    // users than it should.
    cleanup_loop_spikes(topo, tolerance);
    collapse_degenerate_half_edges(topo, tolerance);
    pair_half_edges(topo, tolerance);
    // Coarse split-only round: split-curve discretization can leave one
    // face's seam vertex up to chord-sag off its neighbor's edge (a
    // line×polyline crossing on the cap vs the line×circle point on the
    // wall). Snapping the edge THROUGH the existing vertex (splitting at
    // it) makes both loops share the vertex, so the pieces pair by id.
    // Only still-unpaired half-edges are touched; the distortion is
    // bounded by the tolerance, i.e. tessellation-error scale.
    const SEAM_SNAP_TOL: f64 = 1.5e-3;
    // Vertex WELDING eats features at the weld radius, unlike edge splits
    // (which distort by at most the vertex-to-edge distance). Keep it just
    // above the grazing chord-vs-circle offset at SAG=1e-3 grids.
    const SEAM_WELD_TOL: f64 = 1.5e-3;
    if coarse && tolerance < SEAM_SNAP_TOL && std::env::var("VCAD_NO_WELD").is_err() {
        split_edges_at_interior_vertices_boundary(topo, SEAM_SNAP_TOL);
        pair_half_edges(topo, tolerance);
        // Endpoint-vs-endpoint mismatches (e.g. the wall splitter's exact
        // line×circle corner vs the cap splitter's line×chord crossing)
        // can't be fixed by splitting — weld nearby vertices, but ONLY
        // those on still-unpaired (boundary) half-edges, so interior
        // geometry is never disturbed.
        if std::env::var("VCAD_NO_WELD2").is_err() {
            weld_boundary_vertices(topo, SEAM_WELD_TOL);
        }
        collapse_degenerate_half_edges(topo, tolerance);
        cleanup_loop_spikes(topo, tolerance);
        split_edges_at_interior_vertices(topo, tolerance);
        pair_half_edges(topo, tolerance);
    }
}

/// Weld vertices of unpaired half-edges that lie within `tolerance` of each
/// other: all references are rewritten to one survivor per cluster.
fn weld_boundary_vertices(topo: &mut Topology, tolerance: f64) {
    use vcad_kernel_topo::VertexId;
    // Vertices on unpaired loop half-edges (either endpoint).
    let mut boundary: Vec<(VertexId, Point3)> = Vec::new();
    {
        let mut seen = vcad_kernel_math::hash::HashSet::default();
        for (he_id, he) in &topo.half_edges {
            if he.twin.is_some() || he.loop_id.is_none() {
                continue;
            }
            let dest = topo.half_edge_dest(he_id);
            for v in [he.origin, dest] {
                if seen.insert(v) {
                    boundary.push((v, topo.vertices[v].point));
                }
            }
        }
    }
    let mut merge_map: HashMap<VertexId, VertexId> = HashMap::default();
    for i in 0..boundary.len() {
        if merge_map.contains_key(&boundary[i].0) {
            continue;
        }
        for j in (i + 1)..boundary.len() {
            if merge_map.contains_key(&boundary[j].0) {
                continue;
            }
            if are_close(&boundary[i].1, &boundary[j].1, tolerance) {
                merge_map.insert(boundary[j].0, boundary[i].0);
            }
        }
    }
    if merge_map.is_empty() {
        return;
    }
    let he_ids: Vec<_> = topo.half_edges.keys().collect();
    for he_id in he_ids {
        let origin = topo.half_edges[he_id].origin;
        if let Some(&target) = merge_map.get(&origin) {
            topo.half_edges[he_id].origin = target;
        }
    }
    // Sorted, not `merge_map` order: a slotmap recycles freed slots LIFO,
    // so the removal order decides the keys later vertices receive — and
    // `HashMap` order is seeded per process. See the same fix (and the
    // measured stator numbers) in `sew::merge_nearby_vertices`.
    let mut merged: Vec<_> = merge_map.keys().copied().collect();
    merged.sort_unstable();
    for v_id in merged {
        topo.vertices.remove(v_id);
    }
}

/// Make loops conforming: split unpaired half-edges at existing vertices
/// that lie in their interior.
///
/// Trimming splits one operand's face boundary at intersection points, but
/// the neighboring face that shares the untrimmed edge keeps it whole — a
/// T-junction. The whole edge can never pair with the two halves, so the
/// sewn shell reports open edges, tessellation inherits seam cracks, and
/// downstream booleans on the result degrade or blow up. Splitting the
/// whole edge at the interior vertex (reusing the existing `VertexId`, so
/// `pair_half_edges` can pair the pieces by id) restores a conforming,
/// closed shell.
fn split_edges_at_interior_vertices(topo: &mut Topology, tolerance: f64) {
    split_edges_at_interior_vertices_impl(topo, tolerance, false)
}

/// Like `split_edges_at_interior_vertices`, but only considers vertices
/// that touch an unpaired half-edge (see `boundary_only` below).
fn split_edges_at_interior_vertices_boundary(topo: &mut Topology, tolerance: f64) {
    split_edges_at_interior_vertices_impl(topo, tolerance, true)
}

fn split_edges_at_interior_vertices_impl(topo: &mut Topology, tolerance: f64, boundary_only: bool) {
    // Snapshot loop vertices (id + position). Only vertices that appear in
    // loops matter; isolated vertices can't be a neighbor's endpoint. In
    // `boundary_only` mode (the coarse seam-snap round) only vertices that
    // touch an UNPAIRED half-edge qualify: a genuine crack is open on BOTH
    // sides, whereas the vertices of an already-paired boundary that merely
    // passes nearby (a face tangent to a cylinder wall) must not attract
    // splits — snapping through them fuses distinct features.
    let mut verts: Vec<(vcad_kernel_topo::VertexId, Point3)> = Vec::new();
    {
        let mut boundary_verts = vcad_kernel_math::hash::HashSet::default();
        if boundary_only {
            for (he_id, he) in &topo.half_edges {
                if he.loop_id.is_some() && he.twin.is_none() {
                    boundary_verts.insert(he.origin);
                    boundary_verts.insert(topo.half_edge_dest(he_id));
                }
            }
        }
        let mut seen = vcad_kernel_math::hash::HashSet::default();
        for (_, he) in &topo.half_edges {
            if he.loop_id.is_none() {
                continue;
            }
            if boundary_only && !boundary_verts.contains(&he.origin) {
                continue;
            }
            if seen.insert(he.origin) {
                verts.push((he.origin, topo.vertices[he.origin].point));
            }
        }
    }

    // Spatial prefilter. The hit test below accepts a vertex only when it
    // lies within `tolerance` of a point ON the segment, so every hit sits
    // inside the segment's AABB grown by `tolerance` — yet the scan below
    // walked ALL of `verts` for every half-edge, i.e. O(E·V). That is the
    // single dominant cost of a boolean once a solid carries a few dozen
    // features (a 30-hole plate spent half its wall clock right here), and
    // it is what makes a chain of cuts against one growing subject cost
    // quadratically more than one batched cut.
    //
    // Sorting the vertex INDICES by x lets each segment binary-search its
    // own x-slab; re-sorting the surviving candidates by index restores
    // their original `verts` order, so the hit list — and hence the emitted
    // half-edge chain — is identical to what the linear scan produced.
    let mut by_x: Vec<u32> = (0..verts.len() as u32).collect();
    by_x.sort_by(|&i, &j| {
        verts[i as usize]
            .1
            .x
            .partial_cmp(&verts[j as usize].1.x)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let xs: Vec<f64> = by_x.iter().map(|&i| verts[i as usize].1.x).collect();

    let he_ids: Vec<_> = topo.half_edges.keys().collect();
    let mut cand: Vec<u32> = Vec::new();
    for he_id in he_ids {
        // Only unpaired half-edges: a paired edge already conforms with its
        // twin, and splitting it would need a synchronized twin split.
        if topo.half_edges[he_id].twin.is_some() || topo.half_edges[he_id].loop_id.is_none() {
            continue;
        }
        let next = match topo.half_edges[he_id].next {
            Some(n) => n,
            None => continue,
        };
        if next == he_id {
            continue; // single-edge loop (closed curve)
        }
        let v0 = topo.half_edges[he_id].origin;
        let v1 = topo.half_edges[next].origin;
        let a = topo.vertices[v0].point;
        let b = topo.vertices[v1].point;
        let ab = b - a;
        let len2 = ab.dot(ab);
        if len2 <= tolerance * tolerance {
            continue;
        }
        let len = len2.sqrt();

        // Candidates: vertices in the segment's tolerance-grown AABB.
        let (lo, hi) = (
            Point3::new(
                a.x.min(b.x) - tolerance,
                a.y.min(b.y) - tolerance,
                a.z.min(b.z) - tolerance,
            ),
            Point3::new(
                a.x.max(b.x) + tolerance,
                a.y.max(b.y) + tolerance,
                a.z.max(b.z) + tolerance,
            ),
        );
        let slab_start = xs.partition_point(|&x| x < lo.x);
        let slab_end = xs.partition_point(|&x| x <= hi.x);
        cand.clear();
        cand.extend(by_x[slab_start..slab_end].iter().copied().filter(|&i| {
            let p = verts[i as usize].1;
            p.y >= lo.y && p.y <= hi.y && p.z >= lo.z && p.z <= hi.z
        }));
        cand.sort_unstable();

        // Interior vertices within `tolerance` of segment ab, ordered by t.
        let mut hits: Vec<(f64, vcad_kernel_topo::VertexId)> = Vec::new();
        for &(vid, p) in cand.iter().map(|&i| &verts[i as usize]) {
            if vid == v0 || vid == v1 {
                continue;
            }
            let t = (p - a).dot(ab) / len2;
            // Strict interior: at least `tolerance` away from both endpoints.
            let margin = tolerance / len;
            if t <= margin || t >= 1.0 - margin {
                continue;
            }
            let foot = a + ab * t;
            if are_close(&p, &foot, tolerance) {
                hits.push((t, vid));
            }
        }
        if hits.is_empty() {
            continue;
        }
        hits.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap());
        hits.dedup_by_key(|h| h.1);

        // Rechain: he keeps the first sub-segment (origin v0); each hit
        // starts a new half-edge, the last one ending at the original dest.
        let loop_id = topo.half_edges[he_id].loop_id;
        let mut prev = he_id;
        for &(_, vid) in &hits {
            let he_new = topo.add_half_edge(vid);
            topo.half_edges[he_new].loop_id = loop_id;
            topo.half_edges[he_new].prev = Some(prev);
            topo.half_edges[he_new].next = Some(next);
            topo.half_edges[prev].next = Some(he_new);
            topo.half_edges[next].prev = Some(he_new);
            prev = he_new;
        }
    }
}

/// Give the edge from `p` to `q` a corner between them, on both its sides.
pub(crate) fn add_corner(topo: &mut Topology, p: &Point3, q: &Point3, corner: Point3) {
    let sides: Vec<HalfEdgeId> = topo
        .half_edges
        .keys()
        .filter(|&he| {
            let half = &topo.half_edges[he];
            let (Some(next), Some(_)) = (half.next, half.loop_id) else {
                return false;
            };
            let from = &topo.vertices[half.origin].point;
            let to = &topo.vertices[topo.half_edges[next].origin].point;
            are_close(from, p, 1e-6) && are_close(to, q, 1e-6)
                || are_close(from, q, 1e-6) && are_close(to, p, 1e-6)
        })
        .collect();
    if sides.is_empty() {
        return;
    }
    let corner = topo.add_vertex(corner);
    for he in sides {
        if let Some(twin) = topo.half_edges[he].twin.take() {
            topo.half_edges[twin].twin = None;
            topo.half_edges[twin].edge = None;
        }
        if let Some(edge) = topo.half_edges[he].edge.take() {
            topo.edges.remove(edge);
        }
        let (next, loop_id) = (topo.half_edges[he].next, topo.half_edges[he].loop_id);
        let new = topo.add_half_edge(corner);
        topo.half_edges[new].loop_id = loop_id;
        topo.half_edges[new].prev = Some(he);
        topo.half_edges[new].next = next;
        topo.half_edges[he].next = Some(new);
        if let Some(next) = next {
            topo.half_edges[next].prev = Some(new);
        }
        topo.vertices[corner].half_edge = Some(new);
    }
    pair_half_edges(topo, 1e-6);
}

/// Give a chord of an arc the corners the face next to it has on that arc.
///
/// A cut that ends on a section plane gives the wall on one side of the plane
/// a corner between two points of the arc. The wall on the other side keeps
/// the chord, and the corner lies off it by the arc's rise.
pub(crate) fn split_chords_at_arc_corners(topo: &mut Topology) {
    use vcad_kernel_topo::VertexId;
    // Edges of the faces' loops that only one face uses, whichever way it runs
    // along them: a face taken over from the tool is turned by its flag.
    let ends = |topo: &Topology, he| (topo.half_edges[he].origin, topo.half_edge_dest(he));
    let key = |(p, q): (VertexId, VertexId)| if p < q { (p, q) } else { (q, p) };
    let mut used: Vec<HalfEdgeId> = topo
        .faces
        .values()
        .flat_map(|f| std::iter::once(f.outer_loop).chain(f.inner_loops.iter().copied()))
        .flat_map(|lp| topo.loop_half_edges(lp))
        .collect();
    used.sort_unstable();
    let mut uses: HashMap<(VertexId, VertexId), usize> = HashMap::default();
    for &he in &used {
        *uses.entry(key(ends(topo, he))).or_default() += 1;
    }
    let mut around: HashMap<VertexId, Vec<VertexId>> = HashMap::default();
    used.retain(|&he| {
        let (p, q) = ends(topo, he);
        let open = p != q && uses[&key((p, q))] == 1;
        if open {
            around.entry(p).or_default().push(q);
            around.entry(q).or_default().push(p);
        }
        open
    });
    let mut rerouted: Vec<LoopId> = Vec::new();
    for he in used {
        let (from, to) = ends(topo, he);
        if uses[&key((from, to))] != 1 {
            continue;
        }
        let start = topo.vertices[from].point;
        let chord = topo.vertices[to].point - start;
        let length = chord.norm();
        if length < 1e-6 {
            continue;
        }
        // Along single edges from the chord's start to its end, close beside
        // it all the way.
        let mut path = vec![from];
        let mut reached = 0.0;
        while path[path.len() - 1] != to && path.len() < 10 {
            let at = path[path.len() - 1];
            let next = around[&at].iter().copied().find_map(|v| {
                let d = topo.vertices[v].point - start;
                let t = d.dot(chord) / (length * length);
                let beside = v == to && at != from
                    || v != to && t < 1.0 - 1e-6 && (d - chord * t).norm() < 0.02 * length;
                (uses[&key((at, v))] == 1 && t > reached + 1e-6 && beside).then_some((v, t))
            });
            let Some((v, t)) = next else { break };
            path.push(v);
            reached = t;
        }
        if path[path.len() - 1] != to {
            continue;
        }
        for pair in path.windows(2) {
            *uses.entry(key((pair[0], pair[1]))).or_default() += 1;
        }
        uses.insert(key((from, to)), 0);
        let (loop_id, next) = (topo.half_edges[he].loop_id, topo.half_edges[he].next);
        let mut prev = he;
        for &corner in &path[1..path.len() - 1] {
            let new = topo.add_half_edge(corner);
            topo.half_edges[new].loop_id = loop_id;
            topo.half_edges[new].prev = Some(prev);
            topo.half_edges[new].next = next;
            topo.half_edges[prev].next = Some(new);
            if let Some(next) = next {
                topo.half_edges[next].prev = Some(new);
            }
            prev = new;
        }
        topo.half_edges[he].twin = None;
        rerouted.extend(loop_id);
    }
    if rerouted.is_empty() {
        return;
    }
    for loop_id in rerouted {
        part_at_doubled_edge(topo, loop_id);
    }
    pair_half_edges(topo, 1e-6);
}

/// Make one corner of those closer together than a chord's rise can put them,
/// where the faces round them do not meet.
///
/// Two flat faces and a round wall that leans against them have their corner
/// where the round edge's chords say, and each face reads it off its own.
pub(crate) fn weld_open_corners(topo: &mut Topology) {
    use vcad_kernel_topo::VertexId;
    const APART: f64 = 4e-3;
    let ends = |topo: &Topology, he| (topo.half_edges[he].origin, topo.half_edge_dest(he));
    let key = |(p, q): (VertexId, VertexId)| if p < q { (p, q) } else { (q, p) };
    let mut used: Vec<HalfEdgeId> = topo
        .faces
        .values()
        .flat_map(|f| std::iter::once(f.outer_loop).chain(f.inner_loops.iter().copied()))
        .flat_map(|lp| topo.loop_half_edges(lp))
        .collect();
    used.sort_unstable();
    let mut uses: HashMap<(VertexId, VertexId), usize> = HashMap::default();
    for &he in &used {
        *uses.entry(key(ends(topo, he))).or_default() += 1;
    }
    let mut open: Vec<VertexId> = uses
        .iter()
        .filter(|(&(p, q), &n)| n % 2 == 1 && p != q)
        .flat_map(|(&(p, q), _)| [p, q])
        .collect();
    open.sort_unstable();
    open.dedup();
    let mut into: HashMap<VertexId, VertexId> = HashMap::default();
    for (i, &v) in open.iter().enumerate() {
        if into.contains_key(&v) {
            continue;
        }
        for &w in &open[i + 1..] {
            let apart = (topo.vertices[v].point - topo.vertices[w].point).norm();
            if apart < APART && !into.contains_key(&w) {
                into.insert(w, v);
            }
        }
    }
    if into.is_empty() {
        return;
    }
    for &he in &used {
        if let Some(&v) = into.get(&topo.half_edges[he].origin) {
            topo.half_edges[he].origin = v;
        }
    }
    for he in used {
        let (from, to) = ends(topo, he);
        if from == to && topo.half_edges[he].next != Some(he) {
            unlink_half_edge(topo, he);
        }
    }
    cleanup_loop_spikes(topo, 1e-6);
    pair_half_edges(topo, 1e-6);
}

/// Remove those of `polygons` so small that their corners have become one.
///
/// What is left of such a face is an edge from a corner to itself, and a
/// neighbour that shared an edge with it has the same.
pub(crate) fn drop_vanished_faces(topo: &mut Topology, polygons: &[FaceId]) {
    let mut gone = false;
    for &id in polygons {
        let outline: Vec<HalfEdgeId> = topo.loop_half_edges(topo.faces[id].outer_loop).collect();
        let first = topo.half_edges[outline[0]].origin;
        if outline
            .iter()
            .any(|&he| topo.half_edges[he].origin != first)
        {
            continue;
        }
        gone = true;
        remove_face(topo, id, outline);
    }
    if gone {
        collapse_degenerate_half_edges(topo, 1e-9);
        find_starts(topo);
    }
}

/// Remove those of `faces` whose outline runs out along some edges and back
/// along the same ones: the strip between two cuts that have become one.
///
/// Only for faces on a surface where such an outline has nothing inside. A whole
/// sphere is drawn with one too.
pub(crate) fn drop_folded_faces(topo: &mut Topology, faces: &[FaceId]) {
    let mut gone = false;
    for &id in faces {
        let Some(face) = topo.faces.get(id) else {
            continue;
        };
        if !face.inner_loops.is_empty() {
            continue;
        }
        let outline: Vec<HalfEdgeId> = topo.loop_half_edges(face.outer_loop).collect();
        let mut left = HashMap::default();
        for &he in &outline {
            let (p, q) = (topo.half_edges[he].origin, topo.half_edge_dest(he));
            let way = (p < q) as i32 - (q < p) as i32;
            *left.entry((p.min(q), p.max(q))).or_insert(0) += way;
        }
        if left.values().any(|&n| n != 0) {
            continue;
        }
        // A whole round wall: from one full circle, an edge from a corner to
        // itself, straight up to the other and back.
        let corner = |he: &HalfEdgeId| topo.vertices[topo.half_edges[*he].origin].point;
        let first = corner(&outline[0]);
        let way = outline.iter().map(|he| corner(he) - first);
        let far = way.clone().max_by(|a, b| a.norm().total_cmp(&b.norm()));
        let straight = far.is_none_or(|far| {
            way.clone()
                .all(|w| w.cross(far).norm() <= 1e-6 * far.norm())
        });
        if straight && left.keys().any(|(p, q)| p == q) {
            continue;
        }
        gone = true;
        remove_face(topo, id, outline);
    }
    if gone {
        collapse_degenerate_half_edges(topo, 1e-9);
        find_starts(topo);
        pair_half_edges(topo, 1e-6);
    }
}

/// Remove a face with only an outer loop, `outline`.
fn remove_face(topo: &mut Topology, id: FaceId, outline: Vec<HalfEdgeId>) {
    let vanished = topo.faces[id].outer_loop;
    topo.faces.remove(id);
    topo.loops.remove(vanished);
    for he in outline {
        if let Some(twin) = topo.half_edges[he].twin.take() {
            topo.half_edges[twin].twin = None;
            topo.half_edges[twin].edge = None;
        }
        if let Some(edge) = topo.half_edges[he].edge.take() {
            topo.edges.remove(edge);
        }
        let from = topo.half_edges[he].origin;
        topo.half_edges.remove(he);
        topo.vertices[from].half_edge = None;
    }
}

/// Give every corner without a half-edge one that starts there.
fn find_starts(topo: &mut Topology) {
    let starts: Vec<_> = topo
        .half_edges
        .iter()
        .map(|(he, h)| (h.origin, he))
        .collect();
    for (v, he) in starts {
        topo.vertices[v].half_edge.get_or_insert(he);
    }
}

/// Remove those of the holes `polygons` so small that their corners have become
/// one.
pub(crate) fn drop_vanished_holes(topo: &mut Topology, polygons: &[(FaceId, LoopId)]) {
    for &(face, hole) in polygons {
        if !topo.faces.contains_key(face) || !topo.loops.contains_key(hole) {
            continue;
        }
        let outline: Vec<HalfEdgeId> = topo.loop_half_edges(hole).collect();
        let first = topo.half_edges[outline[0]].origin;
        if outline
            .iter()
            .any(|&he| topo.half_edges[he].origin != first)
        {
            continue;
        }
        topo.faces[face].inner_loops.retain(|&lp| lp != hole);
        topo.loops.remove(hole);
        for he in outline {
            if let Some(twin) = topo.half_edges[he].twin.take() {
                topo.half_edges[twin].twin = None;
                topo.half_edges[twin].edge = None;
            }
            if let Some(edge) = topo.half_edges[he].edge.take() {
                topo.edges.remove(edge);
            }
            topo.half_edges.remove(he);
            if topo.vertices[first].half_edge == Some(he) {
                topo.vertices[first].half_edge = None;
            }
        }
        if topo.vertices[first].half_edge.is_none() {
            let start = topo.half_edges.iter().find(|(_, h)| h.origin == first);
            topo.vertices[first].half_edge = start.map(|(he, _)| he);
        }
    }
}

/// Take edges from a corner to itself out of the outlines of faces.
///
/// Corners that become one leave them behind, and two such edges at one corner
/// even pair up. A round wall's full circles look the same and stay: there the
/// outline comes along the wall's seam and leaves along it. `flat` says which
/// faces have no full circles, `axis` gives a point on a round face's axis and
/// its direction.
pub(crate) fn drop_shrunk_edges(
    topo: &mut Topology,
    flat: impl Fn(FaceId) -> bool,
    axis: impl Fn(FaceId) -> Option<(Point3, Vec3)>,
) {
    /// Corners this near to the seam's line are on it.
    const ON: f64 = 1e-5;
    let off_seam = |topo: &Topology, he: HalfEdgeId, face: FaceId| {
        let Some((from, along)) = axis(face) else {
            return false;
        };
        let out = |he: HalfEdgeId| {
            let d = topo.vertices[topo.half_edges[he].origin].point - from;
            d - along * d.dot(along)
        };
        let own = out(he);
        let radius = own.norm();
        let beside = |other: HalfEdgeId| {
            let o = out(other);
            radius > ON && o.norm() > ON && (o * (radius / o.norm()) - own).norm() > ON
        };
        let before = topo.half_edges[he].prev;
        let after = topo.half_edges[he]
            .next
            .and_then(|next| topo.half_edges[next].next);
        before.is_some_and(beside) || after.is_some_and(beside)
    };
    let shrunk = |topo: &Topology, he: HalfEdgeId| {
        let edge = &topo.half_edges[he];
        edge.next
            .is_some_and(|next| next != he && topo.half_edges[next].origin == edge.origin)
            && edge.loop_id.is_some_and(|lp| {
                let face = topo.loops.get(lp).and_then(|lp| lp.face);
                face.is_some_and(|face| flat(face) || off_seam(topo, he, face))
            })
    };
    let edges: Vec<HalfEdgeId> = topo.half_edges.keys().collect();
    for he in edges {
        let twin = topo.half_edges[he].twin;
        if shrunk(topo, he) && twin.is_none_or(|twin| shrunk(topo, twin)) {
            unlink_half_edge(topo, he);
        }
    }
}

/// Part a flat face whose outline runs along an edge and later back along it.
///
/// A cut right across a narrow strip, taken over corner by corner from its
/// neighbours, leaves the strip's two ends in one outline, joined by nothing
/// but that edge. They are two faces.
fn part_at_doubled_edge(topo: &mut Topology, loop_id: LoopId) {
    let Some(face) = topo.loops.get(loop_id).and_then(|lp| lp.face) else {
        return;
    };
    if topo.faces[face].outer_loop != loop_id || !topo.faces[face].inner_loops.is_empty() {
        return;
    }
    let edges: Vec<HalfEdgeId> = topo.loop_half_edges(loop_id).collect();
    let from: Vec<_> = edges.iter().map(|&he| topo.half_edges[he].origin).collect();
    let n = edges.len();
    let doubled = (0..n)
        .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
        .find(|&(i, j)| from[i] == from[(j + 1) % n] && from[j] == from[i + 1]);
    let Some((i, j)) = doubled else { return };
    let between = edges[i + 1..j].to_vec();
    let rest = [&edges[j + 1..], &edges[..i]].concat();
    if between.len() < 3 || rest.len() < 3 {
        return;
    }
    // Twice the area each end goes round, as a vector.
    let area = |part: &[HalfEdgeId]| {
        let at = |he: HalfEdgeId| topo.vertices[topo.half_edges[he].origin].point;
        let o = at(part[0]);
        part.windows(2)
            .map(|w| (at(w[0]) - o).cross(at(w[1]) - o))
            .fold(vcad_kernel_math::Vec3::zeros(), |sum, a| sum + a)
    };
    let (one, other) = (area(&between), area(&rest));
    // Both the same way round: neither is a hole in the other, and it is not
    // the seam of a round wall.
    if one.dot(other) < 0.9 * one.norm() * other.norm() || one.norm() < 1e-12 {
        return;
    }
    let (surface, orientation) = (topo.faces[face].surface_index, topo.faces[face].orientation);
    let shell = topo.faces[face].shell;
    for he in [edges[i], edges[j]] {
        unlink_half_edge(topo, he);
    }
    let first = topo.add_loop(&rest);
    topo.loops[first].face = Some(face);
    topo.faces[face].outer_loop = first;
    topo.loops.remove(loop_id);
    let second = topo.add_loop(&between);
    let new = topo.add_face(second, surface, orientation);
    topo.faces[new].shell = shell;
    part_at_doubled_edge(topo, first);
    part_at_doubled_edge(topo, second);
}

fn collapse_degenerate_half_edges(topo: &mut Topology, tolerance: f64) {
    let he_ids: Vec<_> = topo.half_edges.keys().collect();
    for he_id in he_ids {
        let loop_id = topo.half_edges[he_id].loop_id;
        if loop_id.is_none() {
            continue;
        }
        let next = match topo.half_edges[he_id].next {
            Some(next) => next,
            None => continue,
        };

        // Don't collapse half-edges that form a single-edge loop (valid closed curves like circles)
        if next == he_id {
            continue;
        }

        // Don't collapse half-edges that have a twin - they're part of a valid edge pair
        // (even if origin == dest, they might represent closed curves like circles)
        if topo.half_edges[he_id].twin.is_some() {
            continue;
        }

        let origin = topo.half_edges[he_id].origin;
        let dest = topo.half_edges[next].origin;
        let origin_point = topo.vertices[origin].point;
        let dest_point = topo.vertices[dest].point;
        if are_close(&origin_point, &dest_point, tolerance) {
            unlink_half_edge(topo, he_id);
        }
    }
}

fn cleanup_loop_spikes(topo: &mut Topology, tolerance: f64) {
    let loop_ids: Vec<_> = topo.loops.keys().collect();
    for loop_id in loop_ids {
        let mut changed = true;
        while changed {
            changed = false;
            let hes: Vec<_> = topo.loop_half_edges(loop_id).collect();
            if hes.len() < 3 {
                break;
            }
            for i in 0..hes.len() {
                let he_prev = hes[(i + hes.len() - 1) % hes.len()];
                let he_mid = hes[i];
                let he_next = hes[(i + 1) % hes.len()];

                // Don't remove half-edges that have a twin - they're part of a valid edge pair
                if topo.half_edges[he_mid].twin.is_some() {
                    continue;
                }

                let v_prev = topo.half_edges[he_prev].origin;
                let v_next = topo.half_edges[he_next].origin;
                let p_prev = topo.vertices[v_prev].point;
                let p_next = topo.vertices[v_next].point;
                if are_close(&p_prev, &p_next, tolerance) {
                    topo.half_edges[he_next].origin = v_prev;
                    unlink_half_edge(topo, he_mid);
                    // The other leg now runs from a corner to itself. A
                    // neighbour it already had belongs to the face beyond.
                    if hes.len() > 3 && topo.half_edges[he_prev].twin.is_some() {
                        unlink_half_edge(topo, he_prev);
                    }
                    changed = true;
                    break;
                }
            }
        }
    }
}

pub(crate) fn pair_half_edges(topo: &mut Topology, tolerance: f64) {
    // Use vertex IDs directly for matching (after vertex merging, IDs are canonical)
    // Also use position-based fallback with coarser tolerance for robustness
    use vcad_kernel_topo::VertexId;

    // First pass: match by vertex IDs (fast and exact)
    let mut id_candidates: HashMap<(VertexId, VertexId), HalfEdgeId> = HashMap::default();
    let he_ids: Vec<_> = topo.half_edges.keys().collect();

    for he_id in &he_ids {
        if topo.half_edges[*he_id].twin.is_some() {
            continue;
        }
        if topo.half_edges[*he_id].loop_id.is_none() {
            continue;
        }
        let next = match topo.half_edges[*he_id].next {
            Some(next) => next,
            None => continue,
        };
        let origin = topo.half_edges[*he_id].origin;
        let dest = topo.half_edges[next].origin;

        // Look for twin going dest -> origin
        if let Some(&twin_he) = id_candidates.get(&(dest, origin)) {
            if topo.half_edges[twin_he].twin.is_none() {
                topo.add_edge(*he_id, twin_he);
                id_candidates.remove(&(dest, origin));
                continue;
            }
        }
        // Store for later matching
        id_candidates.insert((origin, dest), *he_id);
    }

    // Second pass: match remaining by position (for cases where vertex IDs differ but positions match)
    let mut pos_candidates: HashMap<EdgeKey, HalfEdgeInfo> = HashMap::default();

    for he_id in he_ids {
        if topo.half_edges[he_id].twin.is_some() {
            continue;
        }
        if topo.half_edges[he_id].loop_id.is_none() {
            continue;
        }
        let next = match topo.half_edges[he_id].next {
            Some(next) => next,
            None => continue,
        };
        let origin = topo.half_edges[he_id].origin;
        let dest = topo.half_edges[next].origin;
        // Use coarser tolerance (2x) for position matching to handle floating point issues
        let origin_key = VertexKey::from_point(&topo.vertices[origin].point, tolerance * 2.0);
        let dest_key = VertexKey::from_point(&topo.vertices[dest].point, tolerance * 2.0);
        let edge_key = EdgeKey::new(origin_key, dest_key);

        if let Some(existing) = pos_candidates.remove(&edge_key) {
            let opposite = existing.origin_key == dest_key && existing.dest_key == origin_key;
            if opposite
                && topo.half_edges[existing.half_edge].twin.is_none()
                && topo.half_edges[he_id].twin.is_none()
            {
                topo.add_edge(existing.half_edge, he_id);
            } else {
                pos_candidates.insert(edge_key, existing);
            }
        } else {
            pos_candidates.insert(
                edge_key,
                HalfEdgeInfo {
                    half_edge: he_id,
                    origin_key,
                    dest_key,
                },
            );
        }
    }
}

fn unlink_half_edge(topo: &mut Topology, he_id: HalfEdgeId) {
    let loop_id = match topo.half_edges[he_id].loop_id {
        Some(loop_id) => loop_id,
        None => return,
    };
    let prev = match topo.half_edges[he_id].prev {
        Some(prev) => prev,
        None => return,
    };
    let next = match topo.half_edges[he_id].next {
        Some(next) => next,
        None => return,
    };
    if prev == he_id || next == he_id {
        return;
    }

    topo.half_edges[prev].next = Some(next);
    topo.half_edges[next].prev = Some(prev);
    if topo.loops[loop_id].half_edge == he_id {
        topo.loops[loop_id].half_edge = next;
    }

    let origin = topo.half_edges[he_id].origin;
    if topo.vertices[origin].half_edge == Some(he_id) {
        topo.vertices[origin].half_edge = Some(next);
    }

    if let Some(twin) = topo.half_edges[he_id].twin {
        topo.half_edges[twin].twin = None;
        topo.half_edges[twin].edge = None;
    }
    if let Some(edge_id) = topo.half_edges[he_id].edge {
        topo.edges.remove(edge_id);
    }

    topo.half_edges[he_id].twin = None;
    topo.half_edges[he_id].edge = None;
    topo.half_edges[he_id].loop_id = None;
    topo.half_edges[he_id].next = None;
    topo.half_edges[he_id].prev = None;
}

fn are_close(a: &Point3, b: &Point3, tolerance: f64) -> bool {
    (a - b).norm_squared() <= tolerance * tolerance
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct VertexKey {
    x: i64,
    y: i64,
    z: i64,
}

impl VertexKey {
    fn from_point(p: &Point3, tolerance: f64) -> Self {
        let scale = if tolerance > 0.0 {
            1.0 / tolerance
        } else {
            1.0e6
        };
        Self {
            x: (p.x * scale).round() as i64,
            y: (p.y * scale).round() as i64,
            z: (p.z * scale).round() as i64,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct EdgeKey {
    a: VertexKey,
    b: VertexKey,
}

impl EdgeKey {
    fn new(a: VertexKey, b: VertexKey) -> Self {
        if vertex_key_less(a, b) {
            Self { a, b }
        } else {
            Self { a: b, b: a }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HalfEdgeInfo {
    half_edge: HalfEdgeId,
    origin_key: VertexKey,
    dest_key: VertexKey,
}

fn vertex_key_less(a: VertexKey, b: VertexKey) -> bool {
    (a.x, a.y, a.z) < (b.x, b.y, b.z)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_collapse_degenerate_half_edge() {
        let mut topo = Topology::new();
        let v0 = topo.add_vertex(Point3::new(0.0, 0.0, 0.0));
        let v1 = topo.add_vertex(Point3::new(1.0, 0.0, 0.0));

        let he0 = topo.add_half_edge(v0);
        let he1 = topo.add_half_edge(v1);
        let he2 = topo.add_half_edge(v1);

        let loop_id = topo.add_loop(&[he0, he1, he2]);
        topo.add_face(loop_id, 0, vcad_kernel_topo::Orientation::Forward);

        repair_topology(&mut topo, 1e-6);

        assert!(topo.half_edges[he1].loop_id.is_none());
        assert_eq!(topo.half_edges[he0].next, Some(he2));
        assert_eq!(topo.half_edges[he2].prev, Some(he0));
    }

    #[test]
    fn test_pair_half_edges() {
        let mut topo = Topology::new();
        let v0 = topo.add_vertex(Point3::new(0.0, 0.0, 0.0));
        let v1 = topo.add_vertex(Point3::new(1.0, 0.0, 0.0));

        let he0 = topo.add_half_edge(v0);
        let he1 = topo.add_half_edge(v1);
        let loop_a = topo.add_loop(&[he0, he1]);
        topo.add_face(loop_a, 0, vcad_kernel_topo::Orientation::Forward);

        let he2 = topo.add_half_edge(v1);
        let he3 = topo.add_half_edge(v0);
        let loop_b = topo.add_loop(&[he2, he3]);
        topo.add_face(loop_b, 1, vcad_kernel_topo::Orientation::Forward);

        repair_topology(&mut topo, 1e-6);

        let twin = topo.half_edges[he0].twin.expect("expected paired twin");
        let dest = topo.half_edge_dest(he0);
        let twin_dest = topo.half_edge_dest(twin);
        assert_eq!(topo.half_edges[twin].origin, dest);
        assert_eq!(twin_dest, topo.half_edges[he0].origin);
    }

    #[test]
    fn spike_with_legs_of_different_length_is_removed() {
        // Out along the x axis to 2, back only to 1, then up: a triangle
        // with a spike from 1 to 2.
        let mut topo = Topology::new();
        let hes: Vec<_> = [(0.0, 0.0), (2.0, 0.0), (1.0, 0.0), (0.0, 1.0)]
            .iter()
            .map(|&(x, y)| {
                let v = topo.add_vertex(Point3::new(x, y, 0.0));
                topo.add_half_edge(v)
            })
            .collect();
        let lp = topo.add_loop(&hes);
        topo.add_face(lp, 0, vcad_kernel_topo::Orientation::Forward);

        repair_topology(&mut topo, 1e-6);

        let left: Vec<_> = topo.loop_half_edges(lp).collect();
        let far = left
            .iter()
            .any(|&he| topo.vertices[topo.half_edges[he].origin].point.x > 1.5);
        assert_eq!(left.len(), 3);
        assert!(!far, "the spike is still in the outline");
        assert!(left.iter().all(|&he| topo.half_edges[he].twin.is_none()));
    }

    #[test]
    fn a_removed_spike_gives_its_neighbour_back() {
        // A square with a spike along the edge that two triangles share. The
        // way out is paired with one of them already.
        let mut topo = Topology::new();
        let v: Vec<_> = [
            (0.0, 0.0),
            (1.0, 0.0),
            (1.0, 1.0),
            (0.0, 1.0),
            (-1.0, -1.0),
            (0.0, -2.0),
            (-2.0, 0.0),
        ]
        .iter()
        .map(|&(x, y)| topo.add_vertex(Point3::new(x, y, 0.0)))
        .collect();
        let mut face = |corners: &[usize]| {
            let hes: Vec<_> = corners.iter().map(|&c| topo.add_half_edge(v[c])).collect();
            let lp = topo.add_loop(&hes);
            topo.add_face(lp, 0, vcad_kernel_topo::Orientation::Forward);
            hes
        };
        let square = face(&[0, 4, 0, 1, 2, 3]);
        let below = face(&[4, 0, 5]);
        let above = face(&[0, 4, 6]);
        topo.add_edge(square[0], below[0]);

        cleanup_loop_spikes(&mut topo, 1e-6);
        collapse_degenerate_half_edges(&mut topo, 1e-6);
        pair_half_edges(&mut topo, 1e-6);

        let outline = topo.half_edges[square[3]].loop_id.unwrap();
        assert_eq!(topo.loop_len(outline), 4);
        assert_eq!(topo.half_edges[below[0]].twin, Some(above[0]));
    }
}
