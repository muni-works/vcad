//! Cones on the axis of a hole, a pin or another cone: countersinks as people
//! draw them. Every result has to be closed, keep its surfaces, and have the
//! volume of the shape it stands for, as a mesh and after a STEP round trip.

use std::f64::consts::PI;
use vcad_kernel::Solid;

const T: f64 = 6.0;
const HOLE: f64 = 1.7;
/// Radius of the countersink at the face; 45° down from there.
const WIDE: f64 = 3.0;

/// Volume of a turned shape with the radius `r(z)`.
fn turned(z0: f64, z1: f64, r: impl Fn(f64) -> f64) -> f64 {
    let n = 40_000;
    let dz = (z1 - z0) / f64::from(n);
    let slice = |i| r(z0 + (f64::from(i) + 0.5) * dz).powi(2);
    (0..n).map(slice).sum::<f64>() * PI * dz
}

/// `curved` is the volume of the round parts: facets take a little of it.
fn right(what: &str, solid: &Solid, want: f64, curved: f64) {
    let check = |how: &str, solid: &Solid, segments: u32| {
        assert!(
            solid.degradations().is_empty(),
            "{what}, {how}: {:?}",
            solid.degradations()
        );
        let mesh = solid.to_mesh(segments);
        assert!(
            mesh.boundary_edges().is_empty(),
            "{what}, {how}: not closed"
        );
        let off = solid.volume() - want;
        assert!(
            off.abs() < 0.012 * curved,
            "{what}, {how}: {off:.3} mm³ off"
        );
    };
    check("solid", solid, 96);
    let step = solid.to_step_buffer().unwrap();
    // The reader makes 64 points of a circle.
    check("STEP", &Solid::from_step_buffer(&step).unwrap(), 64);
}

/// Cones from above, ending `small` wide, and the same from below.
fn sinks(at: &[[f64; 2]], small: f64, below: bool) -> Vec<Solid> {
    let long = WIDE - small + 1.0;
    let mut all = Vec::new();
    for [x, y] in at {
        let top = Solid::cone(small, WIDE + 1.0, long, 32);
        all.push(top.translate(*x, *y, T + 1.0 - long));
        if below {
            all.push(Solid::cone(WIDE + 1.0, small, long, 32).translate(*x, *y, -1.0));
        }
    }
    all
}

fn joined(parts: &[Solid]) -> Solid {
    let mut parts = parts.iter();
    let first = parts.next().unwrap().clone();
    parts.fold(first, |all, one| all.union(one))
}

fn plate(at: &[[f64; 2]], small: f64, below: bool) -> f64 {
    let radius = |z: f64| {
        let top = if z >= T - (WIDE - small) {
            WIDE - (T - z)
        } else {
            0.0
        };
        let low = if below && z <= WIDE - small {
            WIDE - z
        } else {
            0.0
        };
        HOLE.max(top).max(low)
    };
    100.0 * 100.0 * T - at.len() as f64 * turned(0.0, T, radius)
}

#[test]
fn a_countersink_is_exact_whatever_its_tip_and_the_order() {
    let around = |k: u32| {
        let turn = f64::from(k) * 40.0 + 20.0;
        let (s, c) = turn.to_radians().sin_cos();
        [50.0 + 30.0 * c, 50.0 + 30.0 * s]
    };
    let ring: Vec<[f64; 2]> = (0..9).map(around).collect();
    let blank = Solid::cube(100.0, 100.0, T);
    // Tip narrower than the hole, as wide, and wider.
    for small in [0.7, HOLE, 2.3] {
        for (at, below) in [(&ring[..1], true), (&ring[..4], false), (&ring[..], false)] {
            let holes: Vec<Solid> = at
                .iter()
                .map(|[x, y]| Solid::cylinder(HOLE, T + 2.0, 32).translate(*x, *y, -1.0))
                .collect();
            let cones = sinks(at, small, below);
            let (holes, cones) = (joined(&holes), joined(&cones));
            let want = plate(at, small, below);
            let round = 100.0 * 100.0 * T - want;
            let what = |order: &str| format!("{} holes, tip {small}, {order}", at.len());
            let first = blank.difference(&holes).difference(&cones);
            right(&what("holes first"), &first, want, round);
            let last = blank.difference(&cones).difference(&holes);
            right(&what("cones first"), &last, want, round);
            let once = blank.difference(&holes.union(&cones));
            right(&what("one tool"), &once, want, round);
        }
    }
}

#[test]
fn a_slanted_plate_and_an_axis_a_hair_off_change_nothing() {
    let at = [[30.0, 35.0]];
    let want = plate(&at, 0.7, true);
    let round = 100.0 * 100.0 * T - want;
    let blank = Solid::cube(100.0, 100.0, T);
    let hole = Solid::cylinder(HOLE, T + 2.0, 32).translate(30.0, 35.0, -1.0);
    let cones = joined(&sinks(&at, 0.7, true));
    let turn = |s: &Solid| s.rotate(17.0, 31.0, 53.0);
    let slanted = turn(&blank)
        .difference(&turn(&hole))
        .difference(&turn(&cones));
    right("slanted", &slanted, want, round);
    // As typed in with three to five places.
    for off in [1e-7, 1e-6, 5e-6, 1e-4, 7e-4] {
        let beside = cones.translate(off, 0.6 * off, 0.0);
        let first = blank.difference(&hole).difference(&beside);
        right(&format!("{off} off"), &first, want, round);
        let last = blank.difference(&beside).difference(&hole);
        right(&format!("{off} off, cone first"), &last, want, round);
    }
}

#[test]
fn a_cone_with_a_sharp_tip_cuts_like_any_other() {
    let blank = Solid::cube(60.0, 60.0, T);
    let cone = Solid::cone(0.0, 5.0, 5.0, 32).translate(30.0, 30.0, 2.0);
    let hole = Solid::cylinder(HOLE, T + 2.0, 32).translate(30.0, 30.0, -1.0);
    let all = 60.0 * 60.0 * T;
    let pit = turned(2.0, T, |z| z - 2.0);
    right("pit", &blank.difference(&cone), all - pit, pit);
    let sunk = turned(0.0, T, |z| HOLE.max(z - 2.0));
    let part = blank.difference(&hole).difference(&cone);
    right("sharp countersink", &part, all - sunk, sunk);
    // The same cone the other way up.
    let up = Solid::cone(5.0, 0.0, 5.0, 32).translate(30.0, 30.0, 3.0);
    let point = turned(T, 8.0, |z| 8.0 - z);
    right("spike", &blank.union(&up), all + point, point);
}

#[test]
fn cones_meet_cones_and_pins_in_a_circle() {
    let at = |s: &Solid, z: f64| s.translate(30.0, 30.0, z);
    let blank = Solid::cube(60.0, 60.0, T);
    let top = at(&Solid::cone(0.5, 6.5, 6.0, 32), 1.0);
    let low = at(&Solid::cone(6.5, 0.5, 6.0, 32), -1.0);
    let waist = |z: f64| {
        let (a, b) = (z - 0.5, 5.5 - z);
        a.max(b)
    };
    let gone = turned(0.0, T, waist);
    let part = blank.difference(&low).difference(&top);
    right("two cones", &part, 60.0 * 60.0 * T - gone, gone);

    let pin = Solid::cylinder(5.0, 20.0, 32);
    let cone = Solid::cone(8.0, 2.0, 12.0, 32).translate(0.0, 0.0, 10.0);
    let r = |z: f64| 8.0 - 0.5 * (z - 10.0);
    let both = turned(10.0, 20.0, |z| r(z).min(5.0));
    let whole = turned(0.0, 20.0, |_| 5.0);
    let of_cone = turned(10.0, 22.0, r);
    right(
        "joined",
        &pin.union(&cone),
        whole + of_cone - both,
        whole + of_cone,
    );
    right("common", &pin.intersection(&cone), both, both);
    right("cut", &pin.difference(&cone), whole - both, whole);
}
