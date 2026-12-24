//! A ring with a slot from the outside into its bore. Bore and slot leave the
//! ring's flat faces in one step: the first side of the slot opens the bore, and
//! the second one then crosses both arms of the C that is left.

use vcad_eval::{evaluate_document_with_sheet_metal, EvalOptions};
use vcad_loon::eval_vcad;

const HEIGHT: f64 = 10.0;

fn ring(outer: f64, bore: f64, slot: f64, angle: f64) -> String {
    let half = slot / 2.0;
    format!(
        r#"[let ring [difference [translate 0.0 0.0 -1.0 [cylinder {bore:?} 12.0]] [cylinder {outer:?} {HEIGHT:?}]]]
[let slot [rotate 0.0 0.0 {angle:?} [translate 0.0 -{half:?} -1.0 [cube 40.0 {slot:?} 12.0]]]]
[root [difference slot ring] "x"]"#
    )
}

/// The slot takes the ring's material on one side of the axis.
fn volume(outer: f64, bore: f64, slot: f64) -> f64 {
    let y = slot / 2.0;
    let strip = |r: f64| y * (r * r - y * y).sqrt() + r * r * (y / r).asin();
    HEIGHT * (std::f64::consts::PI * (outer * outer - bore * bore) - (strip(outer) - strip(bore)))
}

#[test]
fn a_slot_into_the_bore_leaves_the_opening_free() {
    for (outer, bore, slot, angle) in [
        (13.0, 8.3, 4.0, 0.0),
        (13.0, 8.3, 2.5, 0.0),
        (13.0, 8.3, 7.0, 0.0),
        (13.0, 8.3, 1.0, 37.0),
        (20.0, 12.0, 4.0, 37.0),
        (9.0, 4.0, 4.0, 0.0),
        (9.0, 4.0, 7.0, 0.0),
    ] {
        let what = format!("ring {outer}/{bore}, slot {slot} at {angle}°");
        let doc = eval_vcad(&ring(outer, bore, slot, angle), None).expect("loon eval");
        let result =
            evaluate_document_with_sheet_metal(&doc, &EvalOptions::default()).expect("kernel eval");
        let solid = result.parts[0].solid.as_ref().expect("a solid");
        assert!(solid.degradations().is_empty(), "{what}");

        let mesh = solid.to_mesh(32);
        assert_eq!(mesh.boundary_edges().len(), 0, "{what}");
        let exact = volume(outer, bore, slot);
        let off = (solid.volume() - exact).abs() / exact;
        assert!(off < 3e-4, "{what}: volume {:.4} % off", off * 100.0);

        // The top only faces up.
        let at = |i: u32| {
            let p = &mesh.vertices[i as usize * 3..][..3];
            [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
        };
        let mut down = 0.0;
        for t in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] = [at(t[0]), at(t[1]), at(t[2])];
            if [a, b, c].iter().all(|p| (p[2] - HEIGHT).abs() < 1e-4) {
                let area = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / 2.0;
                down += (-area).max(0.0);
            }
        }
        assert!(down < 1e-3, "{what}: {down:.3} mm² of film");
    }
}
