//! Joins on a flat face that already has a hole. A cut that passes beside a
//! long hole, inside the circle drawn around it but clear of the hole itself,
//! must not be left out.

use vcad_kernel::Solid;

fn block(at: [f64; 3], size: [f64; 3]) -> Solid {
    let [x, y, z] = at;
    Solid::cube(size[0], size[1], size[2]).translate(x, y, z)
}

/// The blocks lie on whole millimetres, so their volume is a count.
fn right(solid: &Solid, want: f64) {
    let mesh = solid.to_mesh(32);
    assert!(mesh.boundary_edges().is_empty(), "not closed");
    let off = solid.volume() - want;
    assert!(off.abs() < 1e-3, "{off:.3} mm³ off");
}

#[test]
fn blocks_joined_to_a_notched_plate() {
    let got = Solid::cube(14.0, 14.0, 6.0)
        .union(&block([3.0, 1.0, 0.0], [7.0, 3.0, 3.0]))
        .difference(&block([12.0, 10.0, 5.0], [4.0, 4.0, 6.0]))
        .union(&block([5.0, 3.0, 3.0], [2.0, 10.0, 5.0]))
        .union(&block([2.0, 3.0, -1.0], [4.0, 7.0, 1.0]))
        .union(&block([11.0, 8.0, 4.0], [10.0, 1.0, 4.0]));
    right(&got, 1270.0);
}

#[test]
fn a_wide_block_joined_over_a_pocket() {
    let got = Solid::cube(14.0, 14.0, 6.0)
        .union(&block([6.0, 3.0, 2.0], [1.0, 11.0, 7.0]))
        .difference(&block([0.0, 5.0, 3.0], [2.0, 12.0, 1.0]))
        .difference(&block([1.0, 12.0, 4.0], [2.0, 11.0, 4.0]))
        .difference(&block([10.0, 1.0, 2.0], [1.0, 5.0, 4.0]))
        .union(&block([7.0, 0.0, 4.0], [6.0, 10.0, 5.0]));
    right(&got, 1353.0);
}
