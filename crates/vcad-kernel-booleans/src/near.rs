//! A search tree over a mesh's triangles, for "which triangles does this line
//! meet" and "how far is the nearest one". Gives what going through all
//! triangles gives.

use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_tessellate::TriangleMesh;

/// Triangles per leaf.
const LEAF: usize = 6;

struct Node {
    lo: [f64; 3],
    hi: [f64; 3],
    /// Leaf: the triangles `first..first + count`. Otherwise `count` is 0 and
    /// the children are the next node and node `first`.
    first: usize,
    count: usize,
}

/// The triangles of a mesh and the tree over them.
pub(crate) struct NearTriangles {
    tris: Vec<[Point3; 3]>,
    nodes: Vec<Node>,
}

fn coordinates(p: &Point3) -> [f64; 3] {
    [p.x, p.y, p.z]
}

fn bounds<'a>(points: impl Iterator<Item = &'a Point3>) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in points {
        for (k, v) in coordinates(p).into_iter().enumerate() {
            lo[k] = lo[k].min(v);
            hi[k] = hi[k].max(v);
        }
    }
    (lo, hi)
}

impl NearTriangles {
    pub(crate) fn new(mesh: &TriangleMesh) -> Self {
        let mut tris = triangles(mesh);
        let mut nodes = Vec::with_capacity(tris.len() / 2 + 1);
        if !tris.is_empty() {
            let count = tris.len();
            build(&mut tris, 0, count, &mut nodes);
        }
        Self { tris, nodes }
    }

    /// Calls `visit` for every triangle whose box the box `lo..hi` meets, and
    /// for some others.
    fn in_box(&self, lo: [f64; 3], hi: [f64; 3], mut visit: impl FnMut(&[Point3; 3])) {
        let mut stack = vec![0];
        while let Some(i) = stack.pop() {
            let Some(node) = self.nodes.get(i) else {
                continue;
            };
            if (0..3).any(|k| node.lo[k] > hi[k] || node.hi[k] < lo[k]) {
                continue;
            }
            if node.count > 0 {
                let leaf = &self.tris[node.first..node.first + node.count];
                leaf.iter().for_each(&mut visit);
            } else {
                stack.extend([i + 1, node.first]);
            }
        }
    }

    /// Where along `p + t d`, `0 < t < 1`, the triangles are met, in no
    /// particular order.
    pub(crate) fn crossings(&self, p: &Point3, d: &Vec3, found: &mut Vec<f64>) {
        let (lo, hi) = bounds([*p, *p + *d].iter());
        self.in_box(lo, hi, |t| found.extend(crossing(p, d, t)));
    }

    /// The distance from `p` to the nearest triangle; infinite if there is none.
    pub(crate) fn distance(&self, p: &Point3) -> f64 {
        let away = |i: usize| {
            let c = coordinates(p);
            let node = &self.nodes[i];
            let gap = |k: usize| (node.lo[k] - c[k]).max(c[k] - node.hi[k]).max(0.0);
            (0..3).map(|k| gap(k).powi(2)).sum::<f64>().sqrt()
        };
        let mut best = f64::INFINITY;
        let mut stack = Vec::new();
        if !self.nodes.is_empty() {
            stack.push((away(0), 0));
        }
        while let Some((far, i)) = stack.pop() {
            if far >= best {
                continue;
            }
            let node = &self.nodes[i];
            if node.count > 0 {
                for [a, b, c] in &self.tris[node.first..node.first + node.count] {
                    best = best.min(crate::classify::point_triangle_dist(p, a, b, c));
                }
                continue;
            }
            let (near, other) = ((away(i + 1), i + 1), (away(node.first), node.first));
            // The nearer one last, so that it is looked at first.
            if near.0 <= other.0 {
                stack.extend([other, near]);
            } else {
                stack.extend([near, other]);
            }
        }
        best
    }
}

/// The corners of every triangle.
pub(crate) fn triangles(mesh: &TriangleMesh) -> Vec<[Point3; 3]> {
    let point = |i: u32| {
        let v = &mesh.vertices[i as usize * 3..i as usize * 3 + 3];
        Point3::new(f64::from(v[0]), f64::from(v[1]), f64::from(v[2]))
    };
    let tris = mesh.indices.as_chunks::<3>().0;
    tris.iter().map(|t| t.map(point)).collect()
}

fn build(tris: &mut [[Point3; 3]], first: usize, count: usize, nodes: &mut Vec<Node>) {
    let part = &mut tris[first..first + count];
    let (lo, hi) = bounds(part.iter().flatten());
    let at = nodes.len();
    nodes.push(Node {
        lo,
        hi,
        first,
        count,
    });
    if count <= LEAF {
        return;
    }
    let middle = |t: &[Point3; 3], k: usize| t.iter().map(|p| coordinates(p)[k]).sum::<f64>();
    let spread = |k: usize| {
        let (lo, hi) = part.iter().fold((f64::MAX, f64::MIN), |(lo, hi), t| {
            (lo.min(middle(t, k)), hi.max(middle(t, k)))
        });
        hi - lo
    };
    let axis = (0..3)
        .max_by(|a, b| spread(*a).total_cmp(&spread(*b)))
        .unwrap_or(0);
    let half = count / 2;
    part.select_nth_unstable_by(half, |a, b| middle(a, axis).total_cmp(&middle(b, axis)));
    build(tris, first, half, nodes);
    nodes[at].count = 0;
    nodes[at].first = nodes.len();
    build(tris, first + half, count - half, nodes);
}

/// Where along `p + t d`, `0 < t < 1`, the triangle is met.
fn crossing(p: &Point3, d: &Vec3, [a, b, c]: &[Point3; 3]) -> Option<f64> {
    let (s, e) = (coordinates(p), coordinates(&(*p + *d)));
    let v = [a, b, c].map(coordinates);
    for k in 0..3 {
        if s[k].max(e[k]) < v[0][k].min(v[1][k]).min(v[2][k])
            || s[k].min(e[k]) > v[0][k].max(v[1][k]).max(v[2][k])
        {
            return None;
        }
    }
    let (u, v) = (*b - *a, *c - *a);
    let h = d.cross(v);
    let det = u.dot(h);
    if det.abs() < 1e-14 {
        return None;
    }
    let s = *p - *a;
    let x = s.dot(h) / det;
    let g = s.cross(u);
    let y = d.dot(g) / det;
    let t = v.dot(g) / det;
    (x >= 0.0 && y >= 0.0 && x + y <= 1.0 && t > 0.0 && t < 1.0).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_finds_what_all_triangles_give() {
        let ball = vcad_kernel_primitives::make_sphere(10.0, 32);
        let mesh = vcad_kernel_tessellate::tessellate_brep(&ball, 32);
        let (tree, all) = (NearTriangles::new(&mesh), triangles(&mesh));
        // Any spread of points in and around the ball will do.
        let at = |i: usize| {
            let v = |s: f64| (i as f64 * s).fract() * 26.0 - 13.0;
            Point3::new(v(0.618034), v(0.754878), v(0.569840))
        };
        for i in 0..400 {
            let (p, q) = (at(i), at(i + 7));
            let want = all
                .iter()
                .map(|[a, b, c]| crate::classify::point_triangle_dist(&p, a, b, c))
                .fold(f64::INFINITY, f64::min);
            assert_eq!(tree.distance(&p), want);
            let d = q - p;
            let mut got = Vec::new();
            tree.crossings(&p, &d, &mut got);
            let mut want: Vec<f64> = all.iter().filter_map(|t| crossing(&p, &d, t)).collect();
            got.sort_by(f64::total_cmp);
            want.sort_by(f64::total_cmp);
            assert_eq!(got, want);
        }
        assert!(NearTriangles::new(&TriangleMesh::new())
            .distance(&at(1))
            .is_infinite());
    }
}
