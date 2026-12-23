//! A tube with two cross holes, each through both of its walls: every point of
//! the mesh lies on the drawn surface, for 36 of them. Most were off by 0.1 to
//! 0.2 mm at the edge of the second hole, or had a slit through the wall, and
//! were closed all the same.

use vcad_eval::{evaluate_document, EvalOptions};
use vcad_loon::eval_vcad;

/// Outer and inner radius. Each with the holes 5 to 16 mm apart.
const TUBES: [(f64, f64); 3] = [(15.0, 12.0), (20.0, 18.0), (21.55, 19.05)];

/// Steps in which the distance is told. Up to 0.05 mm counts as right: that
/// is how far flat facets may be from a round wall.
const STEPS: [f64; 8] = [0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.4, 0.8];

/// Length of the tube, along z from 0, and radius of its holes along x. The
/// first hole is at z = 12.
const LENGTH: f64 = 40.0;
const HOLE: f64 = 2.25;

/// Greatest distance from a point of the mesh to the drawn surface, 0 up to
/// 0.05 mm. None if the mesh is not closed.
fn worst_point(outer: f64, inner: f64, distance: f64) -> Option<f64> {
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
            let ((outer, inner), distance) = (TUBES[i / 12], 5.0 + (i % 12) as f64);
            let off = worst_point(outer, inner, distance);
            (off != Some(0.0)).then(|| format!("r {outer}, holes {distance} apart: {off:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "off:\n{}", wrong.join("\n"));
}

#[test]
fn some_tubes_are_right() {
    check([0, 1, 4, 10, 13, 14, 16, 20, 22, 29, 33, 34].into_iter());
}

/// All of them.
#[test]
#[ignore = "takes long; run it when you change mesh cuts or their repair"]
fn all_tubes_are_right() {
    check(0..36);
}
