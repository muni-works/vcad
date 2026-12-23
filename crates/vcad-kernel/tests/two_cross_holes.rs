//! Tubes with two round cross holes in line, one above the other.
//!
//! A hole's widest place is often an edge of its outline, not a corner, and
//! both holes then have their corners there at the same angle of the wall.
//! The strips beside the holes became wedges with corners along one side,
//! and lost a thin triangle or doubled back on themselves: nicks at the
//! second hole's edge, or a slit 0.008 mm wide right through the wall.

use std::collections::HashMap;

use vcad_kernel::Solid;

const HEIGHT: f64 = 40.0;
const HOLE: f64 = 2.25;
const LOW: f64 = 12.0;

/// Outer and inner radius.
const TUBES: [(f64, f64); 3] = [(15.0, 12.0), (20.0, 18.0), (21.55, 19.05)];

fn tube(outer: f64, inner: f64) -> Solid {
    Solid::cylinder(outer, HEIGHT, 32)
        .difference(&Solid::cylinder(inner, HEIGHT + 2.0, 32).translate(0.0, 0.0, -1.0))
}

fn hole(z: f64) -> Solid {
    Solid::cylinder(HOLE, 60.0, 32)
        .translate(0.0, 0.0, -30.0)
        .rotate(0.0, 90.0, 0.0)
        .translate(0.0, 0.0, z)
}

/// Edges of the exact result that are not shared by exactly two faces.
fn unmatched_edges(s: &Solid) -> usize {
    let topo = &s.as_brep().expect("exact result").topology;
    let mut uses: HashMap<[[i64; 3]; 2], usize> = HashMap::new();
    for face in topo.faces.values() {
        for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let pts: Vec<[i64; 3]> = topo
                .loop_half_edges(lp)
                .map(|h| {
                    let p = topo.vertices[topo.half_edges[h].origin].point;
                    [p.x, p.y, p.z].map(|c| (c * 1e4).round() as i64)
                })
                .collect();
            for (i, &p) in pts.iter().enumerate() {
                let q = pts[(i + 1) % pts.len()];
                *uses.entry(if p < q { [p, q] } else { [q, p] }).or_default() += 1;
            }
        }
    }
    uses.values().filter(|&&n| n != 2).count()
}

fn check(name: &str, s: &Solid, expected: f64) {
    let open = s.to_mesh(32).boundary_edges().len();
    assert_eq!(open, 0, "{name}: open edges");
    // The two holes don't touch, so they take away twice what one does.
    let volume = s.volume();
    assert!(
        (volume - expected).abs() < 1e-4 * expected,
        "{name}: volume {volume}, expected {expected}"
    );
    assert_eq!(
        unmatched_edges(s),
        0,
        "{name}: edges not shared by two faces"
    );
}

fn sweep(outer: f64, inner: f64) {
    let tube = tube(outer, inner);
    let low = tube.difference(&hole(LOW));
    for apart in [5.0, 8.0, 11.0, 12.0, 14.0, 15.0, 16.0] {
        let expected = low.volume() + tube.difference(&hole(LOW + apart)).volume() - tube.volume();
        let high = hole(LOW + apart);
        check(
            &format!("r {outer}, {apart} apart, one after the other"),
            &low.difference(&high),
            expected,
        );
        check(
            &format!("r {outer}, {apart} apart, both at once"),
            &tube.difference(&hole(LOW).union(&high)),
            expected,
        );
    }
}

#[test]
fn two_holes_in_a_small_tube() {
    sweep(TUBES[0].0, TUBES[0].1);
}

#[test]
fn two_holes_in_a_thin_walled_tube() {
    sweep(TUBES[1].0, TUBES[1].1);
}

#[test]
fn two_holes_in_a_wide_tube() {
    sweep(TUBES[2].0, TUBES[2].1);
}

/// The bore and both holes joined to one tool first, as a document does it.
#[test]
fn bore_and_holes_as_one_tool() {
    for (outer, inner) in TUBES {
        for apart in [5.0, 9.0, 12.0, 14.0, 15.0, 16.0] {
            let bore = Solid::cylinder(inner, HEIGHT + 2.0, 32).translate(0.0, 0.0, -1.0);
            let tool = bore.union(&hole(LOW)).union(&hole(LOW + apart));
            let cut = Solid::cylinder(outer, HEIGHT, 32).difference(&tool);
            let tube = tube(outer, inner);
            let expected = tube.difference(&hole(LOW)).volume()
                + tube.difference(&hole(LOW + apart)).volume()
                - tube.volume();
            check(
                &format!("r {outer}, {apart} apart, one tool"),
                &cut,
                expected,
            );
        }
    }
}

/// Four holes in line, in every order: a new hole lands above, below or
/// between the ones before it. Between two of them it is exactly as wide as
/// the strip they left.
#[test]
fn a_row_of_holes_in_any_order() {
    const HEIGHTS: [f64; 4] = [6.0, 14.0, 22.0, 33.0];
    for (outer, inner) in TUBES {
        let tube = tube(outer, inner);
        let one = tube.volume() - tube.difference(&hole(LOW)).volume();
        for order in [
            [0, 1, 2, 3],
            [3, 2, 1, 0],
            [0, 3, 1, 2],
            [0, 1, 3, 2],
            [1, 3, 0, 2],
        ] {
            let mut s = tube.clone();
            for (i, k) in order.into_iter().enumerate() {
                s = s.difference(&hole(HEIGHTS[k]));
                check(
                    &format!("r {outer}, order {order:?}, {} holes", i + 1),
                    &s,
                    tube.volume() - (i + 1) as f64 * one,
                );
            }
        }
    }
}
