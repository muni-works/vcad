//! Cuts whose tool only grazes the part. The check for material left where
//! the tool was used to look all over the tool, so of a graze it saw next to
//! nothing and said nothing.

use vcad_kernel::{Solid, SolidFidelity};

/// A small block grazed by a torus, tube centre `at_x` along x.
fn block_and_torus(at_x: f64) -> (Solid, Solid) {
    let torus = Solid::torus(6.0, 2.26, 32).translate(at_x, 0.0, 0.0);
    (Solid::cube(2.81, 10.6, 1.98), torus)
}

/// Volume of the block outside the torus, by adding up small cubes.
fn block_outside_torus(at_x: f64) -> f64 {
    let step = 0.02;
    let cells = |len: f64| (len / step).round() as u32;
    let mid = |i: u32| (f64::from(i) + 0.5) * step;
    let mut removed = 0u32;
    for i in 0..cells(2.81) {
        for j in 0..cells(10.6) {
            let from_tube = (mid(i) - at_x).hypot(mid(j)) - 6.0;
            for k in 0..cells(1.98) {
                removed += u32::from(from_tube.hypot(mid(k)) < 2.26);
            }
        }
    }
    2.81 * 10.6 * 1.98 - f64::from(removed) * step.powi(3)
}

#[test]
fn a_torus_grazing_a_block_leaves_a_closed_groove() {
    let (block, torus) = block_and_torus(9.664);
    let cut = block.difference(&torus);
    assert_eq!(cut.to_mesh(32).boundary_edges().len(), 0, "open edges");
    let (volume, truth) = (cut.volume(), block_outside_torus(9.664));
    assert!(
        (volume - truth).abs() < 0.01 * truth,
        "volume {volume:.3}, by hand {truth:.3}"
    );
}

#[test]
fn a_cylinder_that_hardly_touches_a_block_leaves_it_exact() {
    // 0.02 mm deep: a chord of 0.89 mm, 0.07 mm³ of 1200.
    let (r, deep) = (5.0f64, 0.02);
    let tool = Solid::cylinder(r, 8.0, 32).translate(20.0 + r - deep, 5.0, -1.0);
    let cut = Solid::cube(20.0, 10.0, 6.0).difference(&tool);
    assert_eq!(cut.fidelity(), SolidFidelity::Analytic);
    assert_eq!(cut.to_mesh(32).boundary_edges().len(), 0, "open edges");
    let removed = 1200.0 - cut.volume();
    assert!((0.0..0.2).contains(&removed), "removed {removed:.4}");
}
