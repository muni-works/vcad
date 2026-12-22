//! A tilted plane that crosses a cylinder's side wall and neither end cap.
//!
//! The section is a closed ellipse lying wholly inside the side face (and
//! wholly inside the cutting box's planar face). Plane × cylinder SSI hands
//! it over as an explicitly closed sampled polyline, so its trimmed span on
//! each face has coincident end points. Measured by the chord between those
//! ends it had length zero: every face pair read as "no real crossing", the
//! boolean took the no-crossing fast path, and one containment probe
//! decided the whole cylinder — `ok: true`, volume 0, 0 triangles. Spans are
//! now measured along the curve, and a planar face holding the whole loop
//! is split by it as an outline.
//!
//! # Volume tolerance
//!
//! Analytic volumes are for the true round cylinder. The kernel tessellates
//! the wall no coarser than the inscribed `segments`-gon, whose area falls
//! short of the disc by `1 − sin(2π/n)/(2π/n)` (0.16% at n = 64). Every
//! volume here is held to that bound, so a lost cap, a missing wall band or
//! a doubled face (all ≥ several %) cannot pass while tessellation can.

use std::collections::HashMap;
use std::f64::consts::PI;

use vcad_kernel_booleans::{boolean_op_reported, mesh_report, BooleanOp, BooleanResult};
use vcad_kernel_math::Transform;
use vcad_kernel_primitives::{make_cube, make_cylinder, BRepSolid};
use vcad_kernel_tessellate::TriangleMesh;

const SEGMENTS: u32 = 64;
const R: f64 = 6.4;
const H: f64 = 24.0;

fn tess_tol() -> f64 {
    let step = 2.0 * PI / f64::from(SEGMENTS);
    1.0 - step.sin() / step
}

fn xf(brep: &mut BRepSolid, t: &Transform) {
    for (_id, v) in &mut brep.topology.vertices {
        v.point = t.apply_point(&v.point);
    }
    for s in &mut brep.geometry.surfaces {
        *s = s.transform(t);
    }
}

/// r = 6.4, h = 24, centred on the origin, axis Z.
fn cylinder() -> BRepSolid {
    let mut c = make_cylinder(R, H, SEGMENTS);
    xf(&mut c, &Transform::translation(0.0, 0.0, -H / 2.0));
    c
}

#[derive(Clone, Copy, Debug)]
enum Axis {
    X,
    Y,
}

/// Tilt rotation (about X or Y by `deg`).
fn tilt(axis: Axis, deg: f64) -> Transform {
    match axis {
        Axis::X => Transform::rotation_x(deg.to_radians()),
        Axis::Y => Transform::rotation_y(-deg.to_radians()),
    }
}

/// A `side`-wide cube whose bottom face is the plane `n · p = c`, with
/// `n` = the tilt applied to +Z: the half-space above the plane, as far as
/// the cylinder can tell.
fn half_space(axis: Axis, deg: f64, c: f64, side: f64) -> BRepSolid {
    let mut b = make_cube(side, side, side);
    let t = tilt(axis, deg).then(&Transform::translation(-side / 2.0, -side / 2.0, c));
    xf(&mut b, &t);
    b
}

fn normal(axis: Axis, deg: f64) -> [f64; 3] {
    let n = tilt(axis, deg).apply_vec(&vcad_kernel_math::Vec3::new(0.0, 0.0, 1.0));
    [n.x, n.y, n.z]
}

/// Exact volume of the cylinder above `n · p = c`, for a plane that meets
/// the side wall only: the in-plane terms integrate to zero over the disc.
fn analytic_upper(n: [f64; 3], c: f64) -> f64 {
    PI * R * R * (H / 2.0 - c / n[2])
}

/// Highest z the plane reaches on the side wall.
fn wall_top(n: [f64; 3], c: f64) -> f64 {
    (c + R * (n[0] * n[0] + n[1] * n[1]).sqrt()) / n[2]
}

struct Outcome {
    volume: f64,
    open: usize,
    overused: usize,
    bodies: usize,
    faces: usize,
}

fn bodies(mesh: &TriangleMesh) -> usize {
    let key = |i: u32| {
        let v = &mesh.vertices[i as usize * 3..i as usize * 3 + 3];
        [
            (f64::from(v[0]) * 1e5).round() as i64,
            (f64::from(v[1]) * 1e5).round() as i64,
            (f64::from(v[2]) * 1e5).round() as i64,
        ]
    };
    let mut id: HashMap<[i64; 3], usize> = HashMap::new();
    let mut parent: Vec<usize> = Vec::new();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for t in mesh.indices.as_chunks::<3>().0 {
        let ids: Vec<usize> = t
            .iter()
            .map(|&i| {
                let k = key(i);
                *id.entry(k).or_insert_with(|| {
                    parent.push(parent.len());
                    parent.len() - 1
                })
            })
            .collect();
        for w in ids.windows(2) {
            let (a, b) = (find(&mut parent, w[0]), find(&mut parent, w[1]));
            parent[a] = b;
        }
    }
    (0..parent.len())
        .filter(|&i| find(&mut parent, i) == i)
        .count()
}

fn run(a: &BRepSolid, b: &BRepSolid, op: BooleanOp) -> Outcome {
    let (result, _) = boolean_op_reported(a, b, op, SEGMENTS).expect("boolean");
    let mesh = result.to_mesh(SEGMENTS);
    let rep = mesh_report(&mesh);
    let BooleanResult::BRep(brep) = &result;
    Outcome {
        volume: rep.signed_volume,
        open: rep.open_edges,
        overused: rep.overused_edges,
        bodies: bodies(&mesh),
        faces: brep.topology.faces.len(),
    }
}

fn assert_volume(label: &str, got: f64, want: f64, scale: f64) {
    let tol = tess_tol() * scale;
    assert!(
        (got - want).abs() <= tol,
        "{label}: volume {got:.4}, analytic {want:.4} (tolerance {tol:.4})"
    );
}

fn assert_closed(label: &str, o: &Outcome) {
    assert_eq!(
        (o.open, o.overused),
        (0, 0),
        "{label}: open / over-used edges (volume {:.4})",
        o.volume
    );
    assert_eq!(o.bodies, 1, "{label}: expected one body");
}

/// Every check the side-wall-only cut has to pass, for one plane.
fn check_cut(axis: Axis, deg: f64, c: f64) {
    let n = normal(axis, deg);
    assert!(
        wall_top(n, c) < H / 2.0 && wall_top(n, -c) < H / 2.0 + 2.0 * c.abs() / n[2],
        "fixture plane must miss both caps"
    );
    let label = format!("{axis:?} {deg}° c={c}");
    let cyl = cylinder();
    let whole = PI * R * R * H;
    let upper = analytic_upper(n, c);
    let lower = whole - upper;

    // Big box: a half-space as far as the cylinder can tell.
    let big = half_space(axis, deg, c, 200.0);
    let int_ab = run(&cyl, &big, BooleanOp::Intersection);
    let int_ba = run(&big, &cyl, BooleanOp::Intersection);
    let diff = run(&cyl, &big, BooleanOp::Difference);
    for (what, o, want) in [
        ("cyl ∩ H", &int_ab, upper),
        ("H ∩ cyl", &int_ba, upper),
        ("cyl − H", &diff, lower),
    ] {
        let l = format!("{label}: {what}");
        assert_volume(&l, o.volume, want, whole);
        assert_closed(&l, o);
    }
    // Operand order must not matter at all.
    assert!(
        (int_ab.volume - int_ba.volume).abs() < 1e-6 * whole,
        "{label}: ∩ order-dependent: {} vs {}",
        int_ab.volume,
        int_ba.volume
    );
    // Complement: the two pieces tile the cylinder. Both are cut along the
    // same section loop, so their sum is held tighter than either alone.
    let sum = int_ab.volume + diff.volume;
    assert_volume(&format!("{label}: (cyl∩H)+(cyl−H)"), sum, whole, whole);
    let whole_mesh = mesh_report(&BooleanResult::BRep(Box::new(cyl.clone())).to_mesh(SEGMENTS));
    assert_volume(
        &format!("{label}: sum vs uncut cylinder mesh"),
        sum,
        whole_mesh.signed_volume,
        whole,
    );

    // Reverse difference, H − cyl: a box small enough that its volume does
    // not swamp the tolerance, still containing the cylinder's upper part.
    let side = 40.0;
    let small = half_space(axis, deg, c, side);
    let rev = run(&small, &cyl, BooleanOp::Difference);
    let l = format!("{label}: H − cyl");
    assert_volume(&l, rev.volume, side.powi(3) - upper, whole);
    assert_closed(&l, &rev);
}

#[test]
fn tilt_about_y_through_centre() {
    for deg in [1.0, 5.0, 14.0, 45.0] {
        check_cut(Axis::Y, deg, 0.0);
    }
}

#[test]
fn tilt_about_x_through_centre() {
    for deg in [1.0, 14.0, 45.0] {
        check_cut(Axis::X, deg, 0.0);
    }
}

#[test]
fn tilt_off_centre() {
    // Off-centre planes give unequal halves: a result that merely returns
    // "half the cylinder" cannot pass these.
    check_cut(Axis::Y, 14.0, 4.0);
    check_cut(Axis::Y, 30.0, -5.0);
    check_cut(Axis::X, 10.0, 7.5);
}

/// Exact volume of the cylinder above `n · p = c` (`n` in the XZ plane),
/// allowing the plane to clip the top cap: the disc integral of the
/// column height `h/2 − max(−h/2, z(x))`, clamped at zero, with
/// `z(x) = (c − n_x·x)/n_z`. Composite Simpson in x on the chord width
/// `2√(r² − x²)` (sqrt endpoint singularity: 20k panels put the error
/// near 1e-6 mm³, far below the tessellation tolerance).
fn analytic_upper_clipped(n: [f64; 3], c: f64) -> f64 {
    let column = |x: f64| {
        let z = (c - n[0] * x) / n[2];
        let lo = z.max(-H / 2.0);
        (H / 2.0 - lo).max(0.0) * 2.0 * (R * R - x * x).max(0.0).sqrt()
    };
    let m = 20_000;
    let dx = 2.0 * R / f64::from(m);
    (0..=m)
        .map(|i| {
            let w = if i == 0 || i == m {
                1.0
            } else if i % 2 == 1 {
                4.0
            } else {
                2.0
            };
            w * column(-R + f64::from(i) * dx)
        })
        .sum::<f64>()
        * dx
        / 3.0
}

/// Planes whose section loop comes within δ of the top cap's rim: just
/// missing it (δ > 0), touching it at one point (δ = 0), and clipping the
/// cap (δ < 0). ±1e-9 and ±1e-12 stand in for a rim position computed with
/// trig, which lands a few ulps off 0 rather than on it. All are exact
/// against `analytic_upper_clipped`, watertight and single-bodied.
///
/// Main got every cap-clipping one wrong (~170 open edges, the
/// intersection 200–450 mm³ off): the box face saw the whole ellipse as a
/// closed loop and no entry/exit cut could be made from it.
///
/// Known residual, wrong before and after this fix and NOT asserted
/// here: a clip from 1 nm to 1 µm (δ ∈ [−1e-3, −1e-6]). The cap's chord
/// is then shorter than the splitters can cut: δ = −1e-3 keeps the right
/// volume with 3 open edges, δ ≤ −1e-4 loses the wall band.
#[test]
fn near_cap_planes() {
    let deg: f64 = 14.0;
    let n = normal(Axis::Y, deg);
    let touch_c = H / 2.0 * n[2] - R * n[0].abs();
    let whole = PI * R * R * H;
    for delta in [
        1e-3, 1e-6, 1e-9, 1e-12, 0.0, -1e-12, -1e-9, -0.1, -1.0, -3.0,
    ] {
        let c = touch_c - delta * n[2];
        let label = format!("near cap δ={delta}");
        let cyl = cylinder();
        let big = half_space(Axis::Y, deg, c, 200.0);
        let upper = analytic_upper_clipped(n, c);
        if delta >= 0.0 {
            assert!((upper - analytic_upper(n, c)).abs() < 1e-3, "quadrature");
        }
        let int = run(&cyl, &big, BooleanOp::Intersection);
        let diff = run(&cyl, &big, BooleanOp::Difference);
        assert_volume(&format!("{label}: ∩"), int.volume, upper, whole);
        assert_volume(&format!("{label}: −"), diff.volume, whole - upper, whole);
        assert_closed(&format!("{label}: ∩"), &int);
        assert_closed(&format!("{label}: −"), &diff);
    }
}

/// Volume the kernel gives an uncut cylinder once it has been through a
/// boolean: the operand's rims are frozen onto the canonical sag-dense
/// grid, which is finer than a bare `tessellate_brep` of the primitive.
/// A no-op cut reproduces it to 1e-5 (the disjoint corner box below
/// itself perturbs the frozen grid by ~0.008 mm³); the face count is the
/// exact "nothing was split" check.
fn no_op_volume(cyl: &BRepSolid) -> f64 {
    let mut far = make_cube(10.0, 10.0, 10.0);
    // Overlapping AABBs (so the full pipeline runs) but disjoint solids:
    // a box tucked into the corner of the cylinder's bounding box.
    xf(&mut far, &Transform::translation(R - 0.5, R - 0.5, -5.0));
    run(cyl, &far, BooleanOp::Difference).volume
}

/// A plane that only touches the side wall (tangent along a generator) or
/// misses it by a hair must not split anything: the difference keeps the
/// cylinder's three faces and its volume, the intersection is empty.
#[test]
fn tangent_and_near_miss_planes_do_not_split() {
    let cyl = cylinder();
    let baseline = no_op_volume(&cyl);
    assert_volume("no-op baseline", baseline, PI * R * R * H, PI * R * R * H);
    for gap in [0.0, 1e-7, 1e-4] {
        // Half-space x ≥ R + gap: the box's -X face is the tangent plane.
        let mut b = make_cube(40.0, 40.0, 40.0);
        xf(&mut b, &Transform::translation(R + gap, -20.0, -20.0));
        let diff = run(&cyl, &b, BooleanOp::Difference);
        let label = format!("tangent gap={gap}");
        assert_eq!(diff.faces, 3, "{label}: difference split the cylinder");
        assert!(
            // gap > 0 skips the pipeline on disjoint boxes (plain
            // tessellation), gap = 0 runs it (frozen grid): both are the
            // uncut cylinder, to tessellation tolerance.
            (diff.volume - baseline).abs() <= tess_tol() * baseline,
            "{label}: difference changed volume: {} vs {baseline}",
            diff.volume
        );
        let int = run(&cyl, &b, BooleanOp::Intersection);
        assert!(
            int.volume.abs() < 1e-6,
            "{label}: intersection should be empty, got {}",
            int.volume
        );
    }
}

/// A tilted plane a hair above the cylinder's highest point along its
/// normal: its section loop on the INFINITE cylinder lies past the top
/// cap, on no face of the solid, and must not register as a crossing.
#[test]
fn tilted_plane_just_missing_does_not_split() {
    let deg: f64 = 14.0;
    let n = normal(Axis::Y, deg);
    let top = H / 2.0 * n[2] + R * n[0].abs();
    let cyl = cylinder();
    let baseline = no_op_volume(&cyl);
    for gap in [1e-6, 1e-4, 1e-2] {
        let big = half_space(Axis::Y, deg, top + gap, 200.0);
        let diff = run(&cyl, &big, BooleanOp::Difference);
        assert_eq!(diff.faces, 3, "gap {gap}: difference split the cylinder");
        assert!(
            (diff.volume - baseline).abs() < 1e-5 * baseline,
            "gap {gap}: volume {} vs {baseline}",
            diff.volume
        );
        let int = run(&cyl, &big, BooleanOp::Intersection);
        assert!(
            int.volume.abs() < 1e-6,
            "gap {gap}: ∩ volume {}",
            int.volume
        );
    }
}
