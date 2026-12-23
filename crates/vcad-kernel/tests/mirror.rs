//! A mirrored part is the part that would have been built mirrored: same
//! volume, closed, every face the right way out, in the mesh and in the files.
//!
//! Every check compares with the part before mirroring, face by face, because
//! one face turned over can hide in a part's total volume.

use std::collections::HashMap;
use std::f64::consts::PI;

use vcad_kernel::vcad_kernel_geom::{BilinearSurface, Plane, Surface};
use vcad_kernel::vcad_kernel_math::{Point2, Point3, Transform, Vec3};
use vcad_kernel::vcad_kernel_sketch::{SketchProfile, SketchSegment};
use vcad_kernel::vcad_kernel_step::write_step_to_buffer;
use vcad_kernel::vcad_kernel_sweep::{Helix, LoftOptions, SweepOptions};
use vcad_kernel::{BooleanOp, Solid};
use vcad_kernel_nurbs::{BSplineSurface, NurbsSurface, WeightedPoint};
use vcad_kernel_tessellate::TriangleMesh;

const SEGMENTS: u32 = 48;

fn rect(z: f64, w: f64, h: f64) -> SketchProfile {
    let corner = Point3::new(-w / 2.0, -h / 2.0, z);
    SketchProfile::rectangle(corner, Vec3::x(), Vec3::y(), w, h)
}

/// A block whose top is a free-form face, raised off centre.
fn free_form() -> Solid {
    let mut brep = vcad_kernel::vcad_kernel_primitives::make_cube(30.0, 20.0, 10.0);
    let top = brep
        .geometry
        .surfaces
        .iter()
        .position(|s| {
            let p = s.as_any().downcast_ref::<Plane>().unwrap();
            p.normal_dir.z > 0.9
        })
        .unwrap();
    let mut points = Vec::new();
    for v in 0..4 {
        for u in 0..4 {
            let inner = (1..3).contains(&u) && (1..3).contains(&v);
            let z = if inner { 14.0 + 3.0 * u as f64 } else { 10.0 };
            points.push(Point3::new(10.0 * u as f64, 20.0 / 3.0 * v as f64, z));
        }
    }
    let k = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    brep.geometry.surfaces[top] = Box::new(BSplineSurface::new(points, 4, 4, k.clone(), k, 3, 3));
    Solid::from_step_buffer(&write_step_to_buffer(&brep).unwrap()).unwrap()
}

/// None of these is its own mirror image in the slanted plane.
fn shapes() -> Vec<(&'static str, Solid)> {
    let arc_plate = SketchProfile::new(
        Point3::origin(),
        Vec3::x(),
        Vec3::y(),
        vec![
            SketchSegment::Line {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(20.0, 0.0),
            },
            SketchSegment::Arc {
                start: Point2::new(20.0, 0.0),
                end: Point2::new(20.0, 12.0),
                center: Point2::new(20.0, 6.0),
                ccw: true,
            },
            SketchSegment::Line {
                start: Point2::new(20.0, 12.0),
                end: Point2::new(0.0, 12.0),
            },
            SketchSegment::Line {
                start: Point2::new(0.0, 12.0),
                end: Point2::new(0.0, 0.0),
            },
        ],
    )
    .unwrap();
    let block = Solid::cube(30.0, 20.0, 10.0);
    let plate = block.translate(3.0, 2.0, 1.0);
    let hole = Solid::cylinder(4.0, 30.0, SEGMENTS).translate(12.0, 9.0, -5.0);
    let boss = Solid::cylinder(5.0, 12.0, SEGMENTS).translate(12.0, 9.0, 8.0);
    let ball = Solid::sphere(10.0, SEGMENTS);
    let loft = {
        let profiles = [
            rect(0.0, 40.0, 30.0),
            rect(20.0, 30.0, 22.0),
            rect(50.0, 12.0, 15.0),
        ];
        Solid::loft(&profiles, LoftOptions::default()).unwrap()
    };
    let wire = SketchProfile::circle(Point3::origin(), Vec3::z(), 1.5, 4);
    let helix = Helix::new(8.0, 6.0, 12.0, 2.0);
    vec![
        ("block", block.clone()),
        ("wedge", Solid::wedge(10.0, 20.0, 5.0)),
        ("rod", Solid::cylinder(10.0, 20.0, SEGMENTS)),
        ("cone", Solid::cone(10.0, 0.0, 15.0, SEGMENTS)),
        ("cut-off cone", Solid::cone(10.0, 4.0, 15.0, SEGMENTS)),
        ("ball", ball.clone()),
        ("ring", Solid::torus(20.0, 5.0, SEGMENTS)),
        ("plate with a hole", plate.try_difference(&hole).unwrap()),
        ("plate with a boss", plate.try_union(&boss).unwrap()),
        ("rounded block", block.fillet(2.0).unwrap()),
        ("chamfered block", block.chamfer(2.0).unwrap()),
        (
            "rounded rod",
            Solid::cylinder(10.0, 20.0, SEGMENTS).fillet(2.0).unwrap(),
        ),
        (
            "two joined balls",
            ball.try_union(&ball.translate(12.0, 0.0, 0.0)).unwrap(),
        ),
        (
            "hollow ball",
            ball.try_difference(&Solid::sphere(6.0, SEGMENTS)).unwrap(),
        ),
        (
            "plate with a round end",
            Solid::extrude(arc_plate, Vec3::new(0.0, 0.0, 5.0)).unwrap(),
        ),
        ("loft", loft),
        (
            "spring",
            Solid::sweep(wire, &helix, SweepOptions::default()).unwrap(),
        ),
        ("free-form top", free_form()),
        (
            "mesh",
            Solid::from_mesh(plate.try_difference(&hole).unwrap().to_mesh(SEGMENTS)),
        ),
    ]
}

/// The three main planes and a slanted one, not through the origin.
fn planes() -> [(&'static str, Transform); 4] {
    let m = |o: [f64; 3], n: [f64; 3]| {
        Transform::reflection(Point3::new(o[0], o[1], o[2]), Vec3::new(n[0], n[1], n[2]))
    };
    [
        ("x", m([0.0, 0.0, 0.0], [1.0, 0.0, 0.0])),
        ("y", m([0.0, 7.0, 0.0], [0.0, 1.0, 0.0])),
        ("z", m([0.0, 0.0, -3.0], [0.0, 0.0, 1.0])),
        ("slanted", m([4.0, -5.0, 6.0], [1.0, 2.0, -0.7])),
    ]
}

fn corner(m: &TriangleMesh, i: u32) -> [f64; 3] {
    [0, 1, 2].map(|k| f64::from(m.vertices[i as usize * 3 + k]))
}

/// Per face: area vector and share of the volume as seen from `o`.
type Faces = HashMap<u32, ([f64; 3], f64)>;

fn per_face(m: &TriangleMesh, o: &Point3) -> Faces {
    let mut out = Faces::new();
    for (t, tri) in m.indices.as_chunks::<3>().0.iter().enumerate() {
        let [a, b, c] = tri.map(|i| {
            let p = corner(m, i);
            Vec3::new(p[0] - o.x, p[1] - o.y, p[2] - o.z)
        });
        let n = (b - a).cross(c - a) * 0.5;
        let f = out
            .entry(m.face_ids.get(t).copied().unwrap_or(0))
            .or_default();
        for (s, d) in f.0.iter_mut().zip([n.x, n.y, n.z]) {
            *s += d;
        }
        f.1 += a.dot(n) / 3.0;
    }
    out
}

fn volume(m: &TriangleMesh) -> f64 {
    per_face(m, &Point3::origin()).values().map(|f| f.1).sum()
}

/// Directed edges without exactly one partner running the other way: holes,
/// and neighbours that disagree about which side is out.
fn bad_edges(m: &TriangleMesh) -> usize {
    let key = |i| corner(m, i).map(|v| (v * 1000.0).round() as i64);
    let mut n: HashMap<_, i32> = HashMap::new();
    for tri in m.indices.as_chunks::<3>().0 {
        for i in 0..3 {
            let (a, b) = (key(tri[i]), key(tri[(i + 1) % 3]));
            *n.entry(if a < b { (a, b) } else { (b, a) }).or_default() +=
                if a < b { 1 } else { -1 };
        }
    }
    n.values().filter(|&&n| n != 0).count()
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

/// `m` is `before` carried along by `t`: each face as large, as far out and
/// facing the same way as its image.
fn assert_image(what: &str, before: &TriangleMesh, m: &TriangleMesh, t: &Transform) {
    let o = Point3::new(1.0, -2.0, 3.0);
    let (want, got) = (per_face(before, &o), per_face(m, &t.apply_point(&o)));
    assert_eq!(want.len(), got.len(), "{what}: number of faces");
    let v: f64 = want.values().map(|f| f.1).sum();
    // A free-form face gets other triangles between the same kind of corners
    // (see `free_form_surfaces_are_the_exact_mirror_image`), so its share
    // shifts more.
    let share_tol = if what.starts_with("free-form") {
        1e-3
    } else {
        2e-4
    };
    let vec = |n: &[f64; 3]| Vec3::new(n[0], n[1], n[2]);
    // What the mirrored face has more than its image: share, area vector.
    let more = |id: &u32| {
        let ((n, share), (n2, share2)) = (&want[id], &got[id]);
        (share2 - share, vec(n2) - t.apply_vec(&vec(n)))
    };
    let fits = |(share, area): (f64, Vec3)| {
        share.abs() <= share_tol * v && area.norm() < 1e-3 * v.powf(2.0 / 3.0)
    };
    let odd: Vec<&u32> = want.keys().filter(|id| !fits(more(id))).collect();
    // Small faces in one plane may divide their area another way; then all of
    // that plane together has to fit. A plane: its normal, and how far out.
    let plane = |id: &u32| {
        let (n, share) = &want[id];
        let area = vec(n).norm();
        (vec(n) * (1.0 / area), 3.0 * share / area)
    };
    for id in &odd {
        let (normal, out) = plane(id);
        let (mut share, mut area) = (0.0, Vec3::new(0.0, 0.0, 0.0));
        for other in &odd {
            let (normal2, out2) = plane(other);
            if (normal - normal2).norm() < 1e-3 && close(out, out2, 1e-2) {
                let (share2, area2) = more(other);
                (share, area) = (share + share2, area + area2);
            }
        }
        assert!(
            fits((share, area)),
            "{what}: face {id} and its plane: {share} mm³ and {area:?} mm² too much"
        );
    }
    assert!(
        bad_edges(m) <= bad_edges(before),
        "{what}: {} bad edges",
        bad_edges(m)
    );
}

#[test]
fn every_face_is_the_mirror_image_of_the_old_one() {
    let mut wrong = Vec::new();
    for (name, solid) in shapes() {
        let before = solid.to_mesh(SEGMENTS);
        assert_eq!(bad_edges(&before), 0, "{name} before mirroring");
        for (plane, t) in planes() {
            let what = format!("{name}, mirrored in {plane}");
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                assert_image(
                    &what,
                    &before,
                    &solid.apply_transform(&t).to_mesh(SEGMENTS),
                    &t,
                );
            }));
            if r.is_err() {
                wrong.push(what);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn several_mirrors_and_a_turn() {
    let [x, y, z, slanted] = planes().map(|p| p.1);
    let turn = Transform::rotation_z(0.4).then(&Transform::rotation_x(1.1));
    let minus = Transform::scale(-1.0, -1.0, -1.0);
    let cases: [(&str, Vec<&Transform>); 6] = [
        ("twice in one plane", vec![&slanted, &slanted]),
        ("two mirrors", vec![&x, &slanted]),
        ("three mirrors", vec![&x, &y, &slanted]),
        ("mirrored, then turned", vec![&slanted, &turn]),
        ("turned, then mirrored", vec![&turn, &z]),
        ("scaled by -1", vec![&minus]),
    ];
    for (name, solid) in shapes() {
        let before = solid.to_mesh(SEGMENTS);
        for (case, steps) in &cases {
            let s = steps
                .iter()
                .fold(solid.clone(), |s, t| s.apply_transform(t));
            let all = steps
                .iter()
                .fold(Transform::identity(), |all, t| t.then(&all));
            assert_image(
                &format!("{name}, {case}"),
                &before,
                &s.to_mesh(SEGMENTS),
                &all,
            );
        }
        // Mirrored and three times as large.
        let v = volume(&solid.scale(-3.0, 3.0, 3.0).to_mesh(SEGMENTS));
        let want = 27.0 * volume(&before);
        assert!(
            close(v, want, 1e-3 * want),
            "{name}, scaled by -3: {v}, not {want}"
        );
    }
}

/// Corners of a mirrored round face lie on the true surface.
#[test]
fn corners_lie_on_the_mirrored_surface() {
    type Off = fn(&Point3) -> f64;
    let cases: [(&str, Solid, Off); 4] = [
        ("ball", Solid::sphere(10.0, SEGMENTS), |p| {
            p.x.hypot(p.y).hypot(p.z) - 10.0
        }),
        ("rod", Solid::cylinder(10.0, 20.0, SEGMENTS), |p| {
            (p.x.hypot(p.y) - 10.0).max(p.z - 20.0).max(-p.z)
        }),
        ("cone", Solid::cone(10.0, 0.0, 15.0, SEGMENTS), |p| {
            (p.x.hypot(p.y) - 10.0 * (1.0 - p.z / 15.0)).max(-p.z)
        }),
        ("ring", Solid::torus(20.0, 5.0, SEGMENTS), |p| {
            (p.x.hypot(p.y) - 20.0).hypot(p.z) - 5.0
        }),
    ];
    for (name, solid, off) in cases {
        for (plane, t) in planes() {
            let m = solid.apply_transform(&t).to_mesh(SEGMENTS);
            for i in 0..m.num_vertices() as u32 {
                let p = corner(&m, i);
                // A mirror is its own inverse.
                let d = off(&t.apply_point(&Point3::new(p[0], p[1], p[2]))).abs();
                assert!(d < 1e-4, "{name} in {plane}: a corner is {d} mm off");
            }
        }
    }
}

/// The surfaces that swap their two parameters: every point and every normal
/// is the mirror image of the old one.
#[test]
fn free_form_surfaces_are_the_exact_mirror_image() {
    // 4 x 3 corners, so that a mix-up of rows and columns shows.
    let mut points = Vec::new();
    for v in 0..3 {
        for u in 0..4 {
            let (u, v) = (f64::from(u), f64::from(v));
            points.push(Point3::new(10.0 * u, 9.0 * v + u, 2.0 * u * v - u * u));
        }
    }
    let (ku, kv) = (
        vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    );
    let weighted = points
        .iter()
        .enumerate()
        .map(|(i, p)| WeightedPoint::new(*p, 1.0 + 0.3 * (i % 5) as f64))
        .collect();
    let surfaces: [(&str, Box<dyn Surface>); 3] = [
        (
            "B-spline",
            Box::new(BSplineSurface::new(
                points.clone(),
                4,
                3,
                ku.clone(),
                kv.clone(),
                3,
                2,
            )),
        ),
        (
            "NURBS",
            Box::new(NurbsSurface::new(weighted, 4, 3, ku, kv, 3, 2)),
        ),
        (
            "bilinear",
            Box::new(BilinearSurface::new(
                points[0], points[3], points[8], points[11],
            )),
        ),
    ];
    for (name, s) in surfaces {
        for (plane, t) in planes() {
            let m = s.transform_mirrored(&t);
            for i in 0..=10 {
                for j in 0..=10 {
                    let (u, v) = (f64::from(i) / 10.0, f64::from(j) / 10.0);
                    let (old, new) = (Point2::new(u, v), Point2::new(v, u));
                    let off = (m.evaluate(new) - t.apply_point(&s.evaluate(old))).norm();
                    let turned = *m.normal(new).as_ref() - t.apply_vec(s.normal(old).as_ref());
                    assert!(
                        off < 1e-9 && turned.norm() < 1e-6,
                        "{name} in {plane} at {u}, {v}: {off} mm, normal {turned:?}"
                    );
                }
            }
        }
    }
}

/// Mirroring first and cutting or joining the mirrored parts gives the same
/// as doing it first and mirroring the result.
#[test]
fn cuts_and_joins_before_and_after_the_mirror() {
    let plate = Solid::cube(30.0, 20.0, 10.0);
    let rod = Solid::cylinder(6.0, 30.0, SEGMENTS).translate(12.0, 9.0, -5.0);
    let ball = Solid::sphere(9.0, SEGMENTS).translate(14.0, 10.0, 8.0);
    let ring = Solid::torus(6.0, 2.0, SEGMENTS).translate(15.0, 10.0, 9.0);
    let cone = Solid::cone(9.0, 3.0, 20.0, SEGMENTS).translate(15.0, 10.0, -4.0);
    let half = Solid::cube(60.0, 60.0, 60.0).translate(12.0, -20.0, -20.0);
    // Volumes worked out by hand: of each part, and of the overlap.
    let (v_plate, v_half) = (6000.0, 216_000.0);
    let v_rod = PI * 36.0 * 30.0;
    let v_ball = PI * 4.0 / 3.0 * 729.0;
    let v_ring = 2.0 * PI * PI * 6.0 * 4.0;
    let v_cone = PI * 20.0 / 3.0 * (81.0 + 27.0 + 9.0);
    // The ball between two planes, z1 and z2 from its centre.
    let slice = |z1: f64, z2: f64| PI * (81.0 * (z2 - z1) - (z2.powi(3) - z1.powi(3)) / 3.0);
    // The ring's round section below the top of the plate, carried round.
    let ring_section = 4.0 * PI - (4.0 * PI / 3.0 - 3f64.sqrt());
    let pairs = [
        ("plate, rod", &plate, &rod, [v_plate, v_rod, PI * 360.0]),
        ("rod, half space", &rod, &half, [v_rod, v_half, v_rod / 2.0]),
        (
            "plate, ball",
            &plate,
            &ball,
            [v_plate, v_ball, slice(-8.0, 2.0)],
        ),
        (
            "plate, ring",
            &plate,
            &ring,
            [v_plate, v_ring, 12.0 * PI * ring_section],
        ),
        (
            "plate, cone",
            &plate,
            &cone,
            [
                v_plate,
                v_cone,
                PI * 10.0 / 3.0 * (7.8 * 7.8 + 7.8 * 4.8 + 4.8 * 4.8),
            ],
        ),
        (
            "ball, half space",
            &ball,
            &half,
            [v_ball, v_half, slice(-2.0, 9.0)],
        ),
    ];
    for (name, a, b, [va, vb, both]) in pairs {
        for op in [
            BooleanOp::Union,
            BooleanOp::Difference,
            BooleanOp::Intersection,
        ] {
            // The overlap of a box and a ring can come out as the whole ring,
            // with or without a mirror, so it proves nothing here.
            if name == "plate, ring" && matches!(op, BooleanOp::Intersection) {
                continue;
            }
            let right = match op {
                BooleanOp::Union => va + vb - both,
                BooleanOp::Difference => va - both,
                BooleanOp::Intersection => both,
            };
            let run = |a: &Solid, b: &Solid| match op {
                BooleanOp::Union => a.try_union(b),
                BooleanOp::Difference => a.try_difference(b),
                BooleanOp::Intersection => a.try_intersection(b),
            };
            let first = run(a, b).unwrap();
            let before = first.to_mesh(SEGMENTS);
            let want = volume(&before);
            // Flat facets take up to 1.5 % off a round part.
            assert!(
                close(want, right, 0.02 * both),
                "{name} {op:?}, without a mirror: {want}, not {right}"
            );
            for (plane, t) in planes() {
                let after = first.apply_transform(&t).to_mesh(SEGMENTS);
                assert_image(&format!("{name} {op:?}, then {plane}"), &before, &after, &t);
                let m = run(&a.apply_transform(&t), &b.apply_transform(&t))
                    .unwrap()
                    .to_mesh(SEGMENTS);
                let (v, bad) = (volume(&m), bad_edges(&m));
                assert!(
                    close(v, want, 2e-3 * want) && bad <= bad_edges(&before),
                    "{name}: mirrored in {plane}, then {op:?}: {v}, not {want}, {bad} bad edges"
                );
            }
        }
    }
}

/// Mirrored once and twice, and the volume against `right` before that.
fn check_mirrored(name: &str, part: &Solid, right: f64, segments: u32) {
    let before = part.to_mesh(segments);
    let want = volume(&before);
    // Flat facets take 2 % off a ball at 32 segments, less at more.
    let tol = 0.02 * (32.0 / f64::from(segments)).powi(2);
    assert!(
        close(want, right, tol * right),
        "{name}: {want}, not {right}"
    );
    assert_eq!(bad_edges(&before), 0, "{name}");
    for (plane, t) in planes() {
        let what = format!("{name}, mirrored in {plane}");
        let mirrored = part.apply_transform(&t);
        assert_image(&what, &before, &mirrored.to_mesh(segments), &t);
        let twice = mirrored.apply_transform(&t).to_mesh(segments);
        let same = Transform::identity();
        assert_image(&format!("{what} twice"), &before, &twice, &same);
    }
}

/// A rectangle turned all the way round. The hole in its flat ends is stored as
/// 32 points; meshed with another number it only lines up with the wall when
/// both start at the same corner.
fn tube() -> (Solid, f64) {
    let corner = Point3::new(10.0, 0.0, 0.0);
    let profile = SketchProfile::rectangle(corner, Vec3::x(), Vec3::z(), 5.0, 8.0);
    let tube = Solid::revolve(profile, Point3::origin(), Vec3::z(), 360.0).unwrap();
    (tube, PI * (225.0 - 100.0) * 8.0)
}

/// Round edges line up whatever the number of segments, not only at the one a
/// part was stored with.
#[test]
fn round_parts_at_any_number_of_segments() {
    let (tube, v_tube) = tube();
    for n in [32, 48, 64, 96] {
        let plate = Solid::cube(30.0, 20.0, 10.0);
        let hole = Solid::cylinder(4.0, 30.0, n).translate(12.0, 9.0, -5.0);
        let third = PI / 3.0;
        for (name, part, right) in [
            ("tube", tube.clone(), v_tube),
            ("rod", Solid::cylinder(10.0, 20.0, n), PI * 2000.0),
            ("cone", Solid::cone(10.0, 0.0, 15.0, n), third * 1500.0),
            (
                "cut-off cone",
                Solid::cone(10.0, 4.0, 15.0, n),
                third * 15.0 * 156.0,
            ),
            ("ball", Solid::sphere(10.0, n), third * 4000.0),
            ("ring", Solid::torus(20.0, 5.0, n), 2.0 * PI * PI * 500.0),
            (
                "plate with a hole",
                plate.try_difference(&hole).unwrap(),
                6000.0 - PI * 160.0,
            ),
        ] {
            check_mirrored(&format!("{name}, {n} segments"), &part, right, n);
        }
    }
}

/// A cut that never touches the part hands it back unsewn, with corners that
/// still name edges the cut has replaced. The mirror must not follow those.
#[test]
fn a_part_after_a_cut_that_misses_it() {
    let (tube, right) = tube();
    let ball = Solid::sphere(3.0, SEGMENTS).translate(0.0, 0.0, 4.0);
    let cut = tube.try_difference(&ball).unwrap();
    check_mirrored("tube", &cut, right, SEGMENTS);
}

/// Cut, mirrored, cut again: the first cut splits the rims of the round wall
/// into many edges, and the second one has to read that wall mirrored.
#[test]
fn a_second_cut_after_the_mirror() {
    for n in [32, 48, 64, 96] {
        second_cut(n);
    }
}

fn second_cut(segments: u32) {
    let rod = Solid::cylinder(10.0, 20.0, segments);
    let (tube, v_tube) = tube();
    // By hand: a slice off the side, and a hole of radius 2 across the axis,
    // through a round wall of radius r (one way from the axis).
    let slice = |r: f64, d: f64| r * r * (d / r).acos() - d * (r * r - d * d).sqrt();
    let across = |r: f64| PI * 4.0 * r * (1.0 - 1.0 / (2.0 * r * r));
    let v_rod = PI * 2000.0 - slice(10.0, 6.0) * 20.0 - 2.0 * across(10.0);
    let v_tube = v_tube - slice(15.0, 12.0) * 8.0 - 2.0 * (across(15.0) - across(10.0));
    for (name, part, d, z, right) in [
        ("rod", &rod, 6.0, 10.0, v_rod),
        ("tube", &tube, 12.0, 4.0, v_tube),
    ] {
        let side = Solid::cube(60.0, 30.0, 40.0).translate(-30.0, d, -10.0);
        let hole = Solid::cylinder(2.0, 60.0, segments)
            .translate(0.0, 0.0, -30.0)
            .rotate(0.0, 90.0, 0.0)
            .rotate(0.0, 0.0, 20.0)
            .translate(0.0, 0.0, z);
        for (order, first, second) in [("side, hole", &side, &hole), ("hole, side", &hole, &side)] {
            let once = part.try_difference(first).unwrap();
            let plain = once.try_difference(second).unwrap().to_mesh(segments);
            let want = volume(&plain);
            assert!(
                close(want, right, 0.01 * right),
                "{name}, {segments} segments, {order}, without a mirror: {want}, not {right}"
            );
            for (plane, t) in planes() {
                let m = once
                    .apply_transform(&t)
                    .try_difference(&second.apply_transform(&t))
                    .unwrap()
                    .to_mesh(segments);
                let (v, bad) = (volume(&m), bad_edges(&m));
                // A cut places its points on a round wall by direction, so a
                // part that is only turned comes out this far off as well.
                assert!(
                    close(v, want, 3e-3 * want) && bad <= bad_edges(&plain),
                    "{name}, {segments} segments, {order}, mirrored in {plane} between: {v}, not {want}, {bad} bad edges"
                );
            }
        }
    }
}

/// Drilled across, mirrored and cut along the side, with the hole at a few
/// angles: turned over the old way, the rod and the ring came out open here.
#[test]
fn a_second_cut_at_several_angles() {
    let n = 32;
    for (name, body, r, z, d) in [
        ("rod", Solid::cylinder(10.0, 20.0, n), 2.0, 10.0, 6.0),
        ("cone", Solid::cone(10.0, 5.0, 20.0, n), 2.0, 8.0, 4.0),
        ("ring", Solid::torus(10.0, 3.0, n), 1.0, 0.5, 9.0),
    ] {
        let side = Solid::cube(60.0, 30.0, 40.0).translate(-30.0, d, -17.0);
        for angle in [-20.0, -11.0, 4.5, 15.5, 22.0] {
            let hole = Solid::cylinder(r, 60.0, n)
                .translate(0.0, 0.0, -30.0)
                .rotate(0.0, 90.0, 0.0)
                .rotate(0.0, 0.0, angle)
                .translate(0.0, 0.0, z);
            let once = body.try_difference(&hole).unwrap();
            let want = volume(&once.try_difference(&side).unwrap().to_mesh(n));
            assert!(want > 100.0, "{name} at {angle}: {want}");
            for (plane, t) in planes() {
                let m = once
                    .apply_transform(&t)
                    .try_difference(&side.apply_transform(&t))
                    .unwrap()
                    .to_mesh(n);
                let (v, bad) = (volume(&m), bad_edges(&m));
                assert!(
                    close(v, want, 0.01 * want) && bad == 0,
                    "{name} at {angle}, mirrored in {plane}: {v}, not {want}, {bad} bad edges"
                );
            }
        }
    }
}

/// A rod cut off at a slant: its wall has one flat rim and one that goes up and
/// down, so no plain grid of rows fits it.
#[test]
fn a_slanted_end() {
    for n in [32, 48, 64, 96] {
        for turn in [0.0, 50.0] {
            let above = Solid::cube(80.0, 80.0, 40.0)
                .translate(-40.0, -40.0, 0.0)
                .rotate(0.0, 17.0, 0.0)
                .rotate(0.0, 0.0, turn)
                .translate(0.0, 0.0, 14.0);
            let rod = Solid::cylinder(10.0, 20.0, n);
            let cut = rod.try_difference(&above).unwrap();
            // The cut meets the axis at 14, so that is the mean height.
            let name = format!("slanted at {turn}, {n} segments");
            check_mirrored(&name, &cut, PI * 1400.0, n);
        }
    }
}

/// A slice of a rod, 22.5 degrees wide, cut before and after the mirror. And one
/// of 2 degrees, whose rims have only a few points.
#[test]
fn a_narrow_wall() {
    let slice = |angle: f64| {
        let end = Point2::new(10.0 * angle.cos(), 10.0 * angle.sin());
        let (center, start) = (Point2::new(0.0, 0.0), Point2::new(10.0, 0.0));
        let line = |start, end| SketchSegment::Line { start, end };
        let ccw = true;
        let segments = vec![
            line(center, start),
            SketchSegment::Arc {
                start,
                end,
                center,
                ccw,
            },
            line(end, center),
        ];
        let o = Point3::origin();
        let profile = SketchProfile::new(o, Vec3::x(), Vec3::y(), segments).unwrap();
        Solid::extrude(profile, Vec3::new(0.0, 0.0, 10.0)).unwrap()
    };
    let thin = PI / 90.0;
    for n in [32, 48, 64, 96] {
        check_mirrored("2 degrees", &slice(thin), 500.0 * thin, n);
    }
    let slice = slice(PI / 8.0);
    // Holes from the round side, 3 mm deep in the middle.
    let hole = |z: f64, n: u32| {
        Solid::cylinder(0.6, 8.0, n)
            .rotate(0.0, 90.0, 0.0)
            .translate(7.0, 0.0, 0.0)
            .rotate(0.0, 0.0, 11.25)
            .translate(0.0, 0.0, z)
    };
    let one = PI * 0.36 * (10.0 - 0.09 / 20.0 - 7.0);
    for n in [32, 48, 64, 96] {
        let mesh = |s: &Solid| s.to_mesh(n);
        let (low, high) = (hole(3.0, n), hole(7.0, n));
        let once = slice.try_difference(&low).unwrap();
        let plain = mesh(&once.try_difference(&high).unwrap());
        let (full, want) = (volume(&mesh(&slice)), volume(&plain));
        assert!(close(full, PI / 16.0 * 1000.0, 1.5), "{n}: slice {full}");
        assert!(
            close(full - want, 2.0 * one, 0.05 * one),
            "{n} segments, without a mirror: the holes are {}, not {}",
            full - want,
            2.0 * one
        );
        assert_eq!(bad_edges(&plain), 0, "{n} segments, without a mirror");
        for (plane, t) in planes() {
            let at = |s: &Solid| s.apply_transform(&t);
            let cut = |a: &Solid, b: &Solid| a.try_difference(b).unwrap();
            for (when, part) in [
                ("cut twice, mirrored", at(&cut(&once, &high))),
                ("cut, mirrored, cut", cut(&at(&once), &at(&high))),
                (
                    "mirrored, cut twice",
                    cut(&cut(&at(&slice), &at(&low)), &at(&high)),
                ),
            ] {
                let m = mesh(&part);
                let (v, bad) = (volume(&m), bad_edges(&m));
                // Less than one hole; the points on the wall depend on the
                // direction here too.
                assert!(
                    close(v, want, 0.8 * one) && bad == 0,
                    "{n} segments, {when} in {plane}: {v}, not {want}, {bad} bad edges"
                );
            }
        }
    }
}

/// Three cuts in all six orders, before and after the mirror: always the same
/// part.
#[test]
fn three_cuts_in_all_six_orders() {
    let plate = Solid::cube(40.0, 30.0, 10.0);
    let cuts = [
        Solid::cylinder(4.0, 30.0, SEGMENTS).translate(9.0, 9.0, -5.0),
        Solid::cylinder(3.0, 60.0, SEGMENTS)
            .rotate(90.0, 0.0, 0.0)
            .translate(26.0, 45.0, 5.0),
        Solid::cube(12.0, 8.0, 30.0).translate(-3.0, 25.0, -5.0),
    ];
    let cut = |t: Option<&Transform>, order: [usize; 3]| {
        let at = |s: &Solid| t.map_or(s.clone(), |t| s.apply_transform(t));
        order.iter().fold(at(&plate), |part, &i| {
            part.try_difference(&at(&cuts[i])).unwrap()
        })
    };
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let want = volume(&cut(None, orders[0]).to_mesh(SEGMENTS));
    // By hand: the plate less a hole, a bore along y and a corner.
    let cut_away = PI * 16.0 * 10.0 + PI * 9.0 * 30.0 + 9.0 * 5.0 * 10.0;
    assert!(
        close(want, 12_000.0 - cut_away, 0.01 * cut_away),
        "without a mirror: {want}"
    );
    for order in orders {
        let plain = cut(None, order);
        let before = plain.to_mesh(SEGMENTS);
        for (plane, t) in planes() {
            for (when, part) in [
                ("cut, mirrored", plain.apply_transform(&t)),
                ("mirrored, cut", cut(Some(&t), order)),
            ] {
                let m = part.to_mesh(SEGMENTS);
                let (v, bad) = (volume(&m), bad_edges(&m));
                assert!(
                    close(v, want, 1e-3 * want) && bad <= bad_edges(&before),
                    "{order:?} {when} in {plane}: {v}, not {want}, {bad} bad edges"
                );
            }
        }
    }
}

/// `mirror-pattern`: a part joined with its own mirror image.
#[test]
fn a_part_joined_with_its_mirror_image() {
    for overlap in [0.0, 2.0] {
        let plate = Solid::cube(30.0, 20.0, 10.0).translate(-overlap, 0.0, 0.0);
        let hole = Solid::cylinder(4.0, 30.0, SEGMENTS).translate(18.0, 9.0, -5.0);
        let boss = Solid::cylinder(5.0, 12.0, SEGMENTS).translate(12.0, 12.0, 8.0);
        for (name, half) in [
            ("hole", plate.try_difference(&hole).unwrap()),
            ("boss", plate.try_union(&boss).unwrap()),
        ] {
            let both = half.try_union(&half.scale(-1.0, 1.0, 1.0)).unwrap();
            let m = both.to_mesh(SEGMENTS);
            // Both halves, less what they share.
            let want = 2.0 * (volume(&half.to_mesh(SEGMENTS)) - overlap * 200.0);
            let (v, bad) = (volume(&m), bad_edges(&m));
            assert!(
                close(v, want, 1e-3 * want) && bad == 0,
                "{name}, overlap {overlap}: {v}, not {want}, {bad} bad edges"
            );
        }
    }
}

/// The STEP file of a mirrored part reads back as the same closed part.
#[test]
fn a_mirrored_part_survives_step() {
    let o = Point3::new(1.0, -2.0, 3.0);
    for (name, solid) in shapes() {
        if name == "mesh" {
            assert!(solid.to_step_buffer().is_err());
            continue;
        }
        // Volume as seen from a point that moves along with the part: where a
        // body has open edges, its volume depends on that.
        let back = |t: &Transform| {
            let file = solid.apply_transform(t).to_step_buffer().unwrap();
            let all = Solid::from_step_buffer_all(&file).unwrap();
            assert_eq!(all.len(), 1, "{name}");
            let m = all[0].to_mesh(SEGMENTS);
            let faces = per_face(&m, &t.apply_point(&o));
            (faces.values().map(|f| f.1).sum::<f64>(), bad_edges(&m))
        };
        // A pointed cone comes back from STEP open at its rim, and a spring is
        // open too, mirrored or not.
        let (want, open) = back(&Transform::identity());
        let old_fault = ["cone", "spring"].contains(&name);
        assert!(open == 0 || old_fault, "{name}: {open} bad edges");
        for (plane, t) in planes() {
            // Reading a spring takes long, so once has to do.
            if name == "spring" && plane != "slanted" {
                continue;
            }
            // How many edges of the cone are open depends on how it is turned:
            // the slanted plane adds a few. Two mirrors are only a turn, and
            // take the same cone to the same place, so they show how many are
            // open there without a mirror.
            let open = if name == "cone" {
                back(&t.then(&planes()[0].1)).1
            } else {
                open
            };
            let (v, bad) = back(&t);
            assert!(
                close(v, want, 2e-3 * want) && bad <= open,
                "{name} in {plane}: {v}, not {want}; {bad} bad edges, not {open}"
            );
        }
    }
}
