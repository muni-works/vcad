//! A ring and a ball that cross each other come out as triangles. Two things
//! went wrong after that: points of the ring that lie close to the ball were
//! pulled onto the ball when the part was written, and a triangle with all
//! three points on one line got no direction, so the STEP file held "NaN" and
//! nothing could read it.

use vcad_kernel::Solid;

const SEGMENTS: u32 = 32;
const BALL: f64 = 8.0;
const RING: (f64, f64) = (2.4, 0.5);

/// Which side of the ball a point is on, and how far.
fn off_ball(p: [f64; 3]) -> f64 {
    (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - BALL
}

fn off_ring(p: [f64; 3], at: [f64; 3]) -> f64 {
    let d = [p[0] - at[0], p[1] - at[1], p[2] - at[2]];
    (d[0].hypot(d[1]) - RING.0).hypot(d[2]) - RING.1
}

/// Volume of both bodies together, by a grid.
fn shared(at: [f64; 3]) -> f64 {
    const N: usize = 300;
    let half = [RING.0 + RING.1, RING.0 + RING.1, RING.1];
    let point = |i: usize, k: usize| at[k] + half[k] * ((2 * i + 1) as f64 / N as f64 - 1.0);
    let mut inside = 0u64;
    for x in 0..N {
        for y in 0..N {
            for z in 0..N {
                let p = [point(x, 0), point(y, 1), point(z, 2)];
                inside += u64::from(off_ball(p) < 0.0 && off_ring(p, at) < 0.0);
            }
        }
    }
    inside as f64 * half.iter().map(|h| 2.0 * h).product::<f64>() / (N * N * N) as f64
}

#[test]
fn ring_points_stay_on_the_ring_and_every_step_file_reads_back() {
    let ball = Solid::sphere(BALL, SEGMENTS);
    for at in [
        [2.9, 6.4, 5.6],
        [2.8614562354833217, 6.399275396893823, 5.631886187111475],
        [0.0, 6.0, 5.0],
        [6.0, 1.0, 4.9],
    ] {
        let ring = Solid::torus(RING.0, RING.1, SEGMENTS).translate(at[0], at[1], at[2]);
        let common = ball.intersection(&ring);
        let mesh = common.to_mesh(SEGMENTS);
        for v in mesh.vertices.chunks(3) {
            let p = [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])];
            // What is well inside the ball can only be on the ring.
            if off_ball(p) < -0.15 {
                assert!(off_ring(p, at).abs() < 0.03, "{at:?}: {p:?}");
            }
        }
        let want = shared(at);
        assert!(
            (common.volume() - want).abs() < 0.06 * want,
            "{at:?}: {} instead of {want}",
            common.volume()
        );
        for (name, part) in [
            ("union", ball.union(&ring)),
            ("difference", ball.difference(&ring)),
            ("intersection", common),
        ] {
            let file = part.to_step_buffer().unwrap();
            let back = Solid::from_step_buffer(&file)
                .unwrap_or_else(|e| panic!("{at:?} {name}: can't be read back: {e}"));
            assert!(part.is_closed() && back.is_closed(), "{at:?} {name}: open");
            let (was, is) = (part.volume(), back.volume());
            assert!(
                (is - was).abs() < 0.01 * was,
                "{at:?} {name}: {was} came back as {is}"
            );
        }
    }
}
