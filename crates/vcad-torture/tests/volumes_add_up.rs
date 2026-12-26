//! What two solids share can be reached three ways, so the volumes of union,
//! difference and intersection check each other. A union that hands both
//! operands back, or loses one, is closed and looks fine by itself. Here it
//! shows.

use vcad_kernel::vcad_kernel_booleans::mesh_report;
use vcad_kernel::Solid;
use vcad_torture::fidelity::corpus;

#[test]
fn union_difference_and_intersection_agree_on_what_is_shared() {
    let volume = |s: &Solid| mesh_report(&s.to_mesh(64)).signed_volume;
    let mut wrong = Vec::new();
    for arr in corpus() {
        let (a, b) = ((arr.build_a)(), (arr.build_b)());
        let (vol_a, vol_b) = (volume(&a), volume(&b));
        let shared = volume(&a.intersection(&b));
        let by_union = vol_a + vol_b - volume(&a.union(&b));
        let by_difference = vol_a - volume(&a.difference(&b));
        // The operands are round shapes in 32 pieces: a few percent of the
        // smaller one is how far their meshes are apart.
        let slack = 0.05 * vol_a.min(vol_b);
        if (by_union - shared).abs() > slack || (by_difference - shared).abs() > slack {
            wrong.push(format!(
                "{}: shared {shared:.1}, by union {by_union:.1}, by difference {by_difference:.1}",
                arr.id
            ));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
