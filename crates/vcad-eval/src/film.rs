//! Does a part have a film: faces back to back with no material between them?
//!
//! Such a part is closed and has the right volume, so neither check sees the
//! film. It can be a fault in the surface that closes an opening, or drawn that
//! way, where a keyway only touches the bore. The CLI names it; nothing is
//! refused for it.
//!
//! Two faces back to back are only a film if there is nothing on either side.
//! With material on both sides they are left over from a join and don't change
//! the shape; with material on one side they are a crease in the surface.

use std::cmp::Ordering;
use std::fmt;

use vcad_ir::Document;
use vcad_kernel_math::hash::HashMap;

use crate::closed::{named_meshes, short};
use crate::EvaluatedScene;

/// Faces of a part lying back to back with nothing on either side.
#[derive(Debug, Clone, PartialEq)]
pub struct Film {
    /// Name of the part.
    pub name: String,
    /// Area of the film in mm², from samples.
    pub area: f64,
    /// A place inside the largest piece.
    pub at: [f64; 3],
}

impl fmt::Display for Film {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, z] = self.at.map(short);
        write!(
            f,
            "'{}' has faces back to back with no material between them, about {} mm², at ({x}, {y}, {z})",
            self.name,
            (self.area * 100.0).round() / 100.0,
        )
    }
}

/// How far two faces may lie apart to count as one plane (mm).
const PLANE: f64 = 0.02;
/// Steps of the normal per unit when triangles are sorted into planes.
const NORMAL: f64 = 500.0;
/// Films smaller than this are left out (mm²).
const SMALLEST: f64 = 0.01;
/// How far from the faces to look for material (mm).
const BESIDE: f64 = 0.06;
/// Look beside this many pieces at most, the largest first.
const PIECES: usize = 200;

/// One triangle seen along the main axis of its plane.
struct Flat {
    corners: [[f64; 2]; 3],
    /// Faces along the axis.
    up: bool,
    area: f64,
    /// Its corners in space.
    points: [[f64; 3]; 3],
}

impl Flat {
    fn at(&self, s: f64, t: f64) -> [f64; 2] {
        let [a, b, c] = self.corners;
        [0, 1].map(|k| a[k] * (1.0 - s - t) + b[k] * s + c[k] * t)
    }

    fn covers(&self, p: [f64; 2]) -> bool {
        let [a, b, c] = self.corners;
        let side = |a: [f64; 2], b: [f64; 2]| {
            (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
        };
        let s = [side(a, b), side(b, c), side(c, a)];
        s.iter().all(|&v| v > 1e-9) || s.iter().all(|&v| v < -1e-9)
    }

    fn range(&self, k: usize) -> (f64, f64) {
        let v = self.corners.map(|c| c[k]);
        (
            v.into_iter().fold(f64::INFINITY, f64::min),
            v.into_iter().fold(f64::NEG_INFINITY, f64::max),
        )
    }
}

type Plane = (usize, [i64; 3], i64);

fn flatten(points: [[f64; 3]; 3]) -> Option<(Plane, Flat)> {
    let [a, b, c] = points;
    let (u, v) = (
        [0, 1, 2].map(|k| b[k] - a[k]),
        [0, 1, 2].map(|k| c[k] - a[k]),
    );
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = n.iter().map(|x| x * x).sum::<f64>().sqrt();
    if length < 1e-6 {
        return None;
    }
    let axis = (0..3).max_by(|&i, &j| n[i].abs().total_cmp(&n[j].abs()))?;
    let up = n[axis] > 0.0;
    let unit = n.map(|x| if up { x / length } else { -x / length });
    let offset: f64 = (0..3).map(|k| unit[k] * a[k]).sum();
    let (x, y) = ((axis + 1) % 3, (axis + 2) % 3);
    let plane = (
        axis,
        unit.map(|v| (v * NORMAL).round() as i64),
        (offset / PLANE).round() as i64,
    );
    let flat = Flat {
        corners: points.map(|p| [p[x], p[y]]),
        up,
        area: length / 2.0,
        points,
    };
    Some((plane, flat))
}

/// Triangles sorted into the squares of a grid they reach into.
struct Grid<'a> {
    cell: f64,
    squares: HashMap<(i64, i64), Vec<&'a Flat>>,
    /// Those that reach into too many squares.
    wide: Vec<&'a Flat>,
}

impl<'a> Grid<'a> {
    fn new(flats: &[&'a Flat]) -> Self {
        let mean = flats.iter().map(|f| f.area).sum::<f64>() / flats.len() as f64;
        let cell = (2.0 * mean.sqrt()).max(0.5);
        let mut grid = Grid {
            cell,
            squares: HashMap::default(),
            wide: Vec::new(),
        };
        for &f in flats {
            let [x, y] = [0, 1].map(|k| {
                let (lo, hi) = f.range(k);
                ((lo / cell).floor() as i64, (hi / cell).floor() as i64)
            });
            if (x.1 - x.0 + 1).saturating_mul(y.1 - y.0 + 1) > 4000 {
                grid.wide.push(f);
                continue;
            }
            for i in x.0..=x.1 {
                for j in y.0..=y.1 {
                    grid.squares.entry((i, j)).or_default().push(f);
                }
            }
        }
        grid
    }

    /// How many triangles cover `p`, facing up and facing down.
    fn layers(&self, p: [f64; 2]) -> (usize, usize) {
        let square = [0, 1].map(|k| (p[k] / self.cell).floor() as i64);
        let here = self.squares.get(&(square[0], square[1]));
        here.into_iter()
            .flatten()
            .chain(&self.wide)
            .filter(|f| f.covers(p))
            .fold(
                (0, 0),
                |(up, down), f| {
                    if f.up {
                        (up + 1, down)
                    } else {
                        (up, down + 1)
                    }
                },
            )
    }
}

/// Two layers of a mesh lying on each other.
struct Doubled {
    area: f64,
    at: [f64; 3],
    normal: [f64; 3],
}

/// Find the film of one triangle mesh.
pub fn film(name: &str, positions: &[f32], indices: &[u32]) -> Option<Film> {
    let point = |i: u32| {
        let i = i as usize * 3;
        [positions[i], positions[i + 1], positions[i + 2]].map(f64::from)
    };
    let triangles: Vec<_> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| t.map(point))
        .collect();
    let mut pieces = doubled_pieces(&triangles);
    pieces.sort_by(|a, b| {
        b.area
            .total_cmp(&a.area)
            .then_with(|| a.at.partial_cmp(&b.at).unwrap_or(Ordering::Equal))
    });
    pieces.truncate(PIECES);
    pieces.retain(|p| {
        [BESIDE, -BESIDE]
            .iter()
            .all(|d| !inside(&triangles, [0, 1, 2].map(|k| p.at[k] + d * p.normal[k])))
    });
    let area = pieces.iter().map(|p| p.area).sum();
    (area >= SMALLEST).then(|| Film {
        name: name.to_string(),
        area,
        at: pieces[0].at,
    })
}

/// Every triangle is sampled, and the layers in its plane are counted at each
/// sample. As many up as down cancel out. One left over is the surface of the
/// part with a fold in it.
fn doubled_pieces(triangles: &[[[f64; 3]; 3]]) -> Vec<Doubled> {
    let mut planes: HashMap<Plane, Vec<Flat>> = HashMap::default();
    for &t in triangles {
        if let Some((plane, flat)) = flatten(t) {
            planes.entry(plane).or_default().push(flat);
        }
    }
    let mut pieces = Vec::new();
    for ((axis, normal, offset), flats) in &planes {
        let near: Vec<&Flat> = (offset - 1..=offset + 1)
            .filter_map(|d| planes.get(&(*axis, *normal, d)))
            .flatten()
            .collect();
        if near.iter().all(|f| f.up) || near.iter().all(|f| !f.up) {
            continue;
        }
        let grid = Grid::new(&near);
        let normal = normal.map(|v| v as f64 / NORMAL);
        pieces.extend(flats.iter().filter_map(|f| {
            let (area, at) = doubled(f, &grid)?;
            Some(Doubled { area, at, normal })
        }));
    }
    pieces
}

/// Is there material at `p`? Counts the faces a ray leaves and enters
/// through, along three directions no part is likely to be drawn in; two have
/// to agree.
fn inside(triangles: &[[[f64; 3]; 3]], p: [f64; 3]) -> bool {
    let rays = [[0.61, 0.37], [-0.43, 0.29], [0.23, -0.71]];
    let votes = rays
        .iter()
        .filter(|[a, b]| {
            // Shear the ray onto the z axis.
            let shear = |q: [f64; 3]| {
                let z = q[2] - p[2];
                [q[0] - p[0] - a * z, q[1] - p[1] - b * z, z]
            };
            let count: i32 = triangles.iter().map(|t| crossing(t.map(shear))).sum();
            count > 0
        })
        .count();
    votes >= 2
}

/// 1 if the z axis leaves through the triangle above the origin, -1 if it
/// enters there.
fn crossing([a, b, c]: [[f64; 3]; 3]) -> i32 {
    let side = |p: [f64; 3], q: [f64; 3]| p[0] * q[1] - p[1] * q[0];
    let (u, v, w) = (side(b, c), side(c, a), side(a, b));
    let sum = u + v + w;
    if sum == 0.0 || [u, v, w].iter().any(|s| s * sum < 0.0) {
        return 0;
    }
    if (u * a[2] + v * b[2] + w * c[2]) / sum <= 0.0 {
        return 0;
    }
    if sum > 0.0 {
        1
    } else {
        -1
    }
}

/// The triangle's share of a film, and a place in it.
fn doubled(f: &Flat, grid: &Grid) -> Option<(f64, [f64; 3])> {
    let steps = match f.area {
        a if a < 0.02 => 1,
        a if a < 1.0 => 3,
        a if a < 50.0 => 6,
        _ => 14,
    };
    let (mut share, mut samples, mut at) = (0.0, 0usize, None);
    for i in 0..steps {
        for j in 0..steps - i {
            let (s, t) = [i, j]
                .map(|k| (f64::from(k) + 1.0 / 3.0) / f64::from(steps))
                .into();
            samples += 1;
            let (up, down) = grid.layers(f.at(s, t));
            if up > 0 && up == down {
                // Every layer finds the film once.
                share += 0.5 / up as f64;
                at.get_or_insert([0, 1, 2].map(|k| {
                    let [a, b, c] = f.points.map(|p| p[k]);
                    a * (1.0 - s - t) + b * s + c * t
                }));
            }
        }
    }
    Some((f.area * share / samples as f64, at?))
}

/// The films of every part and placed instance of an evaluated document.
pub fn scene_films(doc: &Document, scene: &EvaluatedScene) -> Vec<Film> {
    named_meshes(doc, scene, film)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box as triangles facing outward, or inward.
    fn block(min: [f32; 3], max: [f32; 3], out: bool, mesh: &mut (Vec<f32>, Vec<u32>)) {
        let base = (mesh.0.len() / 3) as u32;
        for i in 0..8 {
            for k in 0..3 {
                mesh.0.push(if i >> k & 1 == 1 { max[k] } else { min[k] });
            }
        }
        let quads = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        for [a, b, c, d] in quads {
            for [p, q, r] in [[a, b, c], [a, c, d]] {
                let t = if out { [p, q, r] } else { [p, r, q] };
                mesh.1.extend(t.map(|i| base + i));
            }
        }
    }

    #[test]
    fn a_solid_block_has_no_film() {
        let mut mesh = Default::default();
        block([0.; 3], [10., 20., 5.], true, &mut mesh);
        assert_eq!(film("a", &mesh.0, &mesh.1), None);
    }

    /// Faces left between touching blocks lie inside the material.
    #[test]
    fn faces_between_touching_blocks_are_not_a_film() {
        let mut mesh = Default::default();
        block([0.; 3], [10., 20., 5.], true, &mut mesh);
        block([2., 4., 5.], [6., 9., 8.], true, &mut mesh);
        assert_eq!(film("a", &mesh.0, &mesh.1), None);
        let points: Vec<[f64; 3]> = mesh
            .0
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| p.map(f64::from))
            .collect();
        let triangles: Vec<_> = mesh
            .1
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| t.map(|i| points[i as usize]))
            .collect();
        let area: f64 = doubled_pieces(&triangles).iter().map(|p| p.area).sum();
        assert!((area - 20.0).abs() < 3.0, "{area}");
    }

    /// A wall of 0.1 mm is thin, not a film.
    #[test]
    fn a_thin_wall_is_not_a_film() {
        let mut mesh = Default::default();
        block([0.; 3], [30., 30., 0.1], true, &mut mesh);
        assert_eq!(film("a", &mesh.0, &mesh.1), None);
    }

    /// A pocket right through to the outside, closed by a skin.
    #[test]
    fn a_pocket_down_to_the_outside_leaves_a_film() {
        let mut mesh = Default::default();
        block([0.; 3], [10., 10., 5.], true, &mut mesh);
        block([3., 3., 0.], [7., 7., 4.], false, &mut mesh);
        let f = film("a", &mesh.0, &mesh.1).unwrap();
        assert!((f.area - 16.0).abs() < 3.0, "{f}");
        assert_eq!(f.at[2], 0.0);
        let said = f.to_string();
        assert!(
            said.starts_with("'a' has faces back to back with no material between them, about "),
            "{said}"
        );
    }

    /// A surface folded over itself still bounds the same material.
    #[test]
    fn a_fold_is_not_a_film() {
        let p = [0., 0., 0., 4., 0., 0., 0., 4., 0.];
        let once = [0, 1, 2];
        let folded = [0, 1, 2, 0, 2, 1, 0, 1, 2];
        assert_eq!(film("a", &p, &once), None);
        assert_eq!(film("a", &p, &folded), None);
        assert!(film("a", &p, &folded[..6]).is_some());
        // The same crease in the side of a block.
        let mut mesh = Default::default();
        block([0.; 3], [10., 10., 5.], true, &mut mesh);
        let base = (mesh.0.len() / 3) as u32;
        mesh.0.extend([2., 2., 5., 6., 2., 5., 2., 6., 5.]);
        mesh.1.extend([0, 1, 2, 0, 2, 1].map(|i| base + i));
        assert_eq!(film("a", &mesh.0, &mesh.1), None);
    }
}
