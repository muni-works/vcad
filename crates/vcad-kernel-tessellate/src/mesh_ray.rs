//! Ray-parity point classification and membrane removal for triangle
//! meshes.
//!
//! Moved here from `vcad-kernel-booleans::mesh` so the tessellation repair
//! pipeline can classify its own output; the booleans crate re-exports
//! everything for its callers.

use vcad_kernel_math::hash::HashMap;

use vcad_kernel_math::Point3;

use crate::mesh_winding::GroupedMesh;
use crate::TriangleMesh;

/// Test if a point is inside a closed triangle mesh using ray casting with exact predicates.
///
/// Uses Shewchuk's exact orient3d predicate to robustly handle boundary cases where
/// the query point is exactly on a triangle plane. Uses a slightly tilted ray direction
/// to avoid edge/vertex hits in the common case, with exact predicates as fallback.
///
/// Casts a ray along a tilted direction. Odd crossing count = inside, even = outside.
pub fn point_in_mesh(point: &Point3, mesh: &TriangleMesh) -> bool {
    let mut crossings = 0u32;
    for t in 0..mesh.indices.len() / 3 {
        match ray_triangle(point, mesh, t) {
            RayHit::OnBoundary => return true,
            RayHit::Cross => crossings += 1,
            RayHit::Miss => {}
        }
    }
    crossings % 2 == 1
}

/// Slightly tilted ray direction, so the cast avoids hitting edges/vertices
/// exactly. The exact predicates in [`ray_triangle`] handle what's left.
const RAY_DIR: [f64; 3] = [1.0, 1e-7, 1.3e-7];

/// Outcome of casting the [`RAY_DIR`] ray from a point at one triangle.
enum RayHit {
    /// No forward crossing.
    Miss,
    /// One forward crossing — flips the parity.
    Cross,
    /// The point lies ON this triangle; the whole query answers `true`.
    OnBoundary,
}

/// Cast the fixed ray from `point` at triangle `tri` of `mesh`.
///
/// Factored out of [`point_in_mesh`] so the indexed path in [`MeshRayIndex`]
/// runs the *same* test on the candidates it keeps: the index may only ever
/// drop triangles that this function would have reported `Miss` for, so
/// crossing parity is identical either way.
#[inline]
fn ray_triangle(point: &Point3, mesh: &TriangleMesh, tri: usize) -> RayHit {
    use vcad_kernel_math::predicates::{orient3d, Sign};

    let verts = &mesh.vertices;
    let idx = |k: usize| mesh.indices[tri * 3 + k] as usize * 3;
    let (i0, i1, i2) = (idx(0), idx(1), idx(2));

    let v0 = [verts[i0] as f64, verts[i0 + 1] as f64, verts[i0 + 2] as f64];
    let v1 = [verts[i1] as f64, verts[i1 + 1] as f64, verts[i1 + 2] as f64];
    let v2 = [verts[i2] as f64, verts[i2 + 1] as f64, verts[i2 + 2] as f64];

    let ray_dir = RAY_DIR;

    // Möller-Trumbore ray-triangle intersection
    let edge1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
    let edge2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];

    // h = ray_dir × edge2
    let h = [
        ray_dir[1] * edge2[2] - ray_dir[2] * edge2[1],
        ray_dir[2] * edge2[0] - ray_dir[0] * edge2[2],
        ray_dir[0] * edge2[1] - ray_dir[1] * edge2[0],
    ];

    let a = edge1[0] * h[0] + edge1[1] * h[1] + edge1[2] * h[2];

    // Use exact orient3d to robustly check for degenerate cases
    if a.abs() < 1e-12 {
        // Ray nearly parallel to triangle - use exact predicate
        let p0 = Point3::new(v0[0], v0[1], v0[2]);
        let p1 = Point3::new(v1[0], v1[1], v1[2]);
        let p2 = Point3::new(v2[0], v2[1], v2[2]);

        // Check if query point is coplanar with triangle
        let sign = orient3d(point, &p0, &p1, &p2);
        if matches!(sign, Sign::Zero) && point_in_triangle_coplanar(point, &p0, &p1, &p2) {
            // Point on boundary - treat as inside (odd crossing)
            return RayHit::OnBoundary;
        }

        // The ray either misses the plane or pierces it somewhere this
        // routine has no robust intersection test for; either way it
        // contributes no counted crossing.
        return RayHit::Miss;
    }

    let f = 1.0 / a;
    let s = [point.x - v0[0], point.y - v0[1], point.z - v0[2]];

    let u = f * (s[0] * h[0] + s[1] * h[1] + s[2] * h[2]);
    if !(0.0..=1.0).contains(&u) {
        return RayHit::Miss;
    }

    // q = s × edge1
    let q = [
        s[1] * edge1[2] - s[2] * edge1[1],
        s[2] * edge1[0] - s[0] * edge1[2],
        s[0] * edge1[1] - s[1] * edge1[0],
    ];

    let v = f * (ray_dir[0] * q[0] + ray_dir[1] * q[1] + ray_dir[2] * q[2]);
    if v < 0.0 || u + v > 1.0 {
        return RayHit::Miss;
    }

    let t = f * (edge2[0] * q[0] + edge2[1] * q[1] + edge2[2] * q[2]);

    // Only count forward intersections (t > 0)
    if t > 1e-10 {
        RayHit::Cross
    } else {
        RayHit::Miss
    }
}

/// A reusable broadphase over one mesh for repeated [`point_in_mesh`] queries.
///
/// `point_in_mesh` scans every triangle, so classifying a whole solid costs
/// O(faces × triangles) — the reason a chain of cuts against one growing
/// subject costs quadratically more than a single batched cut: each cut
/// re-scans the entire accumulated mesh.
///
/// The cast ray is fixed at [`RAY_DIR`], essentially +X, so a triangle can
/// only be hit if the point's (y, z) falls in the triangle's (y, z) extent
/// and the triangle reaches forward of the point in x. Bucketing triangles
/// by their (y, z) box turns each query into a lookup of one or two cells.
///
/// The y/z window is widened by the ray's total transverse drift across the
/// mesh (`1.3e-7` per mm of x-span — about 1e-5 mm on a 100 mm part), so a
/// triangle the ray *does* reach can never be filtered out. Skipped
/// triangles are exactly those [`ray_triangle`] would have called `Miss`,
/// which is why the parity — and so the answer — is unchanged.
pub struct MeshRayIndex<'m> {
    mesh: &'m TriangleMesh,
    /// (y, z) grid origin, shared by every level.
    origin: (f64, f64),
    /// Grid levels, finest first; each level halves the previous one's
    /// resolution twice over. A triangle lives in the finest level where it
    /// covers at most [`MAX_CELLS_PER_TRI`] cells, so a long sliver (earcut
    /// across a plate full of holes) is bucketed coarsely instead of being
    /// tested on every query.
    levels: Vec<Level>,
    /// Largest x reached by each triangle — a triangle entirely behind the
    /// query point cannot produce a forward crossing.
    tri_max_x: Vec<f64>,
    /// Transverse drift of the ray across the mesh's full x-span.
    slack: (f64, f64),
}

/// One (y, z) bucket grid of a [`MeshRayIndex`].
struct Level {
    inv_cell: (f64, f64),
    dims: (usize, usize),
    /// Triangle indices per cell, row-major over (y, z).
    cells: Vec<Vec<u32>>,
}

impl Level {
    fn cell(&self, y: f64, z: f64, origin: (f64, f64)) -> (usize, usize) {
        let f = |v: f64, o: f64, inv: f64, n: usize| -> usize {
            (((v - o) * inv).floor().max(0.0) as usize).min(n - 1)
        };
        (
            f(y, origin.0, self.inv_cell.0, self.dims.0),
            f(z, origin.1, self.inv_cell.1, self.dims.1),
        )
    }
}

/// Above this many cells a single triangle moves to a coarser grid level rather
/// than being written into every cell it covers.
const MAX_CELLS_PER_TRI: usize = 64;

impl<'m> MeshRayIndex<'m> {
    /// Build an index over `mesh`. Costs one pass over the triangles.
    pub fn new(mesh: &'m TriangleMesh) -> Self {
        let n_tri = mesh.indices.len() / 3;
        let tri_box = |t: usize| {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for k in 0..3 {
                let i = mesh.indices[t * 3 + k] as usize * 3;
                for c in 0..3 {
                    let x = mesh.vertices[i + c] as f64;
                    lo[c] = lo[c].min(x);
                    hi[c] = hi[c].max(x);
                }
            }
            (lo, hi)
        };

        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut tri_max_x = Vec::with_capacity(n_tri);
        let mut boxes = Vec::with_capacity(n_tri);
        for t in 0..n_tri {
            let (tlo, thi) = tri_box(t);
            for c in 0..3 {
                lo[c] = lo[c].min(tlo[c]);
                hi[c] = hi[c].max(thi[c]);
            }
            tri_max_x.push(thi[0]);
            boxes.push((tlo, thi));
        }

        let span_x = if n_tri == 0 {
            0.0
        } else {
            (hi[0] - lo[0]).max(0.0)
        };
        let slack = (RAY_DIR[1] * span_x + 1e-9, RAY_DIR[2] * span_x + 1e-9);

        // Roughly one triangle per cell, capped so the grid stays small.
        let dim = ((n_tri as f64).sqrt().ceil() as usize).clamp(1, 256);
        let extent = |c: usize| {
            let e = hi[c] - lo[c];
            if e.is_finite() && e > 0.0 {
                e
            } else {
                1.0
            }
        };
        let origin = (
            if lo[1].is_finite() { lo[1] } else { 0.0 },
            if lo[2].is_finite() { lo[2] } else { 0.0 },
        );
        let mut levels = Vec::new();
        let mut d = dim;
        loop {
            levels.push(Level {
                inv_cell: (d as f64 / extent(1), d as f64 / extent(2)),
                dims: (d, d),
                cells: vec![Vec::new(); d * d],
            });
            if d == 1 {
                break;
            }
            d = (d / 4).max(1);
        }
        for (t, (tlo, thi)) in boxes.iter().enumerate() {
            // The coarsest level is a single cell, so every triangle fits
            // somewhere.
            for level in levels.iter_mut() {
                let (y0, z0) = level.cell(tlo[1], tlo[2], origin);
                let (y1, z1) = level.cell(thi[1], thi[2], origin);
                if (y1 - y0 + 1) * (z1 - z0 + 1) > MAX_CELLS_PER_TRI && level.dims.0 > 1 {
                    continue;
                }
                for cy in y0..=y1 {
                    for cz in z0..=z1 {
                        level.cells[cy * level.dims.1 + cz].push(t as u32);
                    }
                }
                break;
            }
        }
        levels.retain(|l| l.cells.iter().any(|c| !c.is_empty()));

        Self {
            mesh,
            origin,
            levels,
            tri_max_x,
            slack,
        }
    }

    /// The mesh this index was built over.
    pub fn mesh(&self) -> &'m TriangleMesh {
        self.mesh
    }

    /// Test whether `point` is inside the indexed mesh.
    ///
    /// Answers exactly what [`point_in_mesh`] would for the same mesh.
    pub fn contains(&self, point: &Point3) -> bool {
        if self.mesh.indices.is_empty() {
            return false;
        }
        // The ray leaves the point in +y/+z by at most `slack`; widen the
        // window by a hair on the near side too, so a triangle whose box
        // ends exactly at the point still qualifies.
        //
        // A triangle bucketed into several of the visited cells must be
        // counted once, or the parity flips. Gather, dedup, then test. (Each
        // triangle lives in exactly one level, so levels never overlap.)
        let mut cand: Vec<u32> = Vec::with_capacity(32);
        for level in &self.levels {
            let (y0, z0) = level.cell(point.y - 1e-9, point.z - 1e-9, self.origin);
            let (y1, z1) = level.cell(point.y + self.slack.0, point.z + self.slack.1, self.origin);
            let start = cand.len();
            for cy in y0..=y1 {
                for cz in z0..=z1 {
                    cand.extend_from_slice(&level.cells[cy * level.dims.1 + cz]);
                }
            }
            if y0 != y1 || z0 != z1 {
                cand[start..].sort_unstable();
                let mut tail = cand.split_off(start);
                tail.dedup();
                cand.extend(tail);
            }
        }

        let mut crossings = 0u32;
        for &t in &cand {
            // Behind the point: no forward crossing is possible.
            if self.tri_max_x[t as usize] < point.x {
                continue;
            }
            match ray_triangle(point, self.mesh, t as usize) {
                RayHit::OnBoundary => return true,
                RayHit::Cross => crossings += 1,
                RayHit::Miss => {}
            }
        }
        crossings % 2 == 1
    }
}

/// Check if point p is inside triangle (v0, v1, v2) when all are coplanar.
/// Uses exact orient3d predicates for robust edge tests.
fn point_in_triangle_coplanar(p: &Point3, v0: &Point3, v1: &Point3, v2: &Point3) -> bool {
    use vcad_kernel_math::predicates::orient3d;

    // Compute triangle normal
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let normal = e1.cross(e2);
    let normal_len = normal.norm();
    if normal_len < 1e-15 {
        return false; // Degenerate triangle
    }

    // Create a reference point above the plane
    let ref_pt = Point3::new(
        p.x + normal.x / normal_len,
        p.y + normal.y / normal_len,
        p.z + normal.z / normal_len,
    );

    // Test orientation against each edge
    let s0 = orient3d(p, v0, v1, &ref_pt);
    let s1 = orient3d(p, v1, v2, &ref_pt);
    let s2 = orient3d(p, v2, v0, &ref_pt);

    // Point is inside if all orientations are consistent (all ≥0 or all ≤0)
    let all_non_neg = !s0.is_negative() && !s1.is_negative() && !s2.is_negative();
    let all_non_pos = !s0.is_positive() && !s1.is_positive() && !s2.is_positive();

    all_non_neg || all_non_pos
}

/// Remove interior membrane triangles — facets with solid material on BOTH
/// sides.
///
/// A boolean that keeps an operand face inside the union of the two solids
/// (measured: `bore ∪ groove` retaining the bore wall segment that runs
/// through the groove cylinder) leaves a wall through solid material. Such
/// a membrane is invisible to volume checks, but any later difference that
/// opens a cavity across it exports it as a face spanning the opening —
/// the "bore looks open but slices closed" defect — and slicers report its
/// rim as non-manifold.
///
/// A triangle is a membrane when probes nudged off both its sides are
/// inside the mesh. The nudge scales with the triangle so a sliver's probe
/// stays in its own neighbourhood, and the whole check uses the same
/// parity classification the mesh boolean itself trusts. Removal can only
/// expose rims that the watertightness repair then re-pairs; triangles on
/// the true boundary always have one probe outside and are never touched.
pub fn remove_interior_membranes(mesh: &mut TriangleMesh) {
    if strip_membranes_once(mesh) {
        crate::repair_watertightness(mesh);
    }
}

/// A mesh turned so that the ray [`MeshRayIndex`] casts along +x runs along
/// `sign` · `axis` of the original. Turned and indexed on first use.
struct AxisView<'m> {
    mesh: &'m TriangleMesh,
    axis: usize,
    sign: f64,
    turned: &'m std::sync::OnceLock<TriangleMesh>,
    index: std::sync::OnceLock<MeshRayIndex<'m>>,
}

impl AxisView<'_> {
    fn index(&self) -> &MeshRayIndex<'_> {
        self.index.get_or_init(|| {
            MeshRayIndex::new(self.turned.get_or_init(|| {
                let mut m = TriangleMesh::new();
                m.indices = self.mesh.indices.clone();
                m.vertices = self.mesh.vertices.clone();
                for v in m.vertices.as_chunks_mut::<3>().0 {
                    v.rotate_left(self.axis);
                    v[0] *= self.sign as f32;
                }
                m
            }))
        })
    }

    fn point(&self, p: &Point3) -> Point3 {
        let mut v = [p.x, p.y, p.z];
        v.rotate_left(self.axis);
        Point3::new(self.sign * v[0], v[1], v[2])
    }
}

/// Below this many triangles the membrane probes run serially: the pass is
/// already fast, and booleans call it mid-pipeline from inside their own
/// parallel loops.
const PARALLEL_PROBE_MIN_TRIS: usize = 4096;

/// Triangles narrower than this (mm) have no side a probe could stand on: it is
/// the rounding of a stored coordinate of a part a few hundred millimetres big.
const FLAT_TRIANGLE_WIDTH: f64 = 2e-5;

/// One membrane-stripping pass; returns whether anything was removed.
///
/// Unlike [`remove_interior_membranes`] this does not run the
/// watertightness repair afterwards — for callers that run
/// [`crate::repair_watertightness`] themselves next (which strips again
/// on every round), so the repair is not paid for twice.
pub fn strip_membranes_once(mesh: &mut TriangleMesh) -> bool {
    let ntri = mesh.indices.len() / 3;
    if ntri == 0 {
        return false;
    }
    // A membrane's rim cannot pair cleanly, so a mesh whose every edge is
    // used exactly twice with balanced directions has none — skip the ray
    // casting entirely. (A sealed two-cell complex would slip through,
    // but the defects this pass exists for always break edge pairing.)
    {
        let mut counts: HashMap<(u32, u32), (u32, i32)> = HashMap::default();
        for t in mesh.indices.chunks(3) {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if a == b {
                    continue;
                }
                let e = counts.entry((a.min(b), a.max(b))).or_default();
                e.0 += 1;
                e.1 += if a < b { 1 } else { -1 };
            }
        }
        if counts.values().all(|&(n, net)| n == 2 && net == 0) {
            return false;
        }
    }
    let mut doomed = vec![false; ntri];
    {
        let index = MeshRayIndex::new(mesh);
        let meshes: [std::sync::OnceLock<TriangleMesh>; 5] = Default::default();
        let views: Vec<AxisView> = [(0, -1.0), (1, 1.0), (1, -1.0), (2, 1.0), (2, -1.0)]
            .into_iter()
            .zip(&meshes)
            .map(|((axis, sign), turned)| AxisView {
                mesh,
                axis,
                sign,
                turned,
                index: std::sync::OnceLock::new(),
            })
            .collect();
        let grouped = std::sync::OnceLock::new();
        let p = |i: u32| {
            let k = i as usize * 3;
            Point3::new(
                mesh.vertices[k] as f64,
                mesh.vertices[k + 1] as f64,
                mesh.vertices[k + 2] as f64,
            )
        };
        // Each triangle's verdict is independent of every other's, so the
        // probes run in parallel: on a large imported part this pass is the
        // whole tessellation cost (Voron 2.4: 80%+ of open time, a handful
        // of 100k-triangle parts each pinning one core for minutes).
        let classify = |(t, doom): (usize, &mut bool)| {
            let (a, b, c) = (
                p(mesh.indices[t * 3]),
                p(mesh.indices[t * 3 + 1]),
                p(mesh.indices[t * 3 + 2]),
            );
            let n = (b - a).cross(c - a);
            let nn = n.norm();
            let longest = (b - a).norm().max((c - b).norm()).max((a - c).norm());
            // Three corners in one line, as far as the stored coordinates
            // tell: such a triangle has no sides to probe. It is what holds
            // the edge of one neighbour to the two shorter edges of the
            // other, so taking it out would open the mesh.
            if nn < 1e-12 || nn < FLAT_TRIANGLE_WIDTH * longest {
                return;
            }
            let n = n / nn;
            // Same scaling rationale as the CSG classifier's probe_offset:
            // a fixed nudge overshoots a sliver's neighbourhood.
            let eps = (0.25 * (0.5 * nn).sqrt()).clamp(2e-6, 1e-3);
            let centroid = Point3::new(
                (a.x + b.x + c.x) / 3.0,
                (a.y + b.y + c.y) / 3.0,
                (a.z + b.z + c.z) / 3.0,
            );
            let hi = Point3::new(
                centroid.x + n.x * eps,
                centroid.y + n.y * eps,
                centroid.z + n.z * eps,
            );
            let lo = Point3::new(
                centroid.x - n.x * eps,
                centroid.y - n.y * eps,
                centroid.z - n.z * eps,
            );
            // Both sides solid → a wall through material. Both sides void
            // → a floating flap (measured: an un-notched annulus fragment
            // left spanning a slot mouth). Either way it is not boundary.
            let (hi_in, lo_in) = (index.contains(&hi), index.contains(&lo));
            // The parity comes from one ray, and a ray that slips through a
            // crack reads the wrong side along its whole length: measured on
            // a keyway that touches a bore, a crack a few µm wide condemned
            // 17 triangles of the keyway's floor, and the repair closed the
            // hole with a web across the slot. So rays go out the other five
            // ways too, and where one disagrees the whole surface decides.
            // One ray back is not enough: on a real part both met cracks for
            // 124 good triangles.
            if hi_in == lo_in {
                let agree = |v: &AxisView| {
                    let index = v.index();
                    index.contains(&v.point(&hi)) == hi_in && index.contains(&v.point(&lo)) == lo_in
                };
                *doom = views.iter().all(agree)
                    || !grouped
                        .get_or_init(|| GroupedMesh::new(mesh))
                        .separates_solid_from_void(&hi, &lo);
            }
        };
        if ntri >= PARALLEL_PROBE_MIN_TRIS {
            use rayon::prelude::*;
            doomed.par_iter_mut().enumerate().for_each(classify);
        } else {
            doomed.iter_mut().enumerate().for_each(classify);
        }
    }
    let doomed_count = doomed.iter().filter(|&&d| d).count();
    if doomed_count == 0 {
        return false;
    }
    // Membranes are a localized defect. When a large share of the mesh
    // classifies as "membrane", the real story is that the mesh is too
    // open for parity to mean anything (a mid-pipeline wall fragment, an
    // imported open shell) — removing anything on that evidence would
    // gut it. Bail instead.
    if doomed_count * 10 > ntri {
        return false;
    }
    let tagged = mesh.face_kinds.len() == ntri;
    let ids_tagged = mesh.face_ids.len() == ntri;
    let mut indices = Vec::with_capacity(mesh.indices.len());
    let mut kinds = Vec::new();
    let mut ids = Vec::new();
    for (t, doom) in doomed.iter().enumerate() {
        if !doom {
            indices.extend_from_slice(&mesh.indices[t * 3..t * 3 + 3]);
            if tagged {
                kinds.push(mesh.face_kinds[t]);
            }
            if ids_tagged {
                ids.push(mesh.face_ids[t]);
            }
        }
    }
    mesh.indices = indices;
    if ids_tagged {
        mesh.face_ids = ids;
    }
    if tagged {
        mesh.face_kinds = kinds;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Append a closed axis-aligned box (12 triangles, outward winding).
    fn push_box(m: &mut TriangleMesh, lo: [f32; 3], hi: [f32; 3]) {
        let base = (m.vertices.len() / 3) as u32;
        for i in 0..8u32 {
            m.vertices.push(if i & 1 == 0 { lo[0] } else { hi[0] });
            m.vertices.push(if i & 2 == 0 { lo[1] } else { hi[1] });
            m.vertices.push(if i & 4 == 0 { lo[2] } else { hi[2] });
        }
        let quads = [
            [0, 2, 3, 1], // -z
            [4, 5, 7, 6], // +z
            [0, 1, 5, 4], // -y
            [2, 6, 7, 3], // +y
            [0, 4, 6, 2], // -x
            [1, 3, 7, 5], // +x
        ];
        for q in quads {
            m.indices.extend([base + q[0], base + q[1], base + q[2]]);
            m.indices.extend([base + q[0], base + q[2], base + q[3]]);
        }
    }

    /// Eight blocks beside each other. The first has a crack in its +x side,
    /// 10 µm high along the whole edge to the top.
    fn cracked_block() -> TriangleMesh {
        let mut m = TriangleMesh::new();
        for i in 0..8 {
            let y = 20.0 * i as f32;
            push_box(&mut m, [0.0, y, 0.0], [40.0, y + 10.0, 10.0]);
        }
        let base = (m.vertices.len() / 3) as u32;
        m.vertices.extend([40.0, 0.0, 9.99, 40.0, 10.0, 9.99]);
        for i in &mut m.indices[30..36] {
            *i = match *i {
                5 => base,
                7 => base + 1,
                other => other,
            };
        }
        m
    }

    /// Rays along x that leave through the crack miss the +x side, and used
    /// to condemn the top, up to 40 mm away from it.
    #[test]
    fn a_crack_does_not_cost_the_surface_behind_it() {
        let mut m = cracked_block();
        // Just below the top: the ray goes through the crack.
        assert!(!MeshRayIndex::new(&m).contains(&Point3::new(5.0, 3.0, 9.999)));
        let before = m.indices.clone();
        assert!(!strip_membranes_once(&mut m), "real surface was removed");
        assert_eq!(m.indices, before);
    }

    /// The second opinion must not save what the step is there for: a doubled
    /// wall through the material, whichever way its two sheets face.
    #[test]
    fn walls_through_material_still_go() {
        for back in [[0, 2, 1], [0, 1, 2]] {
            let mut m = cracked_block();
            let surface = m.indices.clone();
            let base = (m.vertices.len() / 3) as u32;
            m.vertices
                .extend([20.0, 1.0, 1.0, 20.0, 9.0, 1.0, 20.0, 5.0, 9.0]);
            m.indices.extend([base, base + 1, base + 2]);
            m.indices.extend(back.map(|k| base + k));
            assert!(strip_membranes_once(&mut m));
            assert_eq!(m.indices, surface, "{back:?}");
        }
    }

    /// The multi-level index must answer exactly what the brute-force scan
    /// does — including for huge triangles that land in coarse levels (a big
    /// slab's faces) mixed with thousands of small ones.
    #[test]
    fn index_matches_brute_force_with_coarse_levels() {
        let mut m = TriangleMesh::new();
        push_box(&mut m, [-50.0, -50.0, -5.0], [50.0, 50.0, 5.0]);
        let mut seed = 12345u64;
        let mut rnd = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as f64 / (1u64 << 31) as f64) as f32
        };
        for _ in 0..900 {
            let c = [
                rnd() * 140.0 - 70.0,
                rnd() * 140.0 - 70.0,
                rnd() * 30.0 - 15.0,
            ];
            let s = 0.2 + rnd();
            push_box(&mut m, [c[0], c[1], c[2]], [c[0] + s, c[1] + s, c[2] + s]);
        }
        let index = MeshRayIndex::new(&m);
        assert!(
            index.levels.len() > 1,
            "the slab faces must use a coarse level"
        );
        for _ in 0..4000 {
            let p = Point3::new(
                (rnd() * 160.0 - 80.0) as f64,
                (rnd() * 160.0 - 80.0) as f64,
                (rnd() * 40.0 - 20.0) as f64,
            );
            assert_eq!(index.contains(&p), point_in_mesh(&p, &m), "at {p:?}");
        }
    }
}
