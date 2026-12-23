//! A stepped shaft with a bore and a keyway that just touches the bore's wall.
//! Cut in one go the two tools leave a 3 mm gap in the surface, so the part
//! has to come from cutting one tool at a time.

use std::collections::HashMap;
use std::f64::consts::PI;

use vcad_eval::{evaluate_document, EvalOptions};
use vcad_loon::eval_vcad;

fn open_edges(positions: &[f32], indices: &[u32]) -> usize {
    let key = |i: u32| {
        let v = &positions[i as usize * 3..i as usize * 3 + 3];
        [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
    };
    let mut net = HashMap::<_, i32>::new();
    for t in indices.chunks_exact(3) {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a == b {
                continue;
            }
            let (lo, hi, d) = if a < b { (a, b, 1) } else { (b, a, -1) };
            *net.entry((lo, hi)).or_default() += d;
        }
    }
    net.values().map(|n| n.unsigned_abs() as usize).sum()
}

#[test]
fn keyway_touching_the_bore_is_cut_closed() {
    let doc = eval_vcad(
        r#"[let bore [translate 0 0 -1 [cylinder 10 42]]]
[let key [translate -3 10 -1 [cube 6 6 42]]]
[let body [union [cylinder 50 20] [translate 0 0 20 [cylinder 20 20]]]]
[root [pipe body [difference bore] [difference key]] "steel"]"#,
        None,
    )
    .unwrap();
    let scene = evaluate_document(&doc, &EvalOptions::default()).unwrap();
    let part = &scene.parts[0];
    assert_eq!(open_edges(&part.mesh.positions, &part.mesh.indices), 0);

    let drawn =
        PI * (50.0 * 50.0 * 20.0 + 20.0 * 20.0 * 20.0 - 10.0 * 10.0 * 40.0) - 6.0 * 6.0 * 40.0;
    let volume = part.solid.as_ref().unwrap().volume();
    assert!(
        (volume - drawn).abs() < 2e-3 * drawn,
        "{volume} mm3, drawn {drawn}"
    );
}
