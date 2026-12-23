//! A tube with two cross holes, each through both of its walls: how far the
//! mesh is off, for 36 of them. MOST ARE WRONG. The list below records that,
//! so that a repair shows up and nobody makes it worse unnoticed.
//!
//! The second cut falls back to the mesh boolean, and a corner at the edge of
//! the second hole ends up beside it. The meshes are closed all the same.

use vcad_eval::{evaluate_document, EvalOptions};
use vcad_loon::eval_vcad;

/// Outer and inner radius, distance of the holes, and how far the worst point
/// of the surface is off, in mm: 0 is right, 9 means more than 0.8. If this
/// fails because a tube got BETTER, put in the new figure.
const TUBES: [(f64, f64, f64, f64); 36] = [
    (15.0, 12.0, 5.0, 0.0),
    (15.0, 12.0, 6.0, 0.0),
    (15.0, 12.0, 7.0, 0.0),
    (15.0, 12.0, 8.0, 0.1),
    (15.0, 12.0, 9.0, 0.1),
    (15.0, 12.0, 10.0, 0.1),
    (15.0, 12.0, 11.0, 0.1),
    (15.0, 12.0, 12.0, 0.1),
    (15.0, 12.0, 13.0, 0.1),
    (15.0, 12.0, 14.0, 0.1),
    (15.0, 12.0, 15.0, 0.2),
    (15.0, 12.0, 16.0, 0.2),
    (20.0, 18.0, 5.0, 0.0),
    (20.0, 18.0, 6.0, 0.0),
    (20.0, 18.0, 7.0, 0.0),
    (20.0, 18.0, 8.0, 0.1),
    (20.0, 18.0, 9.0, 0.1),
    (20.0, 18.0, 10.0, 0.1),
    (20.0, 18.0, 11.0, 0.1),
    (20.0, 18.0, 12.0, 0.1),
    (20.0, 18.0, 13.0, 0.1),
    (20.0, 18.0, 14.0, 9.0),
    (20.0, 18.0, 15.0, 9.0),
    (20.0, 18.0, 16.0, 9.0),
    (21.55, 19.05, 5.0, 0.0),
    (21.55, 19.05, 6.0, 0.1),
    (21.55, 19.05, 7.0, 0.1),
    (21.55, 19.05, 8.0, 0.1),
    (21.55, 19.05, 9.0, 0.1),
    (21.55, 19.05, 10.0, 0.1),
    (21.55, 19.05, 11.0, 0.1),
    (21.55, 19.05, 12.0, 0.2),
    (21.55, 19.05, 13.0, 0.2),
    (21.55, 19.05, 14.0, 0.2),
    (21.55, 19.05, 15.0, 0.2),
    (21.55, 19.05, 16.0, 0.2),
];

/// Steps in which the distance is told. Up to 0.05 mm counts as right: that
/// is how far flat facets may be from a round wall.
const STEPS: [f64; 8] = [0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.4, 0.8];

/// Length of the tube, along z from 0, and radius of its holes along x. The
/// first hole is at z = 12.
const LENGTH: f64 = 40.0;
const HOLE: f64 = 2.25;

/// Greatest distance from a point of the mesh to the drawn surface. None if
/// the mesh is not closed.
fn worst_point((outer, inner, distance, _): (f64, f64, f64, f64)) -> Option<f64> {
    let src = format!(
        "[let tube [difference [translate 0.0 0.0 -1.0 [cylinder {inner:.2} 42.0]] [cylinder {outer:.2} {LENGTH:.1}]]]
         [let hole [fn [z] [translate 0.0 0.0 z [rotate 0.0 90.0 0.0 [translate 0.0 0.0 -30.0 [cylinder {HOLE} 60.0]]]]]]
         [difference [hole {:.1}] [difference [hole 12.0] tube]]",
        12.0 + distance
    );
    let doc = eval_vcad(&src, None).expect("loon eval");
    let scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluation");
    let mesh = &scene.parts[0].mesh;
    let corner = |i: u32| {
        let k = i as usize * 3;
        [0, 1, 2].map(|a| mesh.positions[k + a])
    };

    let mut edges = std::collections::HashMap::new();
    for t in mesh.indices.chunks_exact(3) {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (a, b) = (corner(a).map(f32::to_bits), corner(b).map(f32::to_bits));
            *edges.entry((a.min(b), a.max(b))).or_insert(0i32) += if a < b { 1 } else { -1 };
        }
    }
    if edges.values().any(|n| *n != 0) {
        return None;
    }

    let material = |[x, y, z]: [f64; 3]| {
        let r = x.hypot(y);
        (0.0..=LENGTH).contains(&z)
            && r <= outer
            && r > inner
            && y.hypot(z - 12.0) > HOLE
            && y.hypot(z - 12.0 - distance) > HOLE
    };
    let ways: Vec<[f64; 3]> = (0..64)
        .map(|i| {
            let z = 1.0 - f64::from(2 * i + 1) / 64.0;
            let (r, a) = ((1.0 - z * z).sqrt(), f64::from(i) * 2.399_963);
            [r * a.cos(), r * a.sin(), z]
        })
        .collect();
    let mut worst = 0.0f64;
    for t in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| corner(i).map(f64::from));
        let sub = |p: [f64; 3], q: [f64; 3]| [0, 1, 2].map(|k| p[k] - q[k]);
        let norm = |v: [f64; 3]| v[0].hypot(v[1]).hypot(v[2]);
        let (u, v) = (sub(b, a), sub(c, a));
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let (double_area, longest) = (norm(n), norm(u).max(norm(v)).max(norm(sub(b, c))));
        // Lower than 4 µm per mm: it has no reliable direction.
        if double_area < 1e-9 || double_area / longest < 0.004 {
            continue;
        }
        let n = n.map(|x| x / double_area);
        let m = (longest / 0.25).ceil().clamp(1.0, 400.0) as u32;
        for i in 0..m {
            for j in 0..m - i {
                let [s, t] = [i, j].map(|x| (f64::from(x) + 1.0 / 3.0) / f64::from(m));
                let p = [0, 1, 2].map(|k| a[k] + s * u[k] + t * v[k]);
                let at = |d: f64, w: [f64; 3]| material([0, 1, 2].map(|k| p[k] + d * w[k]));
                if STEPS[..2].iter().any(|&d| at(-d, n) && !at(d, n)) {
                    continue;
                }
                // The smallest ball that holds both material and air.
                let here = material(p);
                let ball = STEPS
                    .iter()
                    .find(|&&d| ways.iter().any(|&w| at(d, w) != here));
                let front = STEPS.iter().find(|&&d| at(-d, n) && !at(d, n));
                let off = ball.unwrap_or(&9.0).min(*front.unwrap_or(&9.0));
                if off > 0.05 {
                    worst = worst.max(off);
                }
            }
        }
    }
    Some(worst)
}

fn check(tubes: impl Iterator<Item = usize>) {
    let wrong: Vec<String> = tubes
        .filter_map(|i| {
            let tube = TUBES[i];
            let now = worst_point(tube);
            (now != Some(tube.3)).then(|| format!("no. {i} {tube:?}: now {now:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "not as recorded:\n{}", wrong.join("\n"));
}

#[test]
fn some_tubes_are_off_as_recorded() {
    check([0, 1, 4, 10, 13, 14, 16, 20, 22, 29, 33, 34].into_iter());
}

/// All of them.
#[test]
#[ignore = "takes long; run it when you change mesh cuts or their repair"]
fn all_tubes_are_off_as_recorded() {
    check(0..TUBES.len());
}
