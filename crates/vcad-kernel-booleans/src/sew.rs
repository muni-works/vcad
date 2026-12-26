//! Topology reconstruction — sew selected faces into a result solid.
//!
//! After classification, we have sets of faces from both solids to keep.
//! This module copies those faces into a new BRepSolid, merging vertices
//! within tolerance and building proper shell/solid topology.
//!
//! # Important Implementation Note: Face Orientation Reversal
//!
//! When performing a boolean difference (A - B), faces from B that are kept
//! need their normals flipped to point into the resulting solid (they become
//! interior walls of holes/cavities).
//!
//! ## The Bug That Was Fixed
//!
//! There are two ways to flip a face's effective normal:
//! 1. Flip the `orientation` field (Forward ↔ Reversed)
//! 2. Reverse the loop vertex order (changes winding, which changes computed normal)
//!
//! The old code did BOTH when `reverse_b=true`:
//! - `copy_loop` reversed vertex order → normal flipped
//! - `copy_faces` flipped orientation → normal flipped again
//!
//! Two flips cancel out! The faces ended up with their original normal direction,
//! pointing OUTWARD from the hole instead of INWARD. This caused:
//! - Hole walls to contribute POSITIVE volume instead of negative
//! - Result volume was 29088 instead of expected 27936
//! - Visual artifacts (faces rendering incorrectly)
//!
//! ## The Fix
//!
//! Only flip the orientation field, NOT the loop vertex order. The orientation
//! field is the proper B-rep mechanism for controlling face normal direction
//! relative to the underlying surface.
//!
//! ```text
//! // WRONG (double flip = no flip):
//! copy_loop(..., reverse=true)  // flips winding
//! orientation = !orientation    // flips again → back to original
//!
//! // CORRECT (single flip):
//! copy_loop(..., reverse=false) // preserve winding
//! orientation = !orientation    // flips once → correct direction
//! ```

use vcad_kernel_geom::{ConeSurface, CylinderSurface, GeometryStore};
use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::{FaceId, LoopId, Orientation, ShellType, Topology};

use vcad_kernel_math::hash::HashMap;

use crate::repair;

/// Sew selected faces from two solids into a new result solid.
///
/// - `faces_a`: Face IDs to keep from solid A (in A's topology)
/// - `faces_b`: Face IDs to keep from solid B (in B's topology)
/// - `reverse_b`: If true, flip the orientation of B's faces (for difference)
/// - `tolerance`: Vertex merge distance
pub fn sew_faces(
    a: &BRepSolid,
    faces_a: &[FaceId],
    b: &BRepSolid,
    faces_b: &[FaceId],
    reverse_b: bool,
    tolerance: f64,
) -> BRepSolid {
    let mut topo = Topology::new();
    let mut geom = GeometryStore::new();

    // Copy faces from A
    let _a_face_map = copy_faces(a, faces_a, false, &mut topo, &mut geom);

    // What a difference keeps of B lies inside A and bounds the cavity, so all
    // of it faces the other way. That holds for a face in the plane of one of
    // A's faces too: the ceiling of a blind hole level with a step.
    let _b_face_map = copy_faces(b, faces_b, reverse_b, &mut topo, &mut geom);

    // A whole torus goes round from one corner back to it, and stays. So does
    // a round hole, which is a single edge.
    let is_flat = |face: &vcad_kernel_topo::Face| {
        geom.surfaces[face.surface_index].surface_type() == vcad_kernel_geom::SurfaceKind::Plane
    };
    let has_corners = |face: &vcad_kernel_topo::Face, lp| {
        let mut from = topo
            .loop_half_edges(lp)
            .map(|he| topo.half_edges[he].origin);
        let first = from.next();
        from.any(|v| is_flat(face) || Some(v) != first)
    };
    let polygons: Vec<FaceId> = topo
        .faces
        .iter()
        .filter(|(_, face)| has_corners(face, face.outer_loop))
        .map(|(id, _)| id)
        .collect();
    let holes: Vec<(FaceId, LoopId)> = topo
        .faces
        .iter()
        .flat_map(|(id, face)| face.inner_loops.iter().map(move |&lp| (id, face, lp)))
        .filter(|&(_, face, lp)| has_corners(face, lp))
        .map(|(id, _, lp)| (id, lp))
        .collect();

    // Merge vertices within tolerance
    merge_nearby_vertices(&mut topo, tolerance);

    // Repair topology issues after merges
    repair::repair_topology(&mut topo, tolerance);

    repair::split_chords_at_arc_corners(&mut topo);
    repair::weld_open_corners(&mut topo);
    repair::drop_vanished_faces(&mut topo, &polygons);
    repair::drop_vanished_holes(&mut topo, &holes);
    let flat: Vec<FaceId> = topo
        .faces
        .iter()
        .filter(|(_, face)| is_flat(face))
        .map(|(id, _)| id)
        .collect();
    // Not the closed surfaces: a whole sphere's outline runs back along itself.
    let open: Vec<FaceId> = topo
        .faces
        .iter()
        .filter(|(_, face)| {
            use vcad_kernel_geom::SurfaceKind::{Cone, Cylinder, Plane};
            matches!(
                geom.surfaces[face.surface_index].surface_type(),
                Plane | Cylinder | Cone
            )
        })
        .map(|(id, _)| id)
        .collect();
    repair::drop_folded_faces(&mut topo, &open);
    let round: Vec<(FaceId, Point3, Vec3)> = topo
        .faces
        .iter()
        .filter_map(|(id, face)| {
            let surface = geom.surfaces[face.surface_index].as_any();
            if let Some(c) = surface.downcast_ref::<CylinderSurface>() {
                return Some((id, c.center, *c.axis.as_ref()));
            }
            let c = surface.downcast_ref::<ConeSurface>()?;
            Some((id, c.apex, *c.axis.as_ref()))
        })
        .collect();
    repair::drop_shrunk_edges(
        &mut topo,
        |face| flat.binary_search(&face).is_ok(),
        |face| {
            let at = round.binary_search_by_key(&face, |r| r.0).ok()?;
            Some((round[at].1, round[at].2))
        },
    );

    settle_corners(&mut topo, &geom);

    // Build shell from all faces
    let all_faces: Vec<FaceId> = topo.faces.keys().collect();
    if all_faces.is_empty() {
        let shell = topo.add_shell(Vec::new(), ShellType::Outer);
        let solid = topo.add_solid(shell);
        return BRepSolid {
            topology: topo,
            geometry: geom,
            solid_id: solid,
        };
    }

    let shell = topo.add_shell(all_faces, ShellType::Outer);
    let solid = topo.add_solid(shell);

    BRepSolid {
        topology: topo,
        geometry: geom,
        solid_id: solid,
    }
}

/// Move corners onto the point where their faces really meet.
///
/// A cut in a flat face ends where it crosses the short chords its round
/// outline is stored as, and that is off the round wall by up to the rise of a
/// chord. Left there, the wall's edge leans, and the next cut across it finds
/// two corners where there is one.
fn settle_corners(topo: &mut Topology, geom: &GeometryStore) {
    use vcad_kernel_geom::Plane;
    use vcad_kernel_topo::VertexId;
    /// Farther off than rounding, no farther than the rise of a chord.
    const OFF: std::ops::Range<f64> = 1e-5..2e-3;

    enum Side {
        Flat(Point3, Vec3),
        Round(Point3, Vec3, f64),
    }
    let side = |index: usize| {
        let surface = geom.surfaces[index].as_any();
        if let Some(p) = surface.downcast_ref::<Plane>() {
            return Some(Side::Flat(p.origin, *p.normal_dir.as_ref()));
        }
        let c = surface.downcast_ref::<CylinderSurface>()?;
        Some(Side::Round(c.center, *c.axis.as_ref(), c.radius.abs()))
    };
    // How far off the surface, and the way out of it.
    let miss = |s: &Side, p: &Point3| match s {
        Side::Flat(origin, normal) => ((*p - *origin).dot(*normal), *normal),
        Side::Round(center, axis, radius) => {
            let d = *p - *center;
            let out = d - *axis * d.dot(*axis);
            let r = out.norm().max(1e-12);
            (r - radius, out / r)
        }
    };

    let mut around: HashMap<VertexId, (Vec<usize>, Vec<VertexId>)> = HashMap::default();
    let mut order: Vec<VertexId> = Vec::new();
    for face in topo.faces.values() {
        for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for he in topo.loop_half_edges(lp) {
                let (v, next) = (topo.half_edges[he].origin, topo.half_edge_dest(he));
                for (at, other) in [(v, next), (next, v)] {
                    let (surfaces, near) = around.entry(at).or_insert_with(|| {
                        order.push(at);
                        Default::default()
                    });
                    if !surfaces.contains(&face.surface_index) {
                        surfaces.push(face.surface_index);
                    }
                    near.push(other);
                }
            }
        }
    }
    for v in order {
        let (surfaces, near) = &around[&v];
        if surfaces.len() < 3 {
            continue;
        }
        let Some(sides) = surfaces
            .iter()
            .map(|&i| side(i))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let start = topo.vertices[v].point;
        let worst = |p: &Point3| sides.iter().map(|s| miss(s, p).0.abs()).fold(0.0, f64::max);
        if !OFF.contains(&worst(&start)) {
            continue;
        }
        let mut p = start;
        for _ in 0..20 {
            // Least squares over all the faces: columns of the normal matrix.
            let mut m = [Vec3::zeros(); 3];
            let mut rhs = Vec3::zeros();
            for (off, n) in sides.iter().map(|s| miss(s, &p)) {
                m[0] += n * n.x;
                m[1] += n * n.y;
                m[2] += n * n.z;
                rhs += n * -off;
            }
            let det = m[0].dot(m[1].cross(m[2]));
            // Faces that run into each other fix no point.
            if det < 1e-4 {
                break;
            }
            p += Vec3::new(
                rhs.dot(m[1].cross(m[2])),
                m[0].dot(rhs.cross(m[2])),
                m[0].dot(m[1].cross(rhs)),
            ) / det;
        }
        let moved = (p - start).norm();
        let clear = near
            .iter()
            .all(|&o| o == v || (topo.vertices[o].point - start).norm() > 3.0 * moved);
        if worst(&p) < 1e-9 && moved < 5.0 * OFF.end && clear {
            topo.vertices[v].point = p;
        }
    }
}

/// Copy selected faces from a source BRep into the target topology/geometry.
///
/// Returns a mapping from source FaceId to new FaceId.
fn copy_faces(
    source: &BRepSolid,
    face_ids: &[FaceId],
    reverse_orientation: bool,
    target_topo: &mut Topology,
    target_geom: &mut GeometryStore,
) -> HashMap<FaceId, FaceId> {
    use vcad_kernel_topo::HalfEdgeId;

    let mut face_map = HashMap::default();
    // Map from source VertexId position hash → target VertexId
    // We use positions since VertexIds from different topologies aren't comparable
    let mut vertex_map: HashMap<VertexPosKey, vcad_kernel_topo::VertexId> = HashMap::default();
    // Map from source surface index → target surface index
    let mut surface_map: HashMap<usize, usize> = HashMap::default();
    // Map from source HalfEdgeId → target HalfEdgeId (to preserve twin relationships)
    let mut he_map: HashMap<HalfEdgeId, HalfEdgeId> = HashMap::default();

    for &src_face_id in face_ids {
        let src_face = &source.topology.faces[src_face_id];
        let src_surface_idx = src_face.surface_index;

        // Copy surface if not already copied
        let tgt_surface_idx = *surface_map.entry(src_surface_idx).or_insert_with(|| {
            let surface = source.geometry.surfaces[src_surface_idx].clone();
            target_geom.add_surface(surface)
        });

        // Copy outer loop vertices and half-edges.
        //
        // CRITICAL: We do NOT reverse the loop vertices here, even when reverse_orientation=true.
        // The orientation field flip alone is sufficient to reverse the face normal.
        // If we also reversed the loop vertices, we'd double-flip and end up with the
        // original normal direction (see module docs for detailed explanation).
        //
        // This was a bug that caused boolean difference to produce wrong results:
        // hole walls pointed outward instead of inward, adding volume instead of subtracting.
        let tgt_outer_loop = copy_loop_with_he_map(
            source,
            src_face.outer_loop,
            false, // NEVER reverse loop - orientation flip handles normal reversal
            target_topo,
            &mut vertex_map,
            &mut he_map,
        );

        // Determine orientation
        let orientation = if reverse_orientation {
            match src_face.orientation {
                Orientation::Forward => Orientation::Reversed,
                Orientation::Reversed => Orientation::Forward,
            }
        } else {
            src_face.orientation
        };

        let tgt_face = target_topo.add_face(tgt_outer_loop, tgt_surface_idx, orientation);

        // Copy inner loops
        for &inner_loop in &src_face.inner_loops {
            let tgt_inner = copy_loop_with_he_map(
                source,
                inner_loop,
                false, // Never reverse loop for orientation flip
                target_topo,
                &mut vertex_map,
                &mut he_map,
            );
            target_topo.add_inner_loop(tgt_face, tgt_inner);
        }

        face_map.insert(src_face_id, tgt_face);
    }

    // Now link twins for half-edges that were twins in the source
    // This preserves topology for edges that are fully within the copied faces
    // Sorted: twin linking is first-come-wins (the guards below skip a
    // half-edge that already has a twin), so HashMap order would decide
    // which pairing survives — and with it the whole sewn result.
    let mut he_pairs: Vec<_> = he_map.iter().collect();
    he_pairs.sort_by_key(|(he, _)| **he);
    for (src_he, tgt_he) in he_pairs {
        // Skip if already has twin (might have been set by repair)
        if target_topo.half_edges[*tgt_he].twin.is_some() {
            continue;
        }

        // Check if source had a twin
        if let Some(src_twin) = source.topology.half_edges[*src_he].twin {
            // Check if the twin was also copied
            if let Some(&tgt_twin) = he_map.get(&src_twin) {
                // Only link if target twin also doesn't have a twin yet
                if target_topo.half_edges[tgt_twin].twin.is_none() {
                    target_topo.add_edge(*tgt_he, tgt_twin);
                }
            }
        }
    }

    face_map
}

/// Copy a loop from source to target topology, tracking half-edge mapping.
///
/// Returns the new LoopId in the target topology.
fn copy_loop_with_he_map(
    source: &BRepSolid,
    src_loop: vcad_kernel_topo::LoopId,
    reverse: bool,
    target: &mut Topology,
    vertex_map: &mut HashMap<VertexPosKey, vcad_kernel_topo::VertexId>,
    he_map: &mut HashMap<vcad_kernel_topo::HalfEdgeId, vcad_kernel_topo::HalfEdgeId>,
) -> vcad_kernel_topo::LoopId {
    let src_topo = &source.topology;

    // Collect half-edges in order
    let src_hes: Vec<_> = src_topo.loop_half_edges(src_loop).collect();

    // Get vertices in order
    let mut vert_ids: Vec<vcad_kernel_topo::VertexId> = src_hes
        .iter()
        .map(|&he| {
            let src_v = src_topo.half_edges[he].origin;
            let pos = src_topo.vertices[src_v].point;
            let key = VertexPosKey::from_point(&pos);

            *vertex_map
                .entry(key)
                .or_insert_with(|| target.add_vertex(pos))
        })
        .collect();

    if reverse {
        vert_ids.reverse();
    }

    // Create half-edges and track mapping
    let hes: Vec<_> = vert_ids.iter().map(|&v| target.add_half_edge(v)).collect();

    // Record the half-edge mapping (source → target)
    if reverse {
        // When reversed, the correspondence is reversed too
        for (i, &src_he) in src_hes.iter().enumerate() {
            let tgt_idx = src_hes.len() - 1 - i;
            he_map.insert(src_he, hes[tgt_idx]);
        }
    } else {
        for (src_he, &tgt_he) in src_hes.iter().zip(hes.iter()) {
            he_map.insert(*src_he, tgt_he);
        }
    }

    // Create loop
    target.add_loop(&hes)
}

/// Key for vertex position hashing (for deduplication).
///
/// Uses quantized coordinates to handle floating-point imprecision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct VertexPosKey {
    x: i64,
    y: i64,
    z: i64,
}

impl VertexPosKey {
    fn from_point(p: &Point3) -> Self {
        // Quantize to ~1e-8 resolution
        let scale = 1e8;
        Self {
            x: (p.x * scale).round() as i64,
            y: (p.y * scale).round() as i64,
            z: (p.z * scale).round() as i64,
        }
    }
}

/// Merge vertices that are within tolerance of each other.
///
/// After merging, half-edges pointing to the merged-away vertex
/// are updated to point to the surviving vertex.
fn merge_nearby_vertices(topo: &mut Topology, tolerance: f64) {
    let tol2 = tolerance * tolerance;

    // Collect all vertex IDs and positions
    let verts: Vec<(vcad_kernel_topo::VertexId, Point3)> =
        topo.vertices.iter().map(|(id, v)| (id, v.point)).collect();

    // Build merge map: vertex_to_remove → vertex_to_keep
    let mut merge_map: HashMap<vcad_kernel_topo::VertexId, vcad_kernel_topo::VertexId> =
        HashMap::default();
    if tolerance.is_nan() || tolerance <= 0.0 {
        // Nothing is closer than a non-positive tolerance.
        return;
    }

    // Every vertex `j > i` closer than `tolerance` to vertex `i` merges into
    // `i`, unless one of them was already merged — the all-pairs scan this
    // replaced, decision for decision. Bucketing on a grid only narrows
    // which `j` are looked at: with cells twice the tolerance, anything
    // within `tolerance` of `i` lies in one of the 27 cells around it, with
    // margin to spare for rounding in the division. The scan was quadratic
    // in the vertex count, and a long union chain sews its whole accumulated
    // solid once per union (a 415-dot grille spent minutes here).
    let cell_size = 2.0 * tolerance;
    let cell = |p: &Point3| [p.x, p.y, p.z].map(|c| (c / cell_size).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::default();
    for (k, (_, p)) in verts.iter().enumerate() {
        grid.entry(cell(p)).or_default().push(k);
    }
    let mut near: Vec<usize> = Vec::new();
    for i in 0..verts.len() {
        if merge_map.contains_key(&verts[i].0) {
            continue;
        }
        let [cx, cy, cz] = cell(&verts[i].1);
        near.clear();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let key = [
                        cx.saturating_add(dx),
                        cy.saturating_add(dy),
                        cz.saturating_add(dz),
                    ];
                    if let Some(ks) = grid.get(&key) {
                        near.extend(ks.iter().copied().filter(|&j| j > i));
                    }
                }
            }
        }
        // Saturated (huge or non-finite) coordinates can land two cells on
        // one key; visit each candidate once.
        near.sort_unstable();
        near.dedup();
        for &j in &near {
            if merge_map.contains_key(&verts[j].0) {
                continue;
            }
            let dist2 = (verts[i].1 - verts[j].1).norm_squared();
            if dist2 < tol2 {
                merge_map.insert(verts[j].0, verts[i].0);
            }
        }
    }

    if merge_map.is_empty() {
        return;
    }

    // Update all half-edges to use the surviving vertex
    let he_ids: Vec<_> = topo.half_edges.keys().collect();
    for he_id in he_ids {
        let origin = topo.half_edges[he_id].origin;
        if let Some(&target) = merge_map.get(&origin) {
            topo.half_edges[he_id].origin = target;
        }
    }

    // Remove merged vertices — in SORTED id order, not `merge_map` order.
    // A slotmap recycles freed slots LIFO, so the removal order decides
    // which keys the next `add_vertex` calls hand out, and with them the
    // order `topology.vertices` iterates in and every later tie-break that
    // compares ids. `HashMap` iteration order is seeded per process, so
    // this one line made the same document tessellate to a different
    // (equally valid) mesh on every run: measured on the rana-60 stator,
    // the same 378-face union came back with 4067, 4075 or 4083 triangles
    // depending on the run, and the mesh fallback downstream then returned
    // 8118.6 mm³ or 8150.6 mm³ from what should have been one input.
    let mut merged: Vec<_> = merge_map.keys().copied().collect();
    merged.sort_unstable();
    for v_id in merged {
        topo.vertices.remove(v_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_kernel_primitives::make_cube;

    /// The grid-bucketed merge must make exactly the decisions of the
    /// all-pairs scan it replaced, including chains (a–b and b–c within
    /// tolerance, a–c not) where first-come order decides the survivor.
    #[test]
    fn grid_merge_matches_all_pairs_scan() {
        let tol = 1e-3;
        let mut topo = Topology::new();
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for _ in 0..400 {
            // Clustered on a coarse lattice so plenty of pairs, chains and
            // cell-boundary straddles fall within tolerance.
            let p = |r: f64| (r * 6.0).floor() * 1e-2 + (r * 1e4).fract() * 1.6e-3;
            topo.add_vertex(Point3::new(p(rand()), p(rand()), p(rand())));
        }
        let verts: Vec<_> = topo.vertices.iter().map(|(id, v)| (id, v.point)).collect();
        let mut expected = HashMap::default();
        for i in 0..verts.len() {
            if expected.contains_key(&verts[i].0) {
                continue;
            }
            for j in (i + 1)..verts.len() {
                if !expected.contains_key(&verts[j].0)
                    && (verts[i].1 - verts[j].1).norm_squared() < tol * tol
                {
                    expected.insert(verts[j].0, verts[i].0);
                }
            }
        }
        assert!(
            expected.len() > 20,
            "test geometry too sparse: {}",
            expected.len()
        );
        merge_nearby_vertices(&mut topo, tol);
        let survivors: vcad_kernel_math::hash::HashSet<_> = topo.vertices.keys().collect();
        for (id, _) in &verts {
            assert_eq!(
                survivors.contains(id),
                !expected.contains_key(id),
                "vertex {id:?} merged differently"
            );
        }
    }

    #[test]
    fn test_sew_non_overlapping() {
        // Two separate cubes — union should have all 12 faces
        let a = make_cube(10.0, 10.0, 10.0);
        let mut b = make_cube(10.0, 10.0, 10.0);
        for (_, v) in &mut b.topology.vertices {
            v.point.x += 100.0;
        }

        let faces_a: Vec<FaceId> = a.topology.faces.keys().collect();
        let faces_b: Vec<FaceId> = b.topology.faces.keys().collect();

        let result = sew_faces(&a, &faces_a, &b, &faces_b, false, 1e-6);
        assert_eq!(result.topology.faces.len(), 12); // 6 + 6
    }

    #[test]
    fn test_sew_with_reverse() {
        let a = make_cube(10.0, 10.0, 10.0);
        let faces_a: Vec<FaceId> = a.topology.faces.keys().collect();

        // Sew A's faces with reversed B (empty B)
        let result = sew_faces(&a, &faces_a, &a, &[], true, 1e-6);
        assert_eq!(result.topology.faces.len(), 6);
    }

    #[test]
    fn test_vertex_merge() {
        let mut topo = Topology::new();

        // Two vertices at nearly the same position
        let v1 = topo.add_vertex(Point3::new(1.0, 2.0, 3.0));
        let v2 = topo.add_vertex(Point3::new(1.0 + 1e-8, 2.0, 3.0));
        let v3 = topo.add_vertex(Point3::new(10.0, 20.0, 30.0));

        // Create half-edges so we can verify the merge
        let he1 = topo.add_half_edge(v1);
        let he2 = topo.add_half_edge(v2);
        let he3 = topo.add_half_edge(v3);

        merge_nearby_vertices(&mut topo, 1e-6);

        // v1 and v2 should have been merged
        assert_eq!(topo.vertices.len(), 2);

        // he1 and he2 should now point to the same vertex
        assert_eq!(topo.half_edges[he1].origin, topo.half_edges[he2].origin);

        // he3 should still point to v3
        assert_eq!(topo.half_edges[he3].origin, v3);
    }

    #[test]
    fn test_sew_empty() {
        let a = make_cube(10.0, 10.0, 10.0);
        let result = sew_faces(&a, &[], &a, &[], false, 1e-6);
        assert_eq!(result.topology.faces.len(), 0);
    }

    #[test]
    fn test_sew_preserves_edges() {
        // Two separate cubes — all half-edges should have parent edges after sewing
        let a = make_cube(10.0, 10.0, 10.0);
        let mut b = make_cube(10.0, 10.0, 10.0);
        for (_, v) in &mut b.topology.vertices {
            v.point.x += 100.0;
        }

        let faces_a: Vec<FaceId> = a.topology.faces.keys().collect();
        let faces_b: Vec<FaceId> = b.topology.faces.keys().collect();

        let result = sew_faces(&a, &faces_a, &b, &faces_b, false, 1e-6);

        // Count half-edges without parent edges
        let mut orphan_count = 0;
        for (he_id, he) in &result.topology.half_edges {
            if he.loop_id.is_some() && he.edge.is_none() {
                eprintln!(
                    "Orphan half-edge {:?}: origin={:?}, next={:?}, prev={:?}, twin={:?}",
                    he_id, he.origin, he.next, he.prev, he.twin
                );
                orphan_count += 1;
            }
        }

        assert_eq!(
            orphan_count, 0,
            "Found {} half-edges without parent edges",
            orphan_count
        );
    }

    #[test]
    fn test_sew_cylinders_preserves_edges() {
        use vcad_kernel_primitives::make_cylinder;

        // Two separate cylinders — all half-edges should have parent edges after sewing
        let a = make_cylinder(3.0, 10.0, 32);
        let mut b = make_cylinder(3.0, 10.0, 32);
        for (_, v) in &mut b.topology.vertices {
            v.point.x += 100.0;
        }

        let faces_a: Vec<FaceId> = a.topology.faces.keys().collect();
        let faces_b: Vec<FaceId> = b.topology.faces.keys().collect();

        eprintln!(
            "Cylinder A: {} faces, {} half-edges",
            a.topology.faces.len(),
            a.topology.half_edges.len()
        );
        eprintln!(
            "Cylinder B: {} faces, {} half-edges",
            b.topology.faces.len(),
            b.topology.half_edges.len()
        );

        let result = sew_faces(&a, &faces_a, &b, &faces_b, false, 1e-6);

        eprintln!(
            "Result: {} faces, {} half-edges, {} edges",
            result.topology.faces.len(),
            result.topology.half_edges.len(),
            result.topology.edges.len()
        );

        // Count half-edges without parent edges
        let mut orphan_count = 0;
        for (he_id, he) in &result.topology.half_edges {
            if he.loop_id.is_some() && he.edge.is_none() {
                let origin_pos = result.topology.vertices[he.origin].point;
                eprintln!(
                    "Orphan half-edge {:?}: origin={:?} pos=({:.2},{:.2},{:.2}), twin={:?}",
                    he_id, he.origin, origin_pos.x, origin_pos.y, origin_pos.z, he.twin
                );
                orphan_count += 1;
            }
        }

        assert_eq!(
            orphan_count, 0,
            "Found {} half-edges without parent edges",
            orphan_count
        );
    }
}
