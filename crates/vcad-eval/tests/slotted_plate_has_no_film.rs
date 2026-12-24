//! A cut whose line runs through both arms of a slotted face must split each
//! arm and leave the slot between them alone. Bridging the slot adds two faces
//! back to back there: a film without thickness, closed and without volume.

use vcad_eval::{evaluate_document_with_sheet_metal, EvalOptions};
use vcad_loon::eval_vcad;

/// A plate 6 thick with a slot, its two long edges cut down in one step, and a
/// bore through each arm. `p`, `q` end the plate's edge, `s` ends the step's.
fn plate(p: [f64; 2], q: [f64; 2], s: [f64; 2]) -> String {
    let outline = |points: &[[f64; 2]]| {
        let points: Vec<String> = points
            .iter()
            .map(|[x, z]| format!("#[{x:?} {z:?}]"))
            .collect();
        format!("#[{}]", points.join(" "))
    };
    let flip =
        |points: &[[f64; 2]]| -> Vec<[f64; 2]> { points.iter().map(|[x, z]| [*x, -z]).collect() };
    let arm = [
        [40.0, 20.0],
        [41.0, 20.0],
        [100.0, 20.0],
        [80.0, 30.0],
        p,
        q,
    ];
    let body: Vec<_> = arm
        .into_iter()
        .chain(flip(&arm).into_iter().rev())
        .collect();
    let step = [[110.0, 20.0], [70.0, 30.0], [24.5, 30.0], s, [23.0, 50.0]];
    let (body, upper, lower) = (outline(&body), outline(&step), outline(&flip(&step)));
    format!(
        r#"[let segs [fn [v] [map [fn [k] [let a [nth v k]] [let b [nth v [if [= k [- [len v] 1]] 0 [+ k 1]]]] [line [nth a 0] [nth a 1] [nth b 0] [nth b 1]]] [range 0 [len v]]]]]
[let slab [fn [v y0 y1] [extrude 0.0 [- y1 y0] 0.0 [sketch 0.0 y0 0.0 1.0 0.0 0.0 0.0 0.0 1.0 [segs v]]]]]
[let bore [fn [z] [translate 86.0 2.9 z [rotate -90.0 0.0 0.0 [cylinder 3.3 6.0]]]]]
[root [difference [union [bore 23.0] [bore -23.0]] [difference [union [slab {upper} 3.0 9.0] [slab {lower} 3.0 9.0]] [slab {body} 0.0 6.0]]] "x"]"#
    )
}

#[test]
fn a_cut_across_a_slotted_plate_leaves_the_slot_open() {
    for (p, q, s) in [
        ([24.3, 30.5], [22.0, 32.0], [23.0, 31.4]),
        ([24.3, 30.5], [22.0, 32.0], [23.0, 31.5]),
        ([24.3, 30.5], [22.1, 32.1], [23.0, 31.5]),
        ([24.5, 30.5], [22.0, 32.5], [23.0, 31.4]),
    ] {
        let what = format!("ends {p:?} {q:?} {s:?}");
        let doc = eval_vcad(&plate(p, q, s), None).expect("loon eval");
        let result =
            evaluate_document_with_sheet_metal(&doc, &EvalOptions::default()).expect("kernel eval");
        let solid = result.parts[0].solid.as_ref().expect("a solid");
        assert!(solid.degradations().is_empty(), "{what}");
        let mesh = solid.to_mesh(32);
        assert_eq!(mesh.boundary_edges().len(), 0, "{what}");

        // The plate's top, y = 6, only faces up.
        let at = |i: u32| {
            let p = &mesh.vertices[i as usize * 3..][..3];
            [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
        };
        let (mut up, mut down) = (0.0, 0.0);
        for t in mesh.indices.chunks_exact(3) {
            let [a, b, c] = [at(t[0]), at(t[1]), at(t[2])];
            if [a, b, c].iter().any(|p| (p[1] - 6.0).abs() > 1e-4) {
                continue;
            }
            let area = ((b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2])) / 2.0;
            up += area.max(0.0);
            down += (-area).max(0.0);
        }
        assert!(up > 1000.0, "{what}: top face {up:.3} mm²");
        assert!(down < 1e-3, "{what}: {down:.3} mm² of film over the slot");
    }
}
