//! The outlines in a written STEP file run the way ISO 10303-42 asks: with
//! `n` the face normal and `t` the direction of travel, `n × t` points into
//! the face. So neighbours use a shared edge in opposite directions, and a
//! flat face's outer outline is counter-clockwise about its normal.
//!
//! Before, every outline of a `.F.` face (a bore, the walls of a pocket) ran
//! the other way.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use vcad_kernel::Solid;

type Entities = BTreeMap<u64, (String, String)>;

fn entities(step: &str) -> Entities {
    let data = step.split_once("DATA;").unwrap().1;
    data.split(';')
        .filter_map(|e| e.trim().strip_prefix('#')?.split_once('='))
        .map(|(id, text)| {
            let (name, args) = text.trim().split_once('(').unwrap();
            let id = id.trim().parse().unwrap();
            (id, (name.trim().to_string(), args.to_string()))
        })
        .collect()
}

fn refs(all: &Entities, id: u64) -> Vec<u64> {
    all[&id]
        .1
        .split('#')
        .skip(1)
        .map(|part| {
            let digits = part.chars().take_while(char::is_ascii_digit).count();
            part[..digits].parse().unwrap()
        })
        .collect()
}

/// The last `.T.` or `.F.` of an entity.
fn flag(all: &Entities, id: u64) -> bool {
    all[&id].1.trim_end().trim_end_matches(')').ends_with(".T.")
}

fn numbers(all: &Entities, id: u64) -> [f64; 3] {
    let args = &all[&id].1;
    let args = &args[args.find('(').unwrap() + 1..args.find(')').unwrap()];
    let n: Vec<f64> = args.split(',').map(|x| x.trim().parse().unwrap()).collect();
    [n[0], n[1], n[2]]
}

/// Points along an edge the way it is travelled, without the last one. An arc
/// runs counter-clockwise about its axis from its first vertex to its second.
fn course(all: &Entities, edge: &[u64], forward: bool) -> Vec<[f64; 3]> {
    let end = |i: usize| numbers(all, refs(all, edge[i])[0]);
    let mut points = vec![end(0)];
    if all[&edge[2]].0 == "CIRCLE" {
        let place = refs(all, refs(all, edge[2])[0]);
        let (c, n) = (numbers(all, place[0]), numbers(all, place[1]));
        let x: [f64; 3] = std::array::from_fn(|i| points[0][i] - c[i]);
        let y = cross(n, x);
        let to_end: [f64; 3] = std::array::from_fn(|i| end(1)[i] - c[i]);
        let mut sweep = dot(to_end, y).atan2(dot(to_end, x)).rem_euclid(2.0 * PI);
        if edge[0] == edge[1] {
            sweep = 2.0 * PI;
        }
        points.extend((1..16).map(|k| {
            let (sin, cos) = (sweep * k as f64 / 16.0).sin_cos();
            std::array::from_fn(|i| c[i] + x[i] * cos + y[i] * sin)
        }));
    }
    points.push(end(1));
    if !forward {
        points.reverse();
    }
    points.pop();
    points
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| {
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        a[j] * b[k] - a[k] * b[j]
    })
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// What is wrong with the outlines, empty if nothing. Also how many faces
/// are written `.F.`, so a test can tell it had some to look at.
fn faults(step: &[u8]) -> (Vec<String>, usize) {
    let all = entities(std::str::from_utf8(step).unwrap());
    let mut faults = Vec::new();
    let mut turned = 0;
    let mut uses: BTreeMap<u64, Vec<bool>> = BTreeMap::new();
    for (&face, (name, _)) in &all {
        if name != "ADVANCED_FACE" {
            continue;
        }
        let same_sense = flag(&all, face);
        turned += usize::from(!same_sense);
        let mut of_face = refs(&all, face);
        let surface = of_face.pop().unwrap();
        let mut areas = Vec::new();
        for bound in of_face {
            let mut corners = Vec::new();
            let mut ends = Vec::new();
            let mut edges = refs(&all, refs(&all, bound)[0]);
            if !flag(&all, bound) {
                edges.reverse();
            }
            for oriented in edges {
                let edge = refs(&all, oriented)[0];
                let forward = flag(&all, oriented) == flag(&all, bound);
                uses.entry(edge).or_default().push(forward);
                let of_edge = refs(&all, edge);
                corners.extend(course(&all, &of_edge, forward));
                let (a, b) = (of_edge[0], of_edge[1]);
                ends.push(if forward { (a, b) } else { (b, a) });
            }
            let n = ends.len();
            if (0..n).any(|i| ends[i].1 != ends[(i + 1) % n].0) {
                faults.push(format!("outline #{bound} is not one closed line"));
            }
            if all[&surface].0 != "PLANE" {
                continue;
            }
            let axis = numbers(&all, refs(&all, refs(&all, surface)[0])[1]);
            let mut area = 0.0;
            for (i, a) in corners.iter().enumerate() {
                let b = corners[(i + 1) % corners.len()];
                area += axis[0] * (a[1] * b[2] - a[2] * b[1])
                    + axis[1] * (a[2] * b[0] - a[0] * b[2])
                    + axis[2] * (a[0] * b[1] - a[1] * b[0]);
            }
            areas.push((bound, area));
        }
        // Not every program says which outline is the outer one.
        let largest = areas.iter().fold(0.0, |m, (_, a)| a.abs().max(m));
        for (bound, area) in areas {
            if ((area > 0.0) == same_sense) != (area.abs() == largest) {
                faults.push(format!(
                    "flat face #{face}: outline #{bound} runs backwards"
                ));
            }
        }
    }
    for (edge, uses) in uses {
        if !matches!(uses[..], [a, b] if a != b) {
            faults.push(format!("edge #{edge} is used {uses:?}"));
        }
    }
    (faults, turned)
}

fn assert_volume(part: &Solid, want: f64, what: &str) {
    let got = part.signed_volume();
    assert!(
        (got - want).abs() < 0.004 * want,
        "{what}: volume {got}, not {want}"
    );
}

fn block() -> Solid {
    Solid::cube(30.0, 30.0, 10.0)
}

fn pocket_and_bore() -> (Solid, f64) {
    let part = block()
        .difference(&Solid::cube(14.0, 14.0, 10.0).translate(8.0, 8.0, 5.0))
        .difference(&Solid::cylinder(3.0, 12.0, 64).translate(15.0, 15.0, -1.0));
    (part, 9000.0 - 14.0 * 14.0 * 5.0 - PI * 9.0 * 5.0)
}

/// Volume of a bore of radius `r` through the wall of a ring, by adding up
/// slices across the bore.
fn wall_bore(r: f64, inner: f64, outer: f64) -> f64 {
    let n = 20_000;
    let step = 2.0 * r / n as f64;
    (0..n)
        .map(|i| {
            let x = -r + (i as f64 + 0.5) * step;
            let wall = (outer * outer - x * x).sqrt() - (inner * inner - x * x).sqrt();
            2.0 * (r * r - x * x).sqrt() * wall * step
        })
        .sum()
}

fn parts() -> Vec<(&'static str, Solid, f64)> {
    let plate = Solid::cube(20.0, 20.0, 10.0);
    let (pocket, pocket_volume) = pocket_and_bore();
    let ball = |r: f64, x: f64, y: f64, z: f64| Solid::sphere(r, 64).translate(x, y, z);
    vec![
        (
            "a plate with a hole",
            plate.difference(&Solid::cylinder(3.0, 12.0, 64).translate(10.0, 10.0, -1.0)),
            4000.0 - PI * 90.0,
        ),
        (
            "a blind pocket",
            plate.difference(&Solid::cube(10.0, 10.0, 12.0).translate(5.0, 5.0, 4.0)),
            3400.0,
        ),
        (
            "a tube",
            Solid::cylinder(10.0, 20.0, 64)
                .difference(&Solid::cylinder(5.0, 22.0, 64).translate(0.0, 0.0, -1.0)),
            PI * 75.0 * 20.0,
        ),
        (
            "half a bore in a side",
            plate.difference(&Solid::cylinder(5.0, 12.0, 64).translate(0.0, 10.0, -1.0)),
            4000.0 - PI * 12.5 * 10.0,
        ),
        ("a bore through a pocket's floor", pocket, pocket_volume),
        (
            "a ring with a bore through its wall",
            Solid::cylinder(18.0, 12.0, 64)
                .difference(&Solid::cylinder(14.0, 14.0, 64).translate(0.0, 0.0, -1.0))
                .difference(
                    &Solid::cylinder(1.6, 40.0, 64)
                        .rotate(0.0, 90.0, 0.0)
                        .translate(0.0, 0.0, 6.0),
                ),
            PI * (18.0 * 18.0 - 14.0 * 14.0) * 12.0 - wall_bore(1.6, 14.0, 18.0),
        ),
        (
            "a cone cut out",
            block().difference(&Solid::cone(2.0, 8.0, 10.0, 64).translate(15.0, 15.0, 2.0)),
            9000.0 - PI * 8.0 / 3.0 * (2.0 * 2.0 + 2.0 * 6.8 + 6.8 * 6.8),
        ),
        (
            "a sphere cut out",
            block().difference(&ball(6.0, 15.0, 15.0, 10.0)),
            9000.0 - 144.0 * PI,
        ),
        (
            "more than half a sphere cut out",
            block().difference(&ball(6.0, 15.0, 15.0, 7.0)),
            9000.0 - 243.0 * PI,
        ),
        (
            "a shallow dimple",
            block().difference(&ball(6.0, 15.0, 15.0, 14.0)),
            9000.0 - 64.0 / 3.0 * PI,
        ),
        (
            "a dome beside a hole",
            block()
                .difference(&Solid::cylinder(2.0, 12.0, 64).translate(4.0, 4.0, -1.0))
                .union(&ball(6.0, 18.0, 18.0, 10.0)),
            9000.0 - 40.0 * PI + 144.0 * PI,
        ),
        (
            "a round pocket with a ball end",
            block()
                .difference(&Solid::cylinder(4.0, 8.0, 64).translate(15.0, 15.0, 5.0))
                .difference(&ball(4.0, 15.0, 15.0, 5.0)),
            9000.0 - 80.0 * PI - 128.0 / 3.0 * PI,
        ),
        (
            "a sphere cut out of a corner",
            block().difference(&ball(6.0, 0.0, 0.0, 10.0)),
            9000.0 - 36.0 * PI,
        ),
        (
            "a torus cut out inside",
            Solid::cube(40.0, 40.0, 20.0)
                .difference(&Solid::torus(10.0, 3.0, 64).translate(20.0, 20.0, 10.0)),
            32_000.0 - 2.0 * PI * PI * 90.0,
        ),
    ]
}

#[test]
fn outlines_run_the_standard_way() {
    for (what, part, want) in parts() {
        assert!(part.can_export_step(), "{what}: not an exact shape");
        let step = part.to_step_buffer().unwrap();
        let (faults, turned) = faults(&step);
        assert!(turned > 0, "{what}: has no .F. face to test");
        assert!(faults.is_empty(), "{what}: {faults:#?}");

        let back = Solid::from_step_buffer(&step).unwrap();
        assert_volume(&back, want, &format!("{what}, read back"));
    }
}

/// A face that was read from a file already runs the standard way, and must
/// not be turned over when it is written again.
#[test]
fn outlines_stay_right_after_reading_and_writing_again() {
    for (what, part, want) in parts() {
        let first = part.to_step_buffer().unwrap();
        let again = Solid::from_step_buffer(&first).unwrap();
        let second = again.to_step_buffer().unwrap();
        let (faults, _) = faults(&second);
        assert!(faults.is_empty(), "{what}: {faults:#?}");
        let back = Solid::from_step_buffer(&second).unwrap();
        assert_volume(&back, want, &format!("{what}, written twice"));
    }
}

/// Turns the outlines of every `.F.` face round, which is how they were
/// written before the fix.
fn old_style(step: &[u8]) -> Vec<u8> {
    let step = std::str::from_utf8(step).unwrap();
    let all = entities(step);
    let turned: BTreeSet<u64> = all
        .iter()
        .filter(|(&id, (name, _))| name == "ADVANCED_FACE" && !flag(&all, id))
        .flat_map(|(&id, _)| {
            let mut bounds = refs(&all, id);
            bounds.pop();
            bounds
        })
        .collect();
    let mut old = String::new();
    for line in step.split_inclusive('\n') {
        let id = line
            .strip_prefix('#')
            .and_then(|rest| rest.split(['=', ' ']).next()?.parse().ok());
        if id.is_some_and(|id| turned.contains(&id)) {
            let (t, f) = (line.replace(".T.", ".F."), line.replace(".F.", ".T."));
            assert_ne!(t, f, "one flag on the line: {line}");
            old.push_str(if line.contains(".T.") { &t } else { &f });
        } else {
            old.push_str(line);
        }
    }
    old.into_bytes()
}

/// Files with the outlines of `.F.` faces the old way round read as the same
/// parts.
#[test]
fn old_style_files_read_the_same() {
    for (what, part, want) in parts() {
        let new = part.to_step_buffer().unwrap();
        let old = old_style(&new);
        assert_ne!(old, new, "{what}: not an old-style file");
        let back = Solid::from_step_buffer(&old).unwrap();
        assert_volume(&back, want, &format!("{what}, old style"));
    }
}

/// Two sphere faces and one circle between them, no flat face to go by. Read
/// back, spheres are meshed more coarsely, hence the wider limit.
#[test]
fn a_sphere_cut_out_of_a_sphere_reads_right() {
    let bite = Solid::sphere(5.0, 64).translate(0.0, 0.0, 9.0);
    let part = Solid::sphere(9.0, 64).difference(&bite);
    let want = 4.0 / 3.0 * PI * 729.0 - PI * 25.0 * 285.0 / 108.0;
    let step = part.to_step_buffer().unwrap();
    let (faults, turned) = faults(&step);
    assert_eq!((faults.len(), turned), (0, 1), "{faults:#?}");
    for (what, file) in [("new", step.clone()), ("old style", old_style(&step))] {
        let got = Solid::from_step_buffer(&file).unwrap().signed_volume();
        assert!(
            (got - want).abs() < 0.03 * want,
            "{what}: {got}, not {want}"
        );
    }
}

/// More than half a sphere cut out of a block, written by Open CASCADE. The
/// outline alone says which part of the sphere is meant.
#[test]
fn a_sphere_cut_out_by_another_program_reads_right() {
    let step = include_bytes!("fixtures/step_outlines_open_cascade.step");
    let (faults, turned) = faults(step);
    assert_eq!((faults.len(), turned > 0), (0, true), "{faults:#?}");
    let part = Solid::from_step_buffer(step).unwrap();
    assert_volume(&part, 9000.0 - 243.0 * PI, "the other program's file");
}

/// A file written before the fix, with its outlines the wrong way round,
/// still reads as the same part.
#[test]
fn an_old_file_reads_as_before() {
    let old = include_bytes!("fixtures/step_outlines_old_style.step");
    let (faults, turned) = faults(old);
    // Six flat outlines backwards, five edges used twice in one direction.
    assert_eq!((faults.len(), turned), (11, 6), "{faults:#?}");
    let part = Solid::from_step_buffer(old).unwrap();
    let (_, want) = pocket_and_bore();
    assert_volume(&part, want, "the old file");

    // Written again, it comes out right.
    let (faults, _) = self::faults(&part.to_step_buffer().unwrap());
    assert!(faults.is_empty(), "{faults:#?}");
}
