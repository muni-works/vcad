//! Where a boolean can't split a surface it falls back to the operands as they
//! are. That is right only if they don't meet. A square bar on a ball came back
//! as two bodies running through each other, and a ring cut by a box as the
//! whole ring, both closed and without a word.

use vcad_kernel::Solid;

const SEGMENTS: u32 = 64;

/// Closed, one surface, and the volume within `rel` of `want`.
fn check(name: &str, solid: &Solid, want: f64, rel: f64) {
    let mesh = solid.to_mesh(SEGMENTS);
    let report = vcad_kernel::vcad_kernel_booleans::mesh_report(&mesh);
    assert_eq!(report.open_edges, 0, "{name}: open");
    let got = report.signed_volume;
    assert!(
        (got - want).abs() <= rel * want,
        "{name}: volume {got:.1}, should be {want:.1}"
    );
}

/// Volume of the ball of radius `r` about the origin inside a box, by columns.
fn ball_in_box(r: f64, lo: [f64; 3], hi: [f64; 3]) -> f64 {
    const N: usize = 800;
    let (sx, sy) = ((hi[0] - lo[0]) / N as f64, (hi[1] - lo[1]) / N as f64);
    let mut sum = 0.0;
    for i in 0..N {
        for j in 0..N {
            let x = lo[0] + (i as f64 + 0.5) * sx;
            let y = lo[1] + (j as f64 + 0.5) * sy;
            let half = (r * r - x * x - y * y).max(0.0).sqrt();
            sum += (half.min(hi[2]) - (-half).max(lo[2])).max(0.0);
        }
    }
    sum * sx * sy
}

fn bar(lo: [f64; 3], size: [f64; 3]) -> Solid {
    Solid::cube(size[0], size[1], size[2]).translate(lo[0], lo[1], lo[2])
}

#[test]
fn a_square_bar_and_a_ball_become_one_body() {
    let r = 10.0;
    let ball = Solid::sphere(r, SEGMENTS);
    let ball_volume = 4.0 / 3.0 * std::f64::consts::PI * r.powi(3);
    let bars: [([f64; 3], [f64; 3]); 7] = [
        ([-2.0, -2.0, 0.0], [4.0, 4.0, 30.0]),
        ([-3.0, -3.0, -4.0], [6.0, 6.0, 30.0]),
        ([-3.0, -3.0, -20.0], [6.0, 6.0, 40.0]),
        ([0.0, 0.0, 1.3], [6.0, 6.0, 30.0]),
        // One side runs almost along the ball where it leaves it.
        ([0.0, 0.0, 1.3], [9.9, 9.9, 30.0]),
        ([0.0, -2.0, -2.0], [30.0, 4.0, 4.0]),
        // This one the pipeline can split.
        ([-4.0, -4.0, 0.0], [8.0, 8.0, 30.0]),
    ];
    for (lo, size) in bars {
        let hi = [0, 1, 2].map(|k| lo[k] + size[k]);
        let shared = ball_in_box(r, lo, hi);
        let want = ball_volume + size[0] * size[1] * size[2] - shared;
        let tool = bar(lo, size);
        check(
            &format!("bar {lo:?} {size:?}"),
            &ball.union(&tool),
            want,
            0.012,
        );
        check(
            &format!("{lo:?} {size:?} first"),
            &tool.union(&ball),
            want,
            0.012,
        );
    }
}

#[test]
fn a_box_and_a_ring_share_only_what_is_in_both() {
    let block = Solid::cube(30.0, 30.0, 10.0);
    for (major, minor) in [(9.0, 3.0), (6.0, 2.0)] {
        // The box's top cuts the ring one above its middle, no other side does.
        let ring = Solid::torus(major, minor, SEGMENTS).translate(15.0, 15.0, 9.0);
        // What lies below the cut, as area of the round section times its path.
        let part = std::f64::consts::PI * minor * minor
            - (minor * minor * (1.0_f64 / minor).acos() - (minor * minor - 1.0).sqrt());
        let want = 2.0 * std::f64::consts::PI * major * part;
        check("box and ring", &block.intersection(&ring), want, 0.02);
        check("ring and box", &ring.intersection(&block), want, 0.02);
    }
}

#[test]
fn two_rings_that_overlap_are_both_there() {
    let pi = std::f64::consts::PI;
    let ring = |major: f64| Solid::torus(major, 1.0, SEGMENTS);
    let whole = |major: f64| 2.0 * pi * pi * major;
    // In one plane, the wires half a millimetre into each other: the shared
    // lens of two circles times its path.
    let lens = 2.0 * (0.75_f64).acos() - 1.5 * (1.0_f64 - 0.75 * 0.75).sqrt();
    let want = whole(30.0) + whole(31.5) - lens * 2.0 * pi * 30.75;
    check("side by side", &ring(30.0).union(&ring(31.5)), want, 0.02);
    check("outer first", &ring(31.5).union(&ring(30.0)), want, 0.02);
    // Crossing each other in two places, 16/3 shared in each.
    let want = 2.0 * whole(19.0) - 2.0 * 16.0 / 3.0;
    let upright = ring(19.0).rotate(90.0, 0.0, 0.0);
    check("crossed", &ring(19.0).union(&upright), want, 0.02);
}

/// Volume by columns along z, each body given as its half height there.
fn columns(f: impl Fn(f64, f64) -> f64) -> f64 {
    const N: usize = 1000;
    let step = 40.0 / N as f64;
    let at = |i: usize| -20.0 + (i as f64 + 0.5) * step;
    (0..N * N).map(|k| f(at(k / N), at(k % N))).sum::<f64>() * step * step
}

#[test]
fn a_round_bar_beside_the_middle_of_a_ball_or_a_ring() {
    let half_ball = |x: f64, y: f64| (100.0 - x * x - y * y).max(0.0).sqrt();
    let half_ring = |x: f64, y: f64| (9.0 - (x.hypot(y) - 10.0).powi(2)).max(0.0).sqrt();
    let half_bar = |x: f64, y: f64, at: f64| {
        if (x - at).hypot(y) <= 5.0 {
            15.0
        } else {
            0.0
        }
    };
    let bar = |at: f64| Solid::cylinder(5.0, 30.0, SEGMENTS).translate(at, 0.0, -15.0);
    let ball = Solid::sphere(10.0, SEGMENTS);
    let ring = Solid::torus(10.0, 3.0, SEGMENTS);
    let bodies: [(&str, &Solid, f64, &dyn Fn(f64, f64) -> f64); 2] = [
        ("ball", &ball, 8.0, &half_ball),
        ("ring", &ring, 10.0, &half_ring),
    ];
    for (name, body, at, half) in bodies {
        let tool = bar(at);
        let joined = columns(|x, y| 2.0 * half(x, y).max(half_bar(x, y, at)));
        check(name, &body.union(&tool), joined, 0.02);
        check(name, &tool.union(body), joined, 0.02);
        let shared = columns(|x, y| 2.0 * half(x, y).min(half_bar(x, y, at)));
        check(name, &body.intersection(&tool), shared, 0.03);
        check(name, &tool.intersection(body), shared, 0.03);
    }
}

#[test]
fn bodies_that_do_not_meet_stay_as_they_are() {
    let ball = Solid::sphere(10.0, SEGMENTS);
    let volume = |s: &Solid| {
        vcad_kernel::vcad_kernel_booleans::mesh_report(&s.to_mesh(SEGMENTS)).signed_volume
    };
    // Inside the ball's box but beside the ball, and against it.
    for lo in [[8.0, 8.0, 0.0], [7.2, 7.2, -2.0], [10.0, -2.0, -2.0]] {
        let block = bar(lo, [4.0, 4.0, 4.0]);
        let both = ball.union(&block);
        assert!(
            (volume(&both) - volume(&ball) - 64.0).abs() < 1e-3,
            "{lo:?}"
        );
        assert!(
            both.to_step_buffer().is_ok(),
            "{lo:?}: lost its exact faces"
        );
    }
}

/// The outlines meet at so flat an angle that the straight steps along the
/// curve cut its corners by more than the round faces are off. That is no
/// piece left in: the join was right, and has to stay exact.
#[test]
fn two_cylinders_that_barely_overlap_stay_exact() {
    let (r, s) = (28.9, 29.5);
    let lying = Solid::cylinder(r, 26.25, 96).rotate(0.0, 90.0, 0.0);
    let across = Solid::cylinder(s, 35.75, 96).rotate(-90.0, 0.0, 0.0);
    // 0.4 mm deep, over a patch some 10 mm wide.
    let lying = lying.translate(-26.25, 0.0, -58.0);
    let across = across.translate(0.0, -10.0, 0.0);
    let mut shared = 0.0;
    const N: usize = 1000;
    for i in 0..N {
        let y = -10.0 + 20.0 * (i as f64 + 0.5) / N as f64;
        for j in 0..N {
            let x = -10.0 * (j as f64 + 0.5) / N as f64;
            let top = -58.0 + (r * r - y * y).sqrt();
            shared += (top + (s * s - x * x).sqrt()).max(0.0);
        }
    }
    shared *= 200.0 / (N * N) as f64;
    let whole = std::f64::consts::PI * (r * r * 26.25 + s * s * 35.75);
    for (name, joined) in [
        ("lying first", lying.union(&across)),
        ("across first", across.union(&lying)),
    ] {
        assert_eq!(joined.degradations(), &[], "{name}");
        check(name, &joined, whole - shared, 1e-3);
    }
}
