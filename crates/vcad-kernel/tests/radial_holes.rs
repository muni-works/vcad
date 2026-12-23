//! Holes drilled into the wall of a ring, against integrated volumes.
//!
//! The strip of wall right above or below such a hole is narrow, and the
//! tessellator used to take its direction from one triangle that could be
//! folded over: the whole strip came out inside out. The mesh stayed closed,
//! so an open-edge count saw nothing, and only its volume and the
//! cross-sections above the hole were off. Hence the checks here: volume,
//! cross-section areas at several heights, every edge walked once in each
//! direction, and no wall triangle facing the wrong way: a fan over a strip
//! that bends round the hole laid some triangles back over the opening, which
//! cancels out of the volume but not out of the exported file.
//!
//! Only the finished part is meshed that way. Booleans keep cutting with the
//! folded fan, so a part that went through a mesh cut keeps such a strip for
//! good. That is why it matters how a part is cut: a document's cuts that
//! follow each other directly are made as one ([`Case::combined`]), and that
//! is what these tests do. Cut one by one ([`Case::one_by_one`]), as with
//! another step between the cuts, some of the same rings still come out
//! wrong: `known_gap_*`. Holes that run into each other aren't covered here.
//!
//! The expected values are integrated along parallel lines. Every body
//! involved is a cylinder, so a line meets it in one interval whose ends are
//! known exactly; only the two directions across the lines are sampled.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use vcad_kernel::{Solid, SolidFidelity};

type V3 = [f64; 3];

/// What vcad-eval does with cuts that follow each other directly: one cut
/// with all tools joined if that stays exact, one after the other if not.
fn cut_directly(body: Solid, tools: Vec<Solid>) -> Solid {
    let all = tools
        .iter()
        .skip(1)
        .fold(tools[0].clone(), |all, tool| all.union(tool));
    let part = body.difference(&all);
    if part.fidelity() == SolidFidelity::Analytic {
        return part;
    }
    tools.iter().fold(body, |body, tool| body.difference(tool))
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A finite cylinder: start of its axis, unit direction, radius, length.
#[derive(Clone, Copy)]
struct Cyl {
    base: V3,
    dir: V3,
    r: f64,
    len: f64,
}

impl Cyl {
    /// The part of the line `(·, y, z)` along x inside this cylinder.
    fn on_line(&self, y: f64, z: f64) -> (f64, f64) {
        const NONE: (f64, f64) = (0.0, 0.0);
        let w = [-self.base[0], y - self.base[1], z - self.base[2]];
        let (wd, dx) = (dot(w, self.dir), self.dir[0]);
        // Round wall: |w + x·e - axis part|² <= r².
        let (a, b, c) = (
            1.0 - dx * dx,
            w[0] - wd * dx,
            dot(w, w) - wd * wd - self.r * self.r,
        );
        let (mut lo, mut hi) = (-1e9, 1e9);
        if a > 1e-12 {
            let d = b * b - a * c;
            if d <= 0.0 {
                return NONE;
            }
            (lo, hi) = ((-b - d.sqrt()) / a, (-b + d.sqrt()) / a);
        } else if c >= 0.0 {
            return NONE;
        }
        // Flat ends: 0 <= wd + x·dx <= len.
        if dx.abs() > 1e-12 {
            let (p, q) = (-wd / dx, (self.len - wd) / dx);
            lo = lo.max(p.min(q));
            hi = hi.min(p.max(q));
        } else if wd <= 0.0 || wd >= self.len {
            return NONE;
        }
        if hi > lo {
            (lo, hi)
        } else {
            NONE
        }
    }
}

/// Length shared by all intervals.
fn common(parts: &[(f64, f64)]) -> f64 {
    let lo = parts.iter().map(|p| p.0).fold(f64::MIN, f64::max);
    let hi = parts.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    (hi - lo).max(0.0)
}

#[derive(Clone, Copy, Debug)]
struct Hole {
    r: f64,
    /// Height of the axis in the middle of the wall.
    z: f64,
    /// Direction around the ring, degrees.
    angle: f64,
    /// Upward tilt, degrees.
    tilt: f64,
    /// Sideways distance of the axis from the ring's centre.
    off: f64,
    /// Through both walls instead of one.
    both: bool,
}

const PLAIN: Hole = Hole {
    r: 1.6,
    z: 6.0,
    angle: 0.0,
    tilt: 0.0,
    off: 0.0,
    both: false,
};

#[derive(Clone, Debug)]
struct Case {
    ro: f64,
    ri: f64,
    h: f64,
    holes: Vec<Hole>,
}

impl Case {
    /// Axis start (before turning by `angle`) and length of a hole's tool.
    fn tool(&self, o: &Hole) -> (V3, f64) {
        let mid = ((self.ro + self.ri) / 2.0).powi(2) - o.off * o.off;
        let (mid, half) = if o.both {
            (0.0, 2.0 * self.ro)
        } else {
            (mid.sqrt(), self.ri / 2.0)
        };
        let (s, c) = o.tilt.to_radians().sin_cos();
        ([mid - half * c, o.off, o.z - half * s], 2.0 * half)
    }

    fn disc(&self) -> Solid {
        Solid::cylinder(self.ro, self.h, 0)
    }

    /// Everything that is cut away: the bore, then the holes.
    fn cutters(&self) -> Vec<Solid> {
        let bore = Solid::cylinder(self.ri, self.h + 2.0, 0).translate(0.0, 0.0, -1.0);
        let holes = self.holes.iter().map(|o| {
            let (p, len) = self.tool(o);
            Solid::cylinder(o.r, len, 0)
                .rotate(0.0, 90.0 - o.tilt, 0.0)
                .translate(p[0], p[1], p[2])
                .rotate(0.0, 0.0, o.angle)
        });
        std::iter::once(bore).chain(holes).collect()
    }

    /// As a document's direct cuts are made: see [`cut_directly`].
    fn combined(&self) -> Solid {
        cut_directly(self.disc(), self.cutters())
    }

    /// One cut after the other.
    fn one_by_one(&self) -> Solid {
        self.cutters()
            .iter()
            .fold(self.disc(), |body, tool| body.difference(tool))
    }

    fn tools(&self) -> Vec<Cyl> {
        let turn = |a: f64, p: V3| {
            let (s, c) = a.to_radians().sin_cos();
            [c * p[0] - s * p[1], s * p[0] + c * p[1], p[2]]
        };
        // Lines run along x; turn everything so the first hole does too.
        let first = self.holes[0].angle;
        self.holes
            .iter()
            .map(|o| {
                let (p, len) = self.tool(o);
                let (s, c) = o.tilt.to_radians().sin_cos();
                Cyl {
                    base: turn(o.angle - first, p),
                    dir: turn(o.angle - first, [c, 0.0, s]),
                    r: o.r,
                    len,
                }
            })
            .collect()
    }

    /// Area the holes take out of the ring's section at height `z`.
    fn removed_at(&self, tools: &[Cyl], z: f64, n: usize) -> f64 {
        let wall = |r| Cyl {
            base: [0.0, 0.0, -1.0],
            dir: [0.0, 0.0, 1.0],
            r,
            len: self.h + 2.0,
        };
        let (outer, inner) = (wall(self.ro), wall(self.ri));
        let ends = |t: &Cyl| {
            let y = t.base[1] + t.dir[1] * t.len;
            (t.base[1].min(y) - t.r, t.base[1].max(y) + t.r)
        };
        let lo = tools.iter().map(|t| ends(t).0).fold(f64::MAX, f64::min);
        let hi = tools.iter().map(|t| ends(t).1).fold(f64::MIN, f64::max);
        let (lo, hi) = (lo.max(-self.ro), hi.min(self.ro));
        let dy = (hi - lo) / n as f64;
        (0..n)
            .map(|i| {
                let y = lo + (i as f64 + 0.5) * dy;
                let (o, c) = (outer.on_line(y, z), inner.on_line(y, z));
                let cut =
                    |t: &[(f64, f64)]| common(&[&[o], t].concat()) - common(&[&[o, c], t].concat());
                let t: Vec<_> = tools.iter().map(|t| t.on_line(y, z)).collect();
                match t[..] {
                    [a] => cut(&[a]),
                    [a, b] => cut(&[a]) + cut(&[b]) - cut(&[a, b]),
                    _ => unreachable!("one or two holes"),
                }
            })
            .sum::<f64>()
            * dy
    }

    /// True volume, from sections 0.04 mm or less apart.
    fn volume(&self) -> f64 {
        use std::f64::consts::PI;
        let tools = self.tools();
        let rows = 300;
        let dz = self.h / rows as f64;
        let removed: f64 = (0..rows)
            .map(|k| self.removed_at(&tools, (k as f64 + 0.5) * dz, 400) * dz)
            .sum();
        PI * (self.ro * self.ro - self.ri * self.ri) * self.h - removed
    }

    /// What is wrong with this case's mesh, or `None`.
    fn fault(&self, solid: &Solid) -> Option<String> {
        use std::f64::consts::PI;
        let mesh = solid.to_mesh(32);
        let tris = triangles(&mesh.vertices, &mesh.indices);
        let tools = self.tools();
        let ring = PI * (self.ro * self.ro - self.ri * self.ri);
        let mut wrong = Vec::new();

        let (want, got) = (self.volume(), volume(&tris));
        if (got - want).abs() > 1e-3 * want {
            wrong.push(format!("volume {got:.1} for {want:.1}"));
        }
        // Heights off any round fraction, so no section grazes a vertex row.
        for f in [0.0411, 0.2207, 0.3813, 0.5019, 0.6231, 0.7817, 0.9603] {
            let z = f * self.h;
            let cut = self.removed_at(&tools, z, 4000);
            let (want, got) = (ring - cut, section(&tris, z));
            if (got - want).abs() > 1e-3 * ring + 0.01 * cut {
                wrong.push(format!("section at {z:.2}: {got:.1} for {want:.1}"));
            }
        }
        let back = facing_back(&tris, self.ro, 1.0) + facing_back(&tris, self.ri, -1.0);
        if back > 0 {
            wrong.push(format!("{back} wall triangles face the wrong way"));
        }
        let bad = clashing_edges(&tris);
        if bad > 0 {
            wrong.push(format!("{bad} edges not walked once each way"));
        }
        (!wrong.is_empty()).then(|| wrong.join("; "))
    }
}

fn triangles(verts: &[f32], idx: &[u32]) -> Vec<[V3; 3]> {
    let p = |i: u32| {
        let k = i as usize * 3;
        [verts[k] as f64, verts[k + 1] as f64, verts[k + 2] as f64]
    };
    idx.chunks(3).map(|t| [p(t[0]), p(t[1]), p(t[2])]).collect()
}

fn volume(tris: &[[V3; 3]]) -> f64 {
    let cross = |a: V3, b: V3| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    tris.iter()
        .map(|t| dot(t[0], cross(t[1], t[2])))
        .sum::<f64>()
        / 6.0
}

/// Signed area of the mesh's section at height `z`: a wall that is inside
/// out counts against the rest.
fn section(tris: &[[V3; 3]], z: f64) -> f64 {
    let mut area = 0.0;
    for t in tris {
        let (mut up, mut down) = (None, None);
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if (a[2] > z) == (b[2] > z) {
                continue;
            }
            let s = (z - a[2]) / (b[2] - a[2]);
            let p = (a[0] + s * (b[0] - a[0]), a[1] + s * (b[1] - a[1]));
            if a[2] > z {
                down = Some(p);
            } else {
                up = Some(p);
            }
        }
        if let (Some(d), Some(u)) = (down, up) {
            area += (d.0 * u.1 - u.0 * d.1) / 2.0;
        }
    }
    area
}

/// Areas of the triangles on the wall of radius `r` that face against `out`
/// (1 for away from the axis, -1 for towards it): folded over, or a strip
/// inside out.
fn back_areas<'a>(tris: &'a [[V3; 3]], r: f64, out: f64) -> impl Iterator<Item = f64> + 'a {
    let on_wall = move |p: &V3| (p[0].hypot(p[1]) - r).abs() < 0.02;
    tris.iter()
        .filter(move |t| t.iter().all(on_wall))
        .map(move |[a, b, c]| {
            // Area seen along the radius through the middle.
            let (m, n) = (a[0] + b[0] + c[0], a[1] + b[1] + c[1]);
            let nx = (b[1] - a[1]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[1] - a[1]);
            let ny = (b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2]);
            -out * (nx * m + ny * n) / m.hypot(n) / 2.0
        })
        .filter(|&area| area > 5e-5)
}

fn facing_back(tris: &[[V3; 3]], r: f64, out: f64) -> usize {
    back_areas(tris, r, out).count()
}

/// Edges that are not used exactly once in each direction.
fn clashing_edges(tris: &[[V3; 3]]) -> usize {
    let key = |p: V3| p.map(|x| (x * 1000.0).round() as i64);
    let mut net: HashMap<[[i64; 3]; 2], (u32, u32)> = HashMap::new();
    for t in tris {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a < b {
                net.entry([a, b]).or_default().0 += 1;
            } else {
                net.entry([b, a]).or_default().1 += 1;
            }
        }
    }
    net.values().filter(|&&n| n != (1, 1)).count()
}

/// Cut every case in one go and name all that are wrong.
fn check(cases: &[Case]) {
    check_built(cases, Case::combined);
}

fn check_built(cases: &[Case], build: fn(&Case) -> Solid) {
    check_at_most(0, cases, build);
}

/// Run every case on a few threads and name all that are wrong, if there are
/// more than `known`.
fn check_at_most(known: usize, cases: &[Case], build: fn(&Case) -> Solid) {
    let (next, wrong) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(c) = cases.get(i) else { break };
                if let Some(f) = c.fault(&build(c)) {
                    wrong.lock().unwrap().push((i, format!("{c:?}\n    {f}")));
                }
            });
        }
    });
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    let list: Vec<_> = wrong.into_iter().map(|w| w.1).collect();
    assert!(
        list.len() <= known,
        "{} of {} wrong, {known} known:\n{}",
        list.len(),
        cases.len(),
        list.join("\n")
    );
}

fn ring(ro: f64, ri: f64, h: f64, holes: &[Hole]) -> Case {
    Case {
        ro,
        ri,
        h,
        holes: holes.to_vec(),
    }
}

fn angles(step: usize) -> impl Iterator<Item = f64> + Clone {
    (0..360).step_by(step).map(|a| a as f64)
}

/// The integration itself, against the single integral that gives the volume
/// a plain radial hole removes.
#[test]
fn integration_matches_the_radial_hole_formula() {
    let case = ring(30.0, 27.0, 12.0, &[PLAIN]);
    let (tools, n) = (case.tools(), 1200);
    let dz = 12.0 / n as f64;
    let got: f64 = (0..n)
        .map(|k| case.removed_at(&tools, (k as f64 + 0.5) * dz, 400) * dz)
        .sum();
    // ∫ 2√(r²-y²)·(√(ro²-y²) - √(ri²-y²)) dy, with y = r·sin t.
    let m = 2000;
    let dt = std::f64::consts::PI / m as f64;
    let want: f64 = (0..m)
        .map(|k| {
            let t = -std::f64::consts::FRAC_PI_2 + (k as f64 + 0.5) * dt;
            let y = 1.6 * t.sin();
            let wall = (900.0 - y * y).sqrt() - (729.0 - y * y).sqrt();
            2.0 * (1.6 * t.cos()).powi(2) * wall * dt
        })
        .sum();
    assert!((got - want).abs() < 0.01, "{got} for {want}");
}

/// Neither one cut nor cut after cut gives an exact part at these angles, and
/// the mesh cut keeps the fold.
fn cut_on_a_mesh(angle: f64) -> bool {
    angle % 60.0 == 30.0
}

fn rings_with_a_radial_hole(pick: fn(f64) -> bool) -> Vec<Case> {
    angles(15)
        .filter(|&angle| pick(angle))
        .map(|angle| ring(30.0, 27.0, 12.0, &[Hole { angle, ..PLAIN }]))
        .collect()
}

#[test]
fn radial_hole_at_most_angles() {
    check(&rings_with_a_radial_hole(|a| !cut_on_a_mesh(a)));
}

#[test]
#[ignore = "known gap: the hole is cut on a mesh, which keeps the fold"]
fn known_gap_radial_hole_cut_on_a_mesh() {
    check(&rings_with_a_radial_hole(cut_on_a_mesh));
}

#[test]
fn radial_hole_in_a_wider_ring() {
    // 15° is cut on a mesh, which keeps the fold.
    let cases: Vec<_> = angles(15)
        .filter(|&angle| angle != 15.0)
        .map(|angle| {
            let hole = Hole {
                z: 4.0,
                angle,
                ..PLAIN
            };
            ring(60.0, 57.0, 8.0, &[hole])
        })
        .collect();
    // All 23 before finished parts got their own triangles. In the other 7 the
    // fold went in with the cut.
    check_at_most(7, &cases, Case::combined);
}

/// The hole passes the ring's centre at 12 mm: no longer square to the wall.
#[test]
fn off_centre_hole() {
    // 135° and 315° are cut on a mesh, which keeps the fold.
    let cases: Vec<_> = angles(45)
        .filter(|angle| angle % 180.0 != 135.0)
        .map(|angle| {
            let hole = Hole {
                angle,
                off: 12.0,
                ..PLAIN
            };
            ring(30.0, 27.0, 12.0, &[hole])
        })
        .collect();
    check(&cases);
}

/// A ring with one hole, and its true volume.
fn one_hole(angle: f64) -> (Solid, f64) {
    let case = ring(30.0, 27.0, 12.0, &[Hole { angle, ..PLAIN }]);
    (case.combined(), case.volume())
}

fn assert_volume(what: &str, solid: &Solid, want: f64) {
    let mesh = solid.to_mesh(32);
    let tris = triangles(&mesh.vertices, &mesh.indices);
    let (got, bad) = (volume(&tris), clashing_edges(&tris));
    assert!(
        (got - want).abs() < 1e-3 * want && bad == 0,
        "{what}: volume {got:.1} for {want:.1}, {bad} edges not walked once each way"
    );
}

/// The STEP file always had the right face senses here, but opening it meshes
/// the faces again: 30° and 150° came back wrong.
#[test]
fn radial_hole_survives_step_and_back() {
    for angle in [30.0, 150.0, 165.0] {
        let (solid, want) = one_hole(angle);
        let step = solid.to_step_buffer().expect("ring exports to STEP");
        let back = Solid::from_step_buffer_all(&step).expect("vcad reads its own STEP");
        assert_eq!(back.len(), 1);
        // The import samples circles more coarsely; the strip is 4 %.
        let mesh = back[0].to_mesh(32);
        let tris = triangles(&mesh.vertices, &mesh.indices);
        let got = volume(&tris);
        assert!(
            (got - want).abs() < 4e-3 * want,
            "{angle}°: {got:.1} for {want:.1}"
        );
        assert_eq!(clashing_edges(&tris), 0, "{angle}°");
    }
}

/// The hole came out as a slot, open to the top: the wall above it was gone,
/// in a closed mesh.
#[test]
fn a_hole_through_a_tube_is_not_a_slot() {
    let hole = Hole {
        r: 1.5,
        z: 15.0,
        angle: 90.0,
        both: true,
        ..PLAIN
    };
    let case = ring(20.0, 17.0, 30.0, &[hole]);
    // Built by hand: where the tool's seam ends up decides whether it shows.
    let bore = Solid::cylinder(17.0, 40.0, 0).translate(0.0, 0.0, -5.0);
    let tool = Solid::cylinder(1.5, 80.0, 0)
        .translate(0.0, 0.0, -40.0)
        .rotate(90.0, 0.0, 0.0)
        .translate(0.0, 0.0, 15.0);
    for part in [
        cut_directly(case.disc(), vec![bore.clone(), tool.clone()]),
        case.disc().difference(&bore).difference(&tool),
    ] {
        assert_eq!(case.fault(&part), None);
    }
}

#[test]
fn two_radial_holes() {
    let a = Hole {
        angle: 165.0,
        ..PLAIN
    };
    let b = Hole {
        angle: 255.0,
        ..PLAIN
    };
    check(&[ring(30.0, 27.0, 12.0, &[a, b])]);
}

#[test]
fn slot_across_the_wall_above_a_radial_hole() {
    // 45°, because such a slot has a fault of its own at some angles (165°),
    // hole or no hole.
    let hole = Hole {
        angle: 45.0,
        ..PLAIN
    };
    let case = ring(30.0, 27.0, 12.0, &[hole]);
    // 1 mm wide, from 9 mm up through the rim: clear of the hole.
    let slot = Solid::cube(20.0, 1.0, 10.0)
        .translate(20.0, -0.5, 9.0)
        .rotate(0.0, 0.0, 45.0);
    let n = 1000;
    let wall: f64 = (0..n)
        .map(|k| {
            let y = -0.5 + (k as f64 + 0.5) / n as f64;
            ((900.0 - y * y).sqrt() - (729.0 - y * y).sqrt()) / n as f64
        })
        .sum();
    let mut cutters = case.cutters();
    cutters.push(slot);
    let part = cut_directly(case.disc(), cutters);
    assert_volume("slot", &part, case.volume() - 3.0 * wall);
}

/// The fold goes into the part when the second cut falls back to a mesh, and
/// no triangulation of the finished part takes it out again.
#[test]
#[ignore = "known gap: cuts made one by one keep the fold if a cut falls back to a mesh"]
fn known_gap_radial_hole_cut_one_by_one() {
    check_built(&rings_with_a_radial_hole(|_| true), Case::one_by_one);
}

fn grid_plain() -> Vec<Case> {
    let mut out = Vec::new();
    for (ro, ri) in [(30.0, 27.0), (30.0, 20.0), (60.0, 57.0), (12.0, 10.0)] {
        for r in [0.8, 1.6, 3.0] {
            for z in [4.0, 6.0, 7.3] {
                for angle in angles(15) {
                    let hole = Hole {
                        r,
                        z,
                        angle,
                        ..PLAIN
                    };
                    out.push(ring(ro, ri, 12.0, &[hole]));
                }
            }
        }
    }
    out
}

fn grid_both_walls() -> Vec<Case> {
    angles(15)
        .map(|angle| {
            let hole = Hole {
                angle,
                both: true,
                ..PLAIN
            };
            ring(30.0, 27.0, 12.0, &[hole])
        })
        .collect()
}

fn grid_tilted() -> Vec<Case> {
    let mut out = Vec::new();
    for tilt in [-20.0, 7.0, 20.0] {
        for angle in angles(15) {
            let hole = Hole {
                angle,
                tilt,
                ..PLAIN
            };
            out.push(ring(30.0, 27.0, 12.0, &[hole]));
        }
    }
    out
}

fn grid_off_centre() -> Vec<Case> {
    let mut out = Vec::new();
    for off in [-9.0, 3.0, 12.0] {
        for angle in angles(15) {
            let hole = Hole {
                angle,
                off,
                ..PLAIN
            };
            out.push(ring(30.0, 27.0, 12.0, &[hole]));
        }
    }
    out
}

#[test]
#[ignore = "full grid, about a minute in release: run before changing wall meshing"]
fn full_grid_plain() {
    // 390 before finished parts got their own triangles.
    check_at_most(126, &grid_plain(), Case::combined);
}

#[test]
#[ignore = "full grid"]
fn full_grid_both_walls() {
    check(&grid_both_walls());
}

#[test]
#[ignore = "known gap: every ring with a tilted hole comes out wrong, a fault of its own"]
fn known_gap_tilted_holes() {
    check(&grid_tilted());
}

#[test]
#[ignore = "full grid"]
fn full_grid_off_centre() {
    // 32 before finished parts got their own triangles.
    check_at_most(13, &grid_off_centre(), Case::combined);
}
