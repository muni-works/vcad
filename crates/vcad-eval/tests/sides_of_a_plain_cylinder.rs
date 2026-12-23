//! `[cylinder-n r h n]` asks for a finer circle. The mesh of a part that no
//! exact cut had touched ignored that and always got 32 sides.

use vcad_eval::{evaluate_document, EvalOptions};

/// Sides of the round wall and how far the mesh stays inside radius 30.
fn wall(part: &str) -> (usize, f64) {
    let source = format!("[root {part} \"pla\"]");
    let doc = vcad_loon::eval_vcad(&source, None).expect("loon source evaluates");
    let scene = evaluate_document(&doc, &EvalOptions::default()).expect("document evaluates");
    let mesh = &scene.parts[0].mesh;
    let corner = |i: u32| {
        let i = i as usize * 3;
        [0, 1, 2].map(|k| f64::from(mesh.positions[i + k]))
    };
    let mut angles = std::collections::BTreeSet::new();
    let mut off = 0.0f64;
    for t in mesh.indices.as_chunks::<3>().0 {
        let p = t.map(corner);
        for k in 0..3 {
            let (a, b) = (p[k], p[(k + 1) % 3]);
            let on_rim = |p: [f64; 3]| (p[0].hypot(p[1]) - 30.0).abs() < 1e-3;
            if !on_rim(a) || !on_rim(b) || (a[2] - b[2]).abs() > 1e-6 {
                continue;
            }
            angles.insert((a[1].atan2(a[0]) * 1e4).round() as i64);
            let middle = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            off = off.max(30.0 - middle[0].hypot(middle[1]));
        }
    }
    (angles.len(), off)
}

#[test]
fn a_plain_cylinder_gets_the_sides_it_asked_for() {
    let (sides, off) = wall("[cylinder-n 30.0 10.0 128]");
    assert_eq!(sides, 128);
    assert!(off < 0.01, "{off} mm inside the circle");
}

#[test]
fn moving_it_or_adding_a_box_keeps_them() {
    for part in [
        "[rotate 0.0 0.0 0.0 [cylinder-n 30.0 10.0 128]]",
        "[union [cylinder-n 30.0 10.0 128] [translate 100.0 0.0 0.0 [cube 5.0 5.0 5.0]]]",
    ] {
        assert_eq!(wall(part).0, 128, "{part}");
    }
}

/// The default stays 32, and asking for fewer doesn't make a circle coarser.
#[test]
fn never_fewer_than_the_default() {
    for part in ["[cylinder 30.0 10.0]", "[cylinder-n 30.0 10.0 8]"] {
        assert_eq!(wall(part).0, 32, "{part}");
    }
}
