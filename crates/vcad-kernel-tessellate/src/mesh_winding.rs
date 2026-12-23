//! How often a triangle mesh wraps around a point, for many points on
//! meshes of some 100,000 triangles.

use vcad_kernel_math::{Point3, Vec3};

use crate::TriangleMesh;

/// Triangles in a group that is not split any further.
const LEAF: usize = 8;

/// Half the solid angle of the triangle with corners `a`, `b`, `c`, seen from
/// the origin (Van Oosterom and Strackee 1983). Positive from behind.
fn half_angle([a, b, c]: [Vec3; 3]) -> f64 {
    let (la, lb, lc) = (a.norm(), b.norm(), c.norm());
    let over = a.dot(b.cross(c));
    let under = la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb;
    over.atan2(under)
}

fn vertex(mesh: &TriangleMesh, i: u32) -> Point3 {
    let v = &mesh.vertices[i as usize * 3..i as usize * 3 + 3];
    Point3::new(f64::from(v[0]), f64::from(v[1]), f64::from(v[2]))
}

/// How often the mesh wraps around `p`: the solid angles of all triangles
/// over 4π. 1 inside a closed mesh, 0 outside.
fn winding_number(mesh: &TriangleMesh, p: &Point3) -> f64 {
    let half_angles: f64 = (mesh.indices.as_chunks::<3>().0.iter())
        .map(|t| half_angle(t.map(|i| vertex(mesh, i) - *p)))
        .sum();
    half_angles / (2.0 * std::f64::consts::PI)
}

/// A mesh in nested groups of neighbouring triangles, so that a distant group
/// can be read off its outer edge instead of triangle by triangle.
///
/// # Why that is exact
///
/// The outer edge of a group is the sum of its triangles' directed edges, by
/// vertex index; what two triangles share in opposite directions cancels. The
/// fan from one corner of the group over that edge has the same outer edge, so
/// group minus fan is a closed surface, whatever the group looks like: open,
/// doubled, or with three triangles at an edge. It lies in the group's box,
/// which is convex, and a closed surface does not wrap around a point outside
/// a convex body that holds it. So from there group and fan count the same.
///
/// # Rounding
///
/// Let u = 2⁻⁵³. Vertices are `f32` and exact here, so a corner relative to
/// the point is off by u of its length. Followed through, and with
/// V = |a||b||c|: a length is off by 3.5 u, `over` by 10.1 u V and `under` by
/// 50 u V, together less than 64 u V, second order included.
///
/// `over`² + `under`² = 2 V² (1 + cos α)(1 + cos β)(1 + cos γ), with the angles
/// the three edges are seen under. A group is only taken as one from at least
/// a quarter of its box's diagonal away. An edge in the box is then seen under
/// at most 2 atan 2, so 1 + cos ≥ 0.4 and √(`over`² + `under`²) ≥ 0.357 V.
/// Turning a vector of that length by an error of 64 u V changes its angle by
/// at most π/2 · 64 / 0.357 u, with `atan2`'s own rounding less than 290 u.
/// The angle cannot jump from π to -π: the box is seen under less than
/// 0.76 · 2π.
///
/// Compared with the sum over all n triangles, triangles that are not taken in
/// a group give the very same terms. The others, and the at most n fan
/// triangles in their place, are off by 290 u each. Adding up at most n terms
/// of at most π costs at most n² π u per sum, in any order. Over 2π that is
/// less than (93 n + n²) u, see [`GroupedMesh::rounding`].
pub(crate) struct GroupedMesh<'m> {
    mesh: &'m TriangleMesh,
    /// Triangles, those of a group side by side.
    order: Vec<u32>,
    /// Outer edges of all groups, with how often they count.
    edges: Vec<(u32, u32, i32)>,
    groups: Vec<Group>,
}

struct Group {
    lo: [f64; 3],
    hi: [f64; 3],
    /// Range in `order`.
    triangles: (u32, u32),
    /// Range in `edges`, if the fan is shorter than the group.
    edges: Option<(u32, u32)>,
    /// The second of its two parts; the first comes right after the group.
    second: Option<u32>,
}

impl<'m> GroupedMesh<'m> {
    pub(crate) fn new(mesh: &'m TriangleMesh) -> Self {
        let n = mesh.indices.len() / 3;
        let mut grouped = Self {
            mesh,
            order: (0..n as u32).collect(),
            edges: Vec::new(),
            groups: Vec::new(),
        };
        if n > 0 {
            let centers: Vec<[f32; 3]> = (mesh.indices.as_chunks::<3>().0.iter())
                .map(|t| {
                    std::array::from_fn(|k| {
                        t.iter().map(|&i| mesh.vertices[i as usize * 3 + k]).sum()
                    })
                })
                .collect();
            grouped.group(0, n, &centers);
        }
        grouped
    }

    fn triangle(&self, at: usize) -> [u32; 3] {
        let t = self.order[at] as usize * 3;
        [0, 1, 2].map(|k| self.mesh.indices[t + k])
    }

    /// Adds the group of `order[from..to]` with all its parts. Returns its
    /// outer edge as (lower index, higher index, times forward less times
    /// backward), sorted.
    fn group(&mut self, from: usize, to: usize, centers: &[[f32; 3]]) -> Vec<(u32, u32, i32)> {
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for at in from..to {
            for i in self.triangle(at) {
                let v = vertex(self.mesh, i);
                for (k, x) in [v.x, v.y, v.z].into_iter().enumerate() {
                    lo[k] = lo[k].min(x);
                    hi[k] = hi[k].max(x);
                }
            }
        }
        let me = self.groups.len();
        self.groups.push(Group {
            lo,
            hi,
            triangles: (from as u32, to as u32),
            edges: None,
            second: None,
        });
        let mut all = Vec::new();
        if to - from <= LEAF {
            for at in from..to {
                let [a, b, c] = self.triangle(at);
                for (a, b) in [(a, b), (b, c), (c, a)] {
                    all.push((a.min(b), a.max(b), (a < b) as i32 - (a > b) as i32));
                }
            }
        } else {
            let k = (0..3)
                .max_by(|&i, &j| (hi[i] - lo[i]).total_cmp(&(hi[j] - lo[j])))
                .unwrap_or(0);
            let mid = (from + to) / 2;
            self.order[from..to].select_nth_unstable_by(mid - from, |&s, &t| {
                centers[s as usize][k].total_cmp(&centers[t as usize][k])
            });
            all = self.group(from, mid, centers);
            self.groups[me].second = Some(self.groups.len() as u32);
            all.append(&mut self.group(mid, to, centers));
        }
        all.sort_by_key(|&(a, b, _)| (a, b));
        all.dedup_by(|next, kept| {
            let same = (next.0, next.1) == (kept.0, kept.1);
            if same {
                kept.2 += next.2;
            }
            same
        });
        all.retain(|e| e.2 != 0);
        let fan: u64 = all.iter().map(|e| u64::from(e.2.unsigned_abs())).sum();
        if fan < (to - from) as u64 {
            let start = self.edges.len() as u32;
            self.edges.extend_from_slice(&all);
            self.groups[me].edges = Some((start, self.edges.len() as u32));
        }
        all
    }

    /// Same number as [`winding_number`], but for [`Self::rounding`].
    fn winding_number(&self, p: &Point3) -> f64 {
        let seen = |i: u32| vertex(self.mesh, i) - *p;
        let mut half_angles = 0.0;
        let mut open: Vec<u32> = Vec::with_capacity(64);
        open.extend((!self.groups.is_empty()).then_some(0));
        while let Some(at) = open.pop() {
            let g = &self.groups[at as usize];
            if let Some((from, to)) = g.edges.filter(|_| g.is_distant(p)) {
                let tip = seen(self.triangle(g.triangles.0 as usize)[0]);
                for &(a, b, times) in &self.edges[from as usize..to as usize] {
                    half_angles += f64::from(times) * half_angle([tip, seen(a), seen(b)]);
                }
            } else if let Some(second) = g.second {
                open.extend([second, at + 1]);
            } else {
                for t in g.triangles.0..g.triangles.1 {
                    half_angles += half_angle(self.triangle(t as usize).map(seen));
                }
            }
        }
        half_angles / (2.0 * std::f64::consts::PI)
    }

    /// Most that the two winding numbers can differ by, see the type's docs.
    /// 5e-6 for 200,000 triangles.
    fn rounding(&self) -> f64 {
        let n = self.order.len() as f64;
        n * (n + 128.0) * (f64::EPSILON / 2.0)
    }

    /// Is the winding number at `p` within 0.25 of `target`? Always the answer
    /// that adding up all triangles gives: where rounding could turn it, that
    /// is what decides.
    fn reads(&self, p: &Point3, target: f64) -> bool {
        let off = (self.winding_number(p) - target).abs();
        if (off - 0.25).abs() > self.rounding() {
            return off < 0.25;
        }
        (winding_number(self.mesh, p) - target).abs() < 0.25
    }

    /// Does the surface as a whole put `hi` clearly outside and `lo` clearly
    /// inside? Decided by the winding number, which a crack shifts only by the
    /// crack's own small share, where it flips the parity of a ray.
    ///
    /// A wall through material reads 0.5 and 1.5 on its two sides, a floating
    /// flap -0.5 and 0.5, and a doubled wall 0 and 2, so none of them passes.
    pub(crate) fn separates_solid_from_void(&self, hi: &Point3, lo: &Point3) -> bool {
        self.reads(hi, 0.0) && self.reads(lo, 1.0)
    }
}

impl Group {
    /// Is `p` outside the box, by at least a quarter of its diagonal?
    fn is_distant(&self, p: &Point3) -> bool {
        let (mut gap, mut diagonal) = (0.0, 0.0);
        for (k, x) in [p.x, p.y, p.z].into_iter().enumerate() {
            gap += (self.lo[k] - x).max(x - self.hi[k]).max(0.0).powi(2);
            diagonal += (self.hi[k] - self.lo[k]).powi(2);
        }
        gap > 0.0 && 16.0 * gap >= diagonal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evenly spread numbers from 0 to 1, the same in every run.
    fn random() -> impl FnMut() -> f64 {
        let mut seed = 12345u64;
        move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64
        }
    }

    /// A ball of radius 10, outward, from `n` × 2`n` fields.
    fn ball(n: u32) -> TriangleMesh {
        let mut m = TriangleMesh::new();
        for i in 0..=n {
            for j in 0..2 * n {
                let (s, t) = (
                    i as f32 / n as f32 * 3.141_592_7,
                    j as f32 / n as f32 * 3.141_592_7,
                );
                m.vertices.extend([
                    10.0 * s.sin() * t.cos(),
                    10.0 * s.sin() * t.sin(),
                    10.0 * s.cos(),
                ]);
            }
        }
        for i in 0..n {
            for j in 0..2 * n {
                let k = (j + 1) % (2 * n);
                let [a, b, c, d] =
                    [(i, j), (i + 1, j), (i + 1, k), (i, k)].map(|(i, j)| 2 * n * i + j);
                m.indices.extend([a, b, c, a, c, d]);
            }
        }
        m
    }

    /// Both sums at points all around, on the surface and far away.
    fn compare(m: &TriangleMesh, what: &str) {
        let grouped = GroupedMesh::new(m);
        assert!(grouped.rounding() < 1e-6);
        let mut rnd = random();
        for i in 0..600 {
            let p = if i % 2 == 0 {
                Point3::new(
                    rnd() * 40.0 - 20.0,
                    rnd() * 40.0 - 20.0,
                    rnd() * 40.0 - 20.0,
                )
            } else {
                let t = (rnd() * (m.indices.len() / 3) as f64) as usize * 3;
                let [a, b, c] = [0, 1, 2].map(|k| vertex(m, m.indices[t + k]));
                let d = rnd() * 2e-3 - 1e-3;
                Point3::new(
                    (a.x + b.x + c.x) / 3.0 + d,
                    (a.y + b.y + c.y) / 3.0,
                    (a.z + b.z + c.z) / 3.0 + d,
                )
            };
            let (one_by_one, fans) = (winding_number(m, &p), grouped.winding_number(&p));
            assert!(
                (one_by_one - fans).abs() <= grouped.rounding(),
                "{what}: {one_by_one} and {fans} at {p:?}"
            );
            for target in [0.0, 1.0] {
                let reads = (one_by_one - target).abs() < 0.25;
                assert_eq!(grouped.reads(&p, target), reads, "{what} at {p:?}");
            }
        }
    }

    #[test]
    fn fans_give_the_sum_over_all_triangles() {
        let closed = ball(24);
        compare(&closed, "closed");

        let mut open = closed.clone();
        open.indices.drain(300..900);
        compare(&open, "with a hole");

        // Every seventh triangle gone: the outer edges run everywhere.
        let mut sieve = closed.clone();
        sieve.indices = (closed.indices.chunks(21))
            .flat_map(|c| &c[..18.min(c.len())])
            .copied()
            .collect();
        compare(&sieve, "with many holes");

        let mut doubled = closed.clone();
        doubled.indices.extend(closed.indices[600..1500].to_vec());
        compare(&doubled, "partly doubled");

        let mut folded = closed.clone();
        folded.indices.extend(
            closed.indices[600..1500]
                .chunks(3)
                .flat_map(|t| [t[0], t[2], t[1]]),
        );
        compare(&folded, "partly doubled, the other way round");

        // A wall from the axis to the surface: three triangles at its edge.
        let mut finned = closed.clone();
        let center = (finned.vertices.len() / 3) as u32;
        finned.vertices.extend([0.0; 3]);
        finned
            .indices
            .extend((0..24).flat_map(|i| [center, 48 * i, 48 * (i + 1)]));
        compare(&finned, "with three triangles at an edge");

        compare(
            &TriangleMesh {
                indices: closed.indices[..3].to_vec(),
                ..closed
            },
            "one triangle",
        );
    }

    /// The fans must really be used, or the test above says nothing.
    #[test]
    fn a_distant_part_is_read_off_its_outer_edge() {
        let mut half = ball(24);
        half.indices.truncate(half.indices.len() / 2);
        let grouped = GroupedMesh::new(&half);
        let (from, to) = grouped.groups[0].edges.expect("fan of the whole mesh");
        // 48 at the equator, and 48 without length at the pole.
        assert_eq!(to - from, 96, "outer edge of half a ball");
        assert!(grouped.groups[0].is_distant(&Point3::new(0.0, 0.0, -20.0)));
        assert!(!grouped.groups[0].is_distant(&Point3::new(0.0, 0.0, 1.0)));
        assert!(!grouped.groups[0].is_distant(&Point3::new(0.0, 0.0, -1.0)));
    }

    #[test]
    fn winding_number_inside_and_outside() {
        let m = ball(24);
        assert!((winding_number(&m, &Point3::new(1.0, 1.0, 1.0)) - 1.0).abs() < 1e-9);
        assert!(winding_number(&m, &Point3::new(15.0, 1.0, 1.0)).abs() < 1e-9);
    }
}
