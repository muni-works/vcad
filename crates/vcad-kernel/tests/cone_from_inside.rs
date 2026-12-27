//! A countersink cut from inside a bore: the cone's wide end lies in the
//! bore, its tip points out through the wall. The cut used to be left out
//! without a message.

use vcad_kernel::vcad_kernel_booleans::mesh_report;
use vcad_kernel::{Solid, SolidFidelity};

const INNER: f64 = 20.0;
const OUTER: f64 = 24.0;
const LONG: f64 = 40.0;
/// The countersink's radius at its wide end, and at its narrow end 3 mm on.
const WIDE: f64 = 5.0;
const NARROW: f64 = 2.0;
const HOLE: f64 = 1.5;

fn bore() -> Solid {
    Solid::cylinder(INNER, LONG + 2.0, 64).translate(0.0, 0.0, -1.0)
}

fn tube() -> Solid {
    Solid::cylinder(OUTER, LONG, 64).difference(&bore())
}

/// A tool along x at half height, turned about the tube's axis.
fn aim(tool: Solid, x: f64, turn: f64) -> Solid {
    tool.rotate(0.0, 90.0, 0.0)
        .translate(x, 0.0, LONG / 2.0)
        .rotate(0.0, 0.0, turn)
}

/// The countersink with its wide end at `x`.
fn sink(x: f64, turn: f64) -> Solid {
    aim(Solid::cone(WIDE, NARROW, WIDE - NARROW, 64), x, turn)
}

fn hole(turn: f64) -> Solid {
    aim(Solid::cylinder(HOLE, 14.0, 64), 14.0, turn)
}

/// What the countersink at `x` takes out of the wall, with or without the
/// hole, summed over thin rods along x.
fn taken(x: f64, drilled: bool) -> f64 {
    let n = 1500;
    let step = 2.0 * WIDE / f64::from(n);
    let rod = |i: i32, j: i32| {
        let y = (f64::from(i) + 0.5) * step - WIDE;
        let z = (f64::from(j) + 0.5) * step - WIDE;
        let q = y.hypot(z);
        let wall = |r: f64| (r * r - y * y).sqrt();
        if drilled && q < HOLE {
            return wall(OUTER) - wall(INNER);
        }
        if q > WIDE {
            return 0.0;
        }
        let end = x + (WIDE - q).min(WIDE - NARROW);
        (end.min(wall(OUTER)) - x.max(wall(INNER))).max(0.0)
    };
    let sum: f64 = (0..n)
        .flat_map(|i| (0..n).map(move |j| (i, j)))
        .map(|(i, j)| rod(i, j))
        .sum();
    sum * step * step
}

fn volume(solid: &Solid) -> f64 {
    let report = mesh_report(&solid.to_mesh(512));
    assert_eq!(report.open_edges, 0);
    report.signed_volume
}

/// Exact, closed, and `gone` smaller than the plain tube, also in STEP.
fn right(what: &str, part: &Solid, gone: f64) {
    assert!(
        part.degradations().is_empty(),
        "{what}: {:?}",
        part.degradations()
    );
    assert_ne!(part.fidelity(), SolidFidelity::TriangleSoup, "{what}");
    let whole = volume(&tube());
    let got = whole - volume(part);
    assert!(
        (got - gone).abs() < 0.02 * gone,
        "{what}: {got:.2} instead of {gone:.2} mm³ gone"
    );
    let step = part.to_step_buffer().unwrap();
    let back = Solid::from_step_buffer(&step).unwrap();
    let got = whole - volume(&back);
    assert!(
        (got - gone).abs() < 0.02 * gone,
        "{what}, STEP read back: {got:.2} instead of {gone:.2} mm³ gone"
    );
}

#[test]
fn a_countersink_from_inside_a_bore_is_cut() {
    for x in [18.5, 19.2] {
        right(
            "cone alone",
            &tube().difference(&sink(x, 0.0)),
            taken(x, false),
        );
        let gone = taken(x, true);
        let (cone, drill) = (sink(x, 0.0), hole(0.0));
        right(
            "cone, then hole",
            &tube().difference(&cone).difference(&drill),
            gone,
        );
        right(
            "hole, then cone",
            &tube().difference(&drill).difference(&cone),
            gone,
        );
        right(
            "both at once",
            &tube().difference(&cone.union(&drill)),
            gone,
        );
        let joined = Solid::cylinder(OUTER, LONG, 64).difference(&bore().union(&cone));
        right("joined with the bore", &joined, taken(x, false));
    }
}

#[test]
fn several_countersinks_from_inside_one_bore() {
    let part = [0.0, 60.0, 120.0, 180.0, 240.0, 300.0]
        .into_iter()
        .fold(tube(), |part, turn| {
            part.difference(&sink(19.2, turn)).difference(&hole(turn))
        });
    right("six", &part, 6.0 * taken(19.2, true));
}

/// Where the cone's wide end itself runs through the wall there is no exact
/// cut yet. It has to be made with triangles and say so.
#[test]
fn a_cut_through_the_wide_end_is_never_left_out() {
    // The half without the countersink shows how much coarser the triangles are.
    let half = |part: &Solid, x: f64| {
        let block = Solid::cube(60.0, 60.0, LONG).translate(x, -30.0, 0.0);
        let report = mesh_report(&part.intersection(&block).to_mesh(64));
        assert_eq!(report.open_edges, 0);
        report.signed_volume
    };
    for x in [19.37, 19.6, 19.9] {
        let cone = sink(x, 0.0);
        let joined = Solid::cylinder(OUTER, LONG, 64).difference(&bore().union(&cone));
        for (what, part) in [("alone", tube().difference(&cone)), ("joined", joined)] {
            assert!(!part.degradations().is_empty(), "{what} at {x}: no message");
            let (got, gone) = (half(&part, -60.0) - half(&part, 0.0), taken(x, false));
            assert!(
                (got - gone).abs() < 0.02 * gone,
                "{what} at {x}: {got:.2} instead of {gone:.2} mm³ gone"
            );
        }
    }
}

/// Four countersinks in one row down a tube: each one's straight side meets the
/// wall at the same angle as the others' outlines. Two corners a millionth apart
/// made an edge that other programs drop, with the whole cone.
#[test]
fn a_row_of_countersinks_has_no_edge_without_a_length() {
    let mut part = Solid::cylinder(33.5, 120.0, 64)
        .difference(&Solid::cylinder(30.0, 122.0, 64).translate(0.0, 0.0, -1.0));
    for z in [18.0, 46.0, 74.0, 102.0] {
        let cone = Solid::cone(WIDE, 2.28, WIDE - 2.28, 64)
            .rotate(0.0, 90.0, 0.0)
            .translate(29.2, 0.0, z)
            .rotate(0.0, 0.0, 40.0);
        part = part.difference(&cone);
    }
    assert!(part.degradations().is_empty(), "{:?}", part.degradations());
    let topo = &part.as_brep().unwrap().topology;
    let place = |he| topo.vertices[topo.half_edges[he].origin].point;
    let shortest = topo
        .half_edges
        .iter()
        .filter_map(|(id, edge)| {
            let next = edge.next?;
            let ring = edge.origin == topo.half_edges[next].origin;
            (!ring).then(|| (place(next) - place(id)).norm())
        })
        .fold(f64::MAX, f64::min);
    assert!(shortest > 1e-4, "an edge of {shortest:.2e} mm");
}

/// Rows side by side: a strip of the bore's wall between them had an outline
/// that ran out to a point and back, and the next countersink didn't cut it.
#[test]
fn rows_of_countersinks_side_by_side_stay_exact() {
    let long = 160.0;
    let start = Solid::cylinder(OUTER, long, 64)
        .difference(&Solid::cylinder(INNER, long + 2.0, 64).translate(0.0, 0.0, -1.0));
    let whole = volume(&start);
    let mut part = start;
    for turn in [-60.0, -20.0, 20.0, 60.0] {
        for z in [15.0, 43.0] {
            part = part.difference(&sink(19.2, turn).translate(0.0, 0.0, z - LONG / 2.0));
        }
    }
    assert!(part.degradations().is_empty(), "{:?}", part.degradations());
    let (got, gone) = (whole - volume(&part), 8.0 * taken(19.2, false));
    assert!(
        (got - gone).abs() < 0.02 * gone,
        "{got:.2} instead of {gone:.2} mm³ gone"
    );
}
