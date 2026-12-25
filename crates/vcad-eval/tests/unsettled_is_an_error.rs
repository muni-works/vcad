//! Where a cut beside a hole gives two different solids and the mesh boolean
//! can't settle which one is right, the part must be an error.
//! `VCAD_FORCE_UNSETTLED` makes the mesh boolean count as failed, the second
//! try as too much work, or its result as open: no small drawing is known for
//! those.
//! One test per file: it sets that process-wide env knob.

use vcad_eval::{evaluate_document, EvalOptions};

/// A pocket with `n` straight sides, up through the top of a 7 mm plate, its
/// first corner `turn` radians from X.
fn pocket(at: [f64; 3], radius: f64, n: u32, turn: f64) -> String {
    let [x, y, z] = at;
    let corners: String = (0..n)
        .map(|i| {
            let (sin, cos) = (turn + std::f64::consts::TAU * f64::from(i) / f64::from(n)).sin_cos();
            format!("{:.4} {:.4} ", radius * cos, radius * sin)
        })
        .collect();
    format!("[extrude 0 0 9 [sketch {x} {y} {z} 1 0 0 0 1 0 #[[polygon #[{corners}]]]]]")
}

#[test]
fn two_results_and_no_referee_is_an_error() {
    let volumes = std::cell::RefCell::new(Vec::new());
    let eval = |part: &str| {
        let doc = vcad_loon::eval_vcad(&format!("[root {part} \"steel\"]"), None).expect("loon");
        let scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluates");
        let failed: Vec<String> = scene.failures.iter().map(|f| f.error.clone()).collect();
        let triangles: usize = (scene.parts.iter()).map(|p| p.mesh.indices.len() / 3).sum();
        let volume: f64 = (scene.parts.iter())
            .flat_map(|p| {
                p.mesh
                    .indices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(move |t| (p, t))
            })
            .map(|(p, t)| {
                let [a, b, c] = t.map(|i| {
                    let at = 3 * i as usize;
                    [0, 1, 2].map(|k| f64::from(p.mesh.positions[at + k]))
                });
                (a[0] * (b[1] * c[2] - b[2] * c[1])
                    + a[1] * (b[2] * c[0] - b[0] * c[2])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0
            })
            .sum();
        volumes.borrow_mut().push(volume);
        (triangles > 0, failed)
    };
    let beside = "[pipe [cube 14 14 6] \
        [union [translate 3 1 0 [cube 7 3 3]]] \
        [difference [translate 12 10 5 [cube 4 4 6]]] \
        [union [translate 5 3 3 [cube 2 10 5]]] \
        [union [translate 2 3 -1 [cube 4 7 1]]] \
        [union [translate 11 8 4 [cube 10 1 4]]]]";
    let plain = "[pipe [cube 14 14 6] [union [translate 3 1 0 [cube 7 3 9]]]]";

    // The first cut has the right volume, metal missing here and too much there.
    // Only the distance between the surfaces shows it.
    let same_volume = "[pipe [cube 14 14 6] \
        [difference [translate 10 12 -1 [cube 10 9 7]]] \
        [union [translate 5 1 3 [cube 1 9 4]]] \
        [difference [translate 1 1 4 [cube 2 9 8]]] \
        [difference [translate 11 7 3 [cube 1 6 6]]] \
        [difference [translate 6 6 0 [cube 1 2 3]]] \
        [difference [translate 9 10 2 [cube 11 10 7]]]]";
    assert_eq!(eval(same_volume), (true, vec![]));
    let volume = volumes.borrow().last().copied().unwrap_or(0.0);
    assert!((volume - 1038.0).abs() < 1e-3, "{volume}");

    for why in ["mesh", "faces"] {
        std::env::set_var("VCAD_FORCE_UNSETTLED", why);
        let (geometry, failed) = eval(same_volume);
        assert_eq!(failed.len(), 1, "{why}");
        assert!(!geometry, "{why}");
        assert!(failed[0].contains("beside a hole"), "{}", failed[0]);
        // Where both tries agree, or without a hole, there is nothing to settle.
        assert_eq!(eval(beside), (true, vec![]), "{why}");
        assert_eq!(eval(plain), (true, vec![]), "{why}");
    }
    // The second result is open, the first one wrong: the mesh boolean's.
    std::env::set_var("VCAD_FORCE_UNSETTLED", "open");
    assert_eq!(eval(same_volume), (true, vec![]));
    let volume = volumes.borrow().last().copied().unwrap_or(0.0);
    assert!((volume - 1038.0).abs() < 1e-3, "{volume}");

    std::env::remove_var("VCAD_FORCE_UNSETTLED");
    assert_eq!(eval(beside), (true, vec![]));
    let volume = volumes.borrow().last().copied().unwrap_or(0.0);
    assert!((volume - 1270.0).abs() < 1e-3, "{volume}");

    // Four pockets run into each other. Both results close, and neither has
    // the volume the mesh boolean has.
    let pockets = format!(
        "[pipe [cube 20 20 7] [difference [translate 3 8.2 4 [cube 3 4 9]]] \
         [difference {}] [difference {}] [difference {}]]",
        pocket([11.8, 9.4, 4.0], 2.5, 12, 0.0),
        pocket([8.0, 7.2, 2.5], 2.0, 32, 0.0),
        pocket([7.5, 6.3, 2.5], 3.0, 16, 0.0),
    );
    let (geometry, failed) = eval(&pockets);
    assert!(!geometry && failed.len() == 1, "{failed:?}");
    assert!(failed[0].contains("beside a hole"), "{}", failed[0]);

    // Three pockets and a countersink that run into each other: joined into one
    // tool or cut one by one, the plate comes out the same.
    let joined_open = format!(
        "[pipe [cube 20 20 7] [difference {}] [difference {}] [difference {}] \
         [difference [translate 9.7 6.4 2 [cone 1.7 3.4 1.7]]]]",
        pocket([10.3, 13.9, 4.0], 3.0, 16, 0.07),
        pocket([11.8, 10.5, 2.5], 3.0, 8, 0.07),
        pocket([9.2, 8.9, 2.0], 2.5, 16, 0.07),
    );
    assert_eq!(eval(&joined_open), (true, vec![]));
    let volume = volumes.borrow().last().copied().unwrap_or(0.0);
    assert!((volume - 2534.92).abs() < 0.05, "{volume}");
}
