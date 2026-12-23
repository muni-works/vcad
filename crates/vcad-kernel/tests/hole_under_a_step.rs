//! Round holes in a plate, partly under a block that stands on it.
//!
//! The plate's top is open only beside the block, so the hole breaks out
//! there and has a flat ceiling under the block. That ceiling used to face the
//! wrong way, and from the second hole on the top's opening overlapped itself.

use std::f64::consts::PI;

use vcad_kernel::Solid;

const R: f64 = 3.0;

fn stepped_plate() -> Solid {
    Solid::cube(80.0, 80.0, 10.0)
        .translate(-40.0, -40.0, 0.0)
        .union(&Solid::cube(60.0, 36.0, 10.0).translate(-30.0, -18.0, 10.0))
}

fn check(name: &str, holes: &[(f64, f64)], exact: bool) {
    let drill = |&(x, y): &(f64, f64)| Solid::cylinder(R, 10.0, 0).translate(x, y, 0.0);
    let mut one_by_one = stepped_plate();
    for hole in holes {
        one_by_one = one_by_one.difference(&drill(hole));
    }
    let tool = holes
        .iter()
        .map(drill)
        .reduce(|all, next| all.union(&next))
        .expect("a hole");
    let at_once = stepped_plate().difference(&tool);
    let drilled = holes.len() as f64 * PI * R * R * 10.0;
    let volume = 80.0 * 80.0 * 10.0 + 60.0 * 36.0 * 10.0 - drilled;
    // Cut as triangles, a hole has 32 sides and is 0.6 % smaller.
    let tolerance = if exact { 1.0 } else { 0.01 * drilled };
    for (way, part) in [("one by one", one_by_one), ("at once", at_once)] {
        let faces = part.as_brep().expect("a solid").topology.faces.len();
        assert!(
            !exact || faces < 40,
            "{name}, {way}: fell back to triangles"
        );
        for merged in [part.clone(), part.merge_coplanar_faces()] {
            let open = merged.to_mesh(64).boundary_edges().len();
            assert_eq!(open, 0, "{name}, {way}: open edges");
            let got = merged.volume();
            assert!(
                (got - volume).abs() < tolerance,
                "{name}, {way}: volume {got}, expected {volume}"
            );
        }
    }
}

#[test]
fn under_the_corners() {
    check("one corner", &[(30.0, 18.0)], true);
    check("two corners", &[(30.0, 18.0), (-30.0, 18.0)], true);
    check(
        "four corners",
        &[(30.0, 18.0), (-30.0, 18.0), (-30.0, -18.0), (30.0, -18.0)],
        true,
    );
}

#[test]
fn close_to_a_corner_or_side() {
    check("close to a corner", &[(29.0, 16.7)], true);
    check("side", &[(30.0, 3.0), (30.0, -8.0), (-30.0, 1.0)], false);
    check("beside the side", &[(31.2, 4.0), (-26.0, -19.1)], false);
}
