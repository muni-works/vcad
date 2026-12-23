//! Plates with windows through their edge and flat-sided holes beside them.
//!
//! A face used to be cut along the full lines of a window's or hole's sides,
//! right across the plate, unless the face held nothing but whole holes. The
//! plate then fell into dozens of pieces, and what crossed them next lost
//! corners or left doubled edges.

use std::collections::HashMap;
use std::f64::consts::TAU;

use vcad_kernel::vcad_kernel_math::{Point2, Point3, Vec3};
use vcad_kernel::vcad_kernel_sketch::{SketchProfile, SketchSegment};
use vcad_kernel::Solid;

const THICK: f64 = 5.0;

/// A straight-sided block over `outline`, from `z` up by `height`.
fn block(outline: &[(f64, f64)], z: f64, height: f64) -> Solid {
    let point = |i: usize| {
        let (x, y) = outline[i % outline.len()];
        Point2::new(x, y)
    };
    let sides = (0..outline.len())
        .map(|i| SketchSegment::Line {
            start: point(i),
            end: point(i + 1),
        })
        .collect();
    let profile = SketchProfile::new(Point3::new(0.0, 0.0, z), Vec3::x(), Vec3::y(), sides)
        .expect("closed outline");
    Solid::extrude(profile, Vec3::new(0.0, 0.0, height)).expect("block")
}

fn area(outline: &[(f64, f64)]) -> f64 {
    let n = outline.len();
    let twice: f64 = (0..n)
        .map(|i| {
            let (a, b) = (outline[i], outline[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum();
    twice.abs() / 2.0
}

fn arc(x: f64, y: f64, r: f64, from: f64, to: f64, steps: usize) -> Vec<(f64, f64)> {
    (0..=steps)
        .map(|i| {
            let a = (from + (to - from) * i as f64 / steps as f64).to_radians();
            (x + r * a.cos(), y + r * a.sin())
        })
        .collect()
}

fn round_hole(x: f64, y: f64, r: f64) -> Vec<(f64, f64)> {
    (0..24)
        .map(|i| {
            let a = TAU * i as f64 / 24.0;
            (x + r * a.cos(), y + r * a.sin())
        })
        .collect()
}

/// A window of width 12 with rounded upper corners, from y = `low` to 13.
fn window(x: f64, low: f64) -> Vec<(f64, f64)> {
    let mut outline = vec![(x - 6.0, low), (x + 6.0, low)];
    outline.extend(arc(x + 3.0, 10.0, 3.0, 0.0, 90.0, 6));
    outline.extend(arc(x - 3.0, 10.0, 3.0, 90.0, 180.0, 6));
    outline
}

/// Wider above than at its lower edge, which lies on y = 0.
fn plate() -> Vec<(f64, f64)> {
    vec![
        (-38.0, 0.0),
        (38.0, 0.0),
        (44.0, 11.0),
        (47.0, 52.0),
        (-47.0, 52.0),
        (-44.0, 11.0),
    ]
}

fn holes() -> Vec<Vec<(f64, f64)>> {
    [(-31.0, 17.0), (31.0, 17.0), (-31.0, 40.0), (31.0, 40.0)]
        .iter()
        .map(|&(x, y)| round_hole(x, y, 2.2))
        .collect()
}

fn through(outline: &[(f64, f64)]) -> Solid {
    block(outline, -1.0, THICK + 2.0)
}

/// How often each edge of the exact result is used.
fn edge_uses(s: &Solid) -> HashMap<[[i64; 3]; 2], usize> {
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
    uses
}

fn check(name: &str, s: &Solid, volume: f64) {
    assert_eq!(
        s.to_mesh(32).boundary_edges().len(),
        0,
        "{name}: open edges"
    );
    let got = s.volume();
    assert!(
        (got - volume).abs() < 1e-5 * volume,
        "{name}: volume {got}, expected {volume}"
    );
    assert!(
        edge_uses(s).values().all(|&n| n == 2),
        "{name}: edges not shared by two faces"
    );
}

fn check_faces(name: &str, s: &Solid, faces: usize) {
    let count = s.as_brep().expect("exact result").topology.faces.len();
    assert_eq!(count, faces, "{name}: faces");
}

/// Volume and number of faces of the plate with two windows and four holes.
fn expected() -> (f64, usize) {
    let windows = 2.0 * area(&window(0.0, 0.0));
    let holes = holes();
    let cut: f64 = holes.iter().map(|h| area(h)).sum();
    // Top and bottom; six sides, the lower one in three parts; a window has
    // two straight sides, an upper side and two corners of six.
    let faces = 2 + 8 + 2 * (3 + 12) + holes.len() * 24;
    ((area(&plate()) - windows - cut) * THICK, faces)
}

#[test]
fn windows_and_holes_as_one_tool() {
    let mut tool = through(&window(-14.0, -7.0)).union(&through(&window(14.0, -7.0)));
    for hole in holes() {
        tool = tool.union(&through(&hole));
    }
    let (volume, faces) = expected();
    let part = block(&plate(), 0.0, THICK).difference(&tool);
    check("one tool", &part, volume);
    check_faces("one tool", &part, faces);
}

#[test]
fn windows_first_or_last() {
    let (volume, faces) = expected();
    let windows = [window(-14.0, -7.0), window(14.0, -7.0)];
    let first: Vec<_> = windows.iter().cloned().chain(holes()).collect();
    let last: Vec<_> = holes().into_iter().chain(windows).collect();
    for (name, order) in [("windows first", first), ("windows last", last)] {
        let part = order.iter().fold(block(&plate(), 0.0, THICK), |s, o| {
            s.difference(&through(o))
        });
        check(name, &part, volume);
        check_faces(name, &part, faces);
    }
}

/// A slot around part of a round recess, its inner side just inside the
/// recess. It cuts a thin crescent off the recess floor, whose middle is
/// nowhere near its centre, and on the top it starts and ends on the recess.
#[test]
fn slot_along_the_rim_of_a_recess() {
    let body = block(
        &[(-30.0, -30.0), (30.0, -30.0), (30.0, 30.0), (-30.0, 30.0)],
        0.0,
        THICK,
    );
    // The sides of a circle's outline over `2 * half` degrees, as triangles
    // from the centre.
    let sector = |r: f64, half: f64, steps: usize| {
        let step = (2.0 * half).to_radians() / steps as f64;
        0.5 * r * r * steps as f64 * step.sin()
    };
    for r in [14.0, 16.7] {
        let recess: Vec<_> = arc(0.0, 0.0, r, 0.0, 360.0, 48)[1..].to_vec();
        let sunk = body.difference(&block(&recess, THICK - 1.0, 2.0));
        for gap in [0.1, 0.3] {
            for (half, corners) in [(45.0, 12), (60.0, 16)] {
                for steps in [20, 30] {
                    let mut slot = arc(0.0, 0.0, r + 7.8, -half, half, 40);
                    slot.extend(arc(0.0, 0.0, r - gap, half, -half, steps));
                    let part = sunk.difference(&through(&slot));
                    let crescent = sector(r, half, corners) - sector(r - gap, half, steps);
                    let volume = (3600.0 - area(&slot)) * THICK - (area(&recess) - crescent);
                    let name = format!("r {r}, {gap} inside, {half} degrees, {steps} sides");
                    check(&name, &part, volume);
                }
            }
        }
    }
}

/// A box across part of a disc: its outline on the disc's faces ends at the
/// rim, at the same points as the cut in the rim's wall.
#[test]
fn outline_ends_on_the_true_rim() {
    for (r, side) in [(30.0, 29.55), (41.0, 38.95), (58.5, 55.575)] {
        let disc = Solid::cylinder(r, 4.0, 32);
        let part = disc.union(&Solid::cube(1.6 * r, 1.3 * r, 4.0).translate(-side, 2.0, 0.0));
        let topo = &part.as_brep().expect("exact result").topology;
        let points: Vec<Point3> = topo.vertices.values().map(|v| v.point).collect();
        for (i, p) in points.iter().enumerate() {
            for q in &points[i + 1..] {
                let d = (*p - *q).norm();
                assert!(!(1e-6..5e-3).contains(&d), "{p:?} and {q:?} are {d} apart");
            }
        }
        assert_eq!(part.to_mesh(32).boundary_edges().len(), 0, "open edges");
    }
}

/// Two blocks on one plane, a few degrees apart, where a corner of one pokes
/// 0.008 mm out of the other's side. The top and bottom of that corner are
/// tiny, and were dropped while its sides were kept.
#[test]
fn corner_just_through_a_side() {
    let turned = |angle: f64, x: f64, y: f64| {
        Solid::cube(2.9, 2.345, 3.5)
            .translate(-1.45, -1.173, 0.0)
            .rotate(0.0, 0.0, angle)
            .translate(x, y, -14.0)
    };
    let both = turned(303.0, 15.168, -23.357).union(&turned(299.0, 13.502, -24.358));
    assert_eq!(both.to_mesh(32).boundary_edges().len(), 0, "open edges");
    assert!(
        edge_uses(&both).values().all(|&n| n == 2),
        "edges not shared by two faces"
    );
}
