//! Round walls, cones and flat faces that meet at an angle, beside an edge or
//! half a millimetre apart. Each part has to keep its true surfaces, close, and
//! have the right volume.

use std::collections::HashMap;

use vcad_eval::{evaluate_document, EvalOptions};
use vcad_kernel::{Solid, SolidFidelity};

/// Evaluate `part` and hold it to `volume`, within `off` mm³.
///
/// Curved parts come out a little small as triangles, so `off` allows for that
/// and not for more.
fn exact(part: &str, volume: f64, off: f64) {
    let solid = made(part);
    assert_eq!(solid.fidelity(), SolidFidelity::Analytic, "facets: {part}");

    // Every edge of the true surfaces joins two faces, by where it ends.
    let topo = &solid.as_brep().expect("true surfaces").topology;
    let end = |v| {
        let p = topo.vertices[v].point;
        [p.x, p.y, p.z].map(|c: f64| (c * 1e4).round() as i64)
    };
    let mut uses: HashMap<_, usize> = HashMap::new();
    for face in topo.faces.values() {
        for &l in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
            for he in topo.loop_half_edges(l) {
                let half = &topo.half_edges[he];
                let next = half.next.expect("closed loop");
                let (a, b) = (end(half.origin), end(topo.half_edges[next].origin));
                *uses.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }
    let loose = uses.iter().filter(|(e, n)| e.0 != e.1 && *n % 2 == 1);
    assert_eq!(loose.count(), 0, "loose edges: {part}");

    closed(&solid, part, volume, off);
}

/// Evaluate `part`.
fn made(part: &str) -> Solid {
    let doc = vcad_loon::eval_vcad(&format!("[root {part} \"steel\"]"), None).expect("loon");
    let scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluates");
    scene.parts[0].solid.clone().expect("a solid")
}

/// The mesh of `solid` closes and holds `volume`, within `off` mm³.
fn closed(solid: &Solid, part: &str, volume: f64, off: f64) {
    let mesh = solid.to_mesh(0);
    assert_eq!(vcad_kernel_booleans::mesh_report(&mesh).open_edges, 0);
    let at = |i: u32| [0, 1, 2].map(|k| f64::from(mesh.vertices[3 * i as usize + k]));
    let got: f64 = (mesh.indices.as_chunks::<3>().0.iter())
        .map(|t| {
            let [a, b, c] = t.map(at);
            (a[0] * (b[1] * c[2] - b[2] * c[1])
                + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum();
    assert!(
        (got - volume).abs() < off,
        "{got} mm³, not {volume}: {part}"
    );
}

/// A tube along Z about the origin.
const TUBE: &str = "[difference [translate 0 0 -16 [cylinder 5 32]] \
     [translate 0 0 -15 [cylinder 6 30]]]";

/// A disc with a 1 mm chamfer at the top.
const DISC: &str = "[union [cylinder 30 7] [translate 0 0 7 [cone 30 29 1]]]";

/// A sleeve, 31 outside and 24 inside.
const SLEEVE: &str = "[difference [translate 0 0 -1 [cylinder 24 32]] [cylinder 31 30]]";

#[test]
fn equal_bars_cross_at_an_angle() {
    // Two bars less what they share, 16/3 r³ / sin.
    for angle in [35.0_f64, 60.0] {
        let shared = 16.0 / 3.0 * 64.0 / angle.to_radians().sin();
        let volume = 2.0 * std::f64::consts::PI * 16.0 * 30.0 - shared;
        let bar = "[translate 0 0 -15 [cylinder 4 30]]";
        exact(
            &format!("[union {bar} [rotate {angle} 0 0 {bar}]]"),
            volume,
            3.0,
        );
    }
}

#[test]
fn a_tube_cut_by_a_tube() {
    exact(
        &format!("[difference [rotate 90 0 0 {TUBE}] {TUBE}]"),
        920.4,
        1.5,
    );
}

#[test]
fn slanted_bores_through_a_block() {
    let bore = "[translate 0 0 -20 [cylinder 3 40]]";
    exact(
        &format!(
            "[difference [union {bore} [rotate 60 0 0 {bore}]] \
             [translate -7 -11 -9 [cube 14 22 18]]]"
        ),
        4485.6,
        1.5,
    );
}

#[test]
fn a_bar_half_out_of_a_post() {
    exact(
        "[union [translate 6.8 0 4 [rotate 90 0 0 [translate 0 0 -15 [cylinder 2.5 30]]]] \
         [cylinder 8 10]]",
        2458.5,
        1.0,
    );
}

#[test]
fn a_tapered_hole_with_its_tip_inside() {
    exact(
        "[difference [translate 0 0 5 [rotate 0 90 0 [cone 1 3 9]]] [cylinder 8 10]]",
        1917.2,
        1.0,
    );
}

#[test]
fn a_countersink_beside_the_crown_of_a_round_wall() {
    for (aside, volume) in [(3, 36228.0), (4, 36232.2), (8, 36258.4)] {
        exact(
            &format!(
                "[difference [translate 0 {aside} 11 [rotate 0 90 0 \
                 [union [translate 0 0 28.4 [cone 1.5 3.9 2.4]] \
                 [translate 0 0 30.7 [cylinder 3.9 5]]]]] {SLEEVE}]"
            ),
            volume,
            3.5,
        );
    }
    exact(
        &format!(
            "[union [translate 0 4 11 [rotate 0 90 0 [translate 0 0 28 [cone 1.5 3.9 6]]]] {SLEEVE}]"
        ),
        36396.8,
        3.5,
    );
}

#[test]
fn a_countersink_running_into_a_chamfer() {
    let head = "[translate 26.4 0 8 [union [cylinder 3.05 3.5] \
         [translate 0 0 -1.7 [cone 1.2 2.95 1.75]]]]";
    exact(&format!("[difference {head} {DISC}]"), 22503.2, 3.0);
    exact(
        &format!("[difference [rotate 0 0 17 {head}] {DISC}]"),
        22503.2,
        3.0,
    );
}

#[test]
fn a_hole_over_a_small_step_in_a_round_wall() {
    exact(
        "[difference [rotate 0 90 0 [translate 0 0 14 [cylinder 1.2 8]]] \
         [union [translate 0 0 0.1 [cylinder 18 14]] \
         [difference [translate 0 0 -7 [cylinder 15 22]] [translate 0 0 -6 [cylinder 20 15]]]]]",
        19703.9,
        1.5,
    );
}

#[test]
fn thin_blades_that_do_not_touch() {
    exact(
        "[circular-pattern 0 0 0 0 0 1 9 360 [difference \
         [difference [cylinder 30 14] [cylinder 40 14]] \
         [translate 14 0 0 [rotate 39 0 0 [cube 17 0.5 9]]]]]",
        641.5,
        0.2,
    );
}

/// A pocket lofted through ten 96-sided outlines runs out through the round
/// underside of a block. Its outline does not part that wall, and cutting the
/// wall once per facet took minutes and left it torn.
#[test]
fn a_lofted_pocket_runs_out_through_a_round_wall() {
    let outline = |y: f64, r: f64| {
        let corner = |i: usize| {
            let a = std::f64::consts::TAU * (i as f64 + 0.37) / 96.0;
            format!("{:.6} {:.6}", r * a.cos(), 5.0 + r * a.sin())
        };
        let corners = (0..96).map(corner).collect::<Vec<_>>().join("  ");
        format!("[sketch 0 {y:.6} 0 1 0 0 0 0 1 #[[polygon #[{corners}]]]]")
    };
    let mut outlines = vec![outline(9.0, 22.0)];
    for i in 0..9 {
        let t = f64::from(i) / 8.0;
        let y = 12.0 + 8.0 * (1.0 - (std::f64::consts::FRAC_PI_2 * t).cos());
        let r = 22.0 + 8.0 * (1.0 - (1.0 - (0.95 * t).powi(2)).sqrt());
        outlines.push(outline(y, r));
    }
    let part = format!(
        "[difference [loft #[{}]] [difference \
         [translate 0 -1 -5 [rotate -90 0 0 [cylinder 30 40]]] \
         [translate -45 0 0 [cube 90 19 45]]]]",
        outlines.join(" ")
    );
    // The drawing's own volume, counted in slices: 54786.4. The mesh of the
    // round wall holds 2.7 more, between its chords.
    closed(&made(&part), &part, 54786.4, 3.0);
}

/// A bore and the keyway block that touches it along one line, joined and cut
/// out of a disc. The block's wall runs on past the bore: no corner there.
#[test]
fn a_keyway_block_touches_its_bore() {
    let tool = "[union [translate -3 10 0 [cube 6 6 40]] [cylinder 10 40]]";
    let volume = 20.0 * (std::f64::consts::PI * (2500.0 - 100.0) - 36.0);
    exact(
        &format!("[difference {tool} [cylinder 50 20]]"),
        volume,
        10.0,
    );
}

/// A block or pocket with `n` flat sides that lean: an `n`-sided outline at
/// `x`, `z`, corners `low` from its centre, lofted to one `high` at `z + h`.
fn leaning_sides(n: usize, [x, z]: [f64; 2], [low, high]: [f64; 2], h: f64) -> String {
    let outline = |z: f64, r: f64| {
        let corner = |i: usize| {
            let a = std::f64::consts::TAU * i as f64 / n as f64 + 0.1;
            format!("{:.4} {:.4}", r * a.cos(), r * a.sin())
        };
        let corners = (0..n).map(corner).collect::<Vec<_>>().join("  ");
        format!("[sketch {x} 0 {z} 1 0 0 0 1 0 #[[polygon #[{corners}]]]]")
    };
    format!("[loft #[{} {}]]", outline(z, low), outline(z + h, high))
}

// The volumes below are counted in slices from the drawing, not by vcad.

/// The hole's wall meets leaning flat sides, two or more of them at each end.
#[test]
fn a_round_hole_across_leaning_flat_sides() {
    for (n, volume) in [(6, 3421.79), (12, 3973.90)] {
        let block = leaning_sides(n, [0.0, 0.0], [12.0, 9.5], 12.0);
        let hole = "[translate 0 0 6 [rotate 0 90 0 [cylinder 2.5 40]]]";
        exact(&format!("[difference {hole} {block}]"), volume, 0.3);
    }
}

/// A round recess from above, half beside the block: its wall is cut along
/// the outline of the leaning sides, and by the block's top.
#[test]
fn a_round_recess_over_the_edge_of_leaning_flat_sides() {
    for (n, x, volume) in [(6, 11, 3553.11), (24, 11, 4230.70), (6, 9, 3469.16)] {
        let block = leaning_sides(n, [0.0, 0.0], [12.0, 9.5], 12.0);
        let recess = format!("[translate {x} 0 6 [cylinder 4 20]]");
        exact(&format!("[difference {recess} {block}]"), volume, 0.3);
    }
}

/// A pocket with 24 leaning sides runs out through a round wall and its rim.
#[test]
fn a_pocket_with_leaning_sides_runs_out_over_a_rim() {
    let pocket = leaning_sides(24, [6.0, 5.0], [6.0, 8.0], 10.0);
    exact(
        &format!("[difference {pocket} [cylinder 10 12]]"),
        2984.22,
        0.8,
    );
}

/// Pieces of a ring on a disc as wide as the ring, two of them higher than the
/// third. The disc's top is left inside the ring and between the pieces, where
/// it has the ring's inner circle on its edge already.
#[test]
fn pieces_of_a_ring_stand_on_a_disc() {
    let piece = |from: f64, to: f64, height: f64| {
        let at = |r: f64, turn: f64| {
            let (sin, cos) = turn.to_radians().sin_cos();
            format!("{:.9} {:.9}", r * cos, r * sin)
        };
        format!(
            "[extrude 0 0 {height} [sketch 0 0 1 1 0 0 0 1 0 #[[line {} {}] \
             [arc {} {} 0 0 true] [line {} {}] [arc {} {} 0 0 false]]]]",
            at(20.0, from),
            at(37.0, from),
            at(37.0, from),
            at(37.0, to),
            at(37.0, to),
            at(20.0, to),
            at(20.0, to),
            at(20.0, from),
        )
    };
    let disc = "[cylinder 37 5.6]";
    let volume =
        |turns: f64, above: f64| std::f64::consts::PI * (1369.0 - 400.0) * turns / 360.0 * above;
    let whole = std::f64::consts::PI * 1369.0 * 5.6;
    let high = format!("[union {} {disc}]", piece(-11.0, 57.0, 10.4));
    // The coarse arc of the drawing lies on the disc's rim, not inside it.
    exact(&high, whole + volume(68.0, 5.8), 12.0);
    let both = format!("[union {} {high}]", piece(123.0, 191.0, 10.4));
    exact(&both, whole + volume(136.0, 5.8), 12.0);
    // The low piece reaches from one of them into the other.
    let all = format!("[union {} {both}]", piece(50.0, 130.0, 5.5));
    exact(&all, whole + volume(136.0, 5.8) + volume(66.0, 0.9), 12.0);
    let faces = made(&high)
        .as_brep()
        .expect("true surfaces")
        .topology
        .faces
        .len();
    assert!(faces < 14, "{faces} faces: slivers between the arcs");
}

/// A hole beside the middle of a recess with a slanted rim drops partly
/// through its floor and partly through the slope.
#[test]
fn a_hole_drops_into_the_slanted_rim_of_a_recess() {
    // The rim is 20 wide at the floor, z 8, and 22 at the top, z 10.
    let recess = "[difference [translate 0 0 8 [cone 20 22.5 2.5]] \
         [translate -30 -30 0 [cube 60 60 10]]]";
    // What two discs `d` apart share.
    let shared = |r: f64, s: f64, d: f64| {
        if d >= r + s {
            return 0.0;
        }
        if d <= (r - s).abs() {
            return std::f64::consts::PI * r.min(s).powi(2);
        }
        let part = |r: f64, s: f64| {
            let c = (d * d + r * r - s * s) / (2.0 * d);
            r * r * (c / r).acos() - c * (r * r - c * c).sqrt()
        };
        part(r, s) + part(s, r)
    };
    let cut = |z: f64, r: f64, d: f64| std::f64::consts::PI * r * r - shared(20.0 + z, r, d);
    let frustum = std::f64::consts::PI * 2.0 / 3.0 * (400.0 + 440.0 + 484.0);
    // Through the floor's edge, through the whole slope, in the slope alone,
    // over the upper edge, and with a floor of its own above the recess's.
    for (r, d, turn, bottom) in [
        (3.0, 18.0, 0.0_f64, -1.0),
        (3.0, 18.0, 157.5, -1.0),
        (3.0, 21.0, 40.0, -1.0),
        (0.4, 21.0, 0.0, -1.0),
        (2.5, 23.0, 0.0, -1.0),
        (3.0, 18.0, 80.0, 2.0),
    ] {
        let (sin, cos) = turn.to_radians().sin_cos();
        let hole = format!(
            "[translate {:.9} {:.9} {bottom} [cylinder {r} 15]]",
            d * cos,
            d * sin
        );
        let steps = 2000;
        let step = 2.0 / f64::from(steps);
        let slope: f64 = (0..steps)
            .map(|k| cut((f64::from(k) + 0.5) * step, r, d) * step)
            .sum();
        let below = (8.0 - f64::max(bottom, 0.0)) * std::f64::consts::PI * r * r;
        let volume = 36000.0 - frustum - below - slope;
        exact(&format!("[difference {hole} {recess}]"), volume, 5.0);
    }
}

/// A bar on the edge of a disc, both standing in a stack of cone rings. The
/// bar's wall ends at the disc, and every ring crosses what is left of it.
#[test]
fn a_bar_on_a_disc_leaves_a_stack_of_cones() {
    let stack = [
        (25.0, -25.0),
        (25.0, 4.0),
        (24.732, 5.999),
        (23.962, 7.857),
        (22.735, 9.435),
        (21.108, 10.608),
        (19.213, 11.3),
        (17.2, 11.5),
    ];
    let corners: String = stack.iter().map(|(r, z)| format!(" {r} {z}")).collect();
    let part = format!(
        "[union [union [translate 19 -8 -11 [cylinder 2.2 22]] [translate 0 0 -11 [cylinder 21 22]]] \
         [revolve 0 0 0 0 0 1 360 [sketch 0 0 0 1 0 0 0 0 1 #[[polygon #[0 -25{corners} 0 11.5]]]]]]"
    );
    // The circle a stack of slices has beside the bar's.
    let (bar, away) = (2.2_f64, 19.0_f64.hypot(8.0));
    let slice = |z: f64| {
        let ring = stack.windows(2).find(|w| (w[0].1..w[1].1).contains(&z));
        let cone = ring.map_or(0.0, |w| {
            w[0].0 + (z - w[0].1) / (w[1].1 - w[0].1) * (w[1].0 - w[0].0)
        });
        let in_disc = (-11.0..11.0).contains(&z);
        let r: f64 = if in_disc { cone.max(21.0) } else { cone };
        let whole = std::f64::consts::PI * r * r;
        if !in_disc || away + bar <= r {
            return whole;
        }
        let part_of = |r: f64, other: f64| {
            let h = (away * away + r * r - other * other) / (2.0 * away);
            r * r * (h / r).acos() - h * (r * r - h * h).sqrt()
        };
        whole + std::f64::consts::PI * bar * bar - part_of(r, bar) - part_of(bar, r)
    };
    let step = 36.5 / 73_000.0;
    let volume: f64 = (0..73_000)
        .map(|i| slice(-25.0 + (f64::from(i) + 0.5) * step) * step)
        .sum();
    exact(&part, volume, 20.0);
}

/// A block joined to a chamfered disc, with a hole that runs out through the
/// chamfer where the block's side ends it.
#[test]
fn a_hole_over_the_end_of_a_piece_of_chamfer() {
    let disc = "[union [translate 0 0 10.5 [cone 44.7 43.2 1.5]] [cylinder 44.7 10.5]]";
    let block = "[intersection [cylinder 45.6 12] [translate 18 -18 -5 [cube 30 60 40]]]";
    let joined = format!("[union {disc} {block}]");
    let hole = "[translate 37.879 -15.69 10 [cylinder 3.35 10]]";
    let whole = made(&joined).volume();
    // What the hole takes away, from the pieces it goes through.
    let taken = made(&format!("[intersection {joined} {hole}]")).volume();
    assert!(taken > 55.0, "{taken} mm³ taken");
    exact(&format!("[difference {hole} {joined}]"), whole - taken, 5.0);
}

/// A bar half in the slope of a cone, cut out of it and joined to it. The
/// volumes are what two circles share, summed over the height.
#[test]
fn a_bar_in_the_slope_of_a_cone() {
    let bar = "[translate 7 0 -5 [cylinder 5 30]]";
    let cone = "[cone 9 3 20]";
    exact(&format!("[difference {bar} {cone}]"), 1947.93, 2.0);
    exact(&format!("[union {bar} {cone}]"), 4304.13, 3.0);
}

/// Cut a round knob, 30 long along X with this outline (radius, height), out
/// of a bar 30 high with that one (x, y).
fn knob_out_of_a_bar(knob: &str, bar: &str) -> String {
    let outline = |at: &str, up: &str, points: &str| {
        format!("[sketch 0 0 {at} 1 0 0 {up} #[[polygon #[{points}]]]]")
    };
    let knob = outline("0", "0 0 1", knob);
    let bar = outline("3", "0 1 0", bar);
    format!(
        "[difference [rotate 0 -90 0 [revolve 0 0 0 0 0 1 360 {knob}]] \
         [extrude 0 0 30 {bar}]]"
    )
}

/// The knob's rim is rounded in steps, each a cone, and the bar's corner in
/// flat faces. Where they meet, pieces of the cones are a few hundredths of a
/// millimetre wide, and flat faces cross the round wall just beside its rim.
/// The volumes are what the bar holds outside the knob's circles, summed.
#[test]
fn a_knob_with_a_stepped_rim_beside_a_rounded_corner() {
    let four_steps = "0 -30 20 -30 20 0 19.7716 1.1481 19.1213 2.1213 18.1481 2.7716 17 3 0 3";
    let six_steps = "0 -30 20 -30 20 0 19.9319 0.5176 19.7321 1 19.4142 1.4142 19 1.7321 \
         18.5176 1.9319 18 2 0 2";
    // An inner corner of 10 mm and one of 6 mm.
    let bar = "-1.5 4 -1.3982 5.4231 -1.0949 6.8173 -0.5963 8.1542 0.0875 9.4064 0.9425 \
         10.5486 1.9514 11.5575 3.0936 12.4125 4.3458 13.0963 5.6827 13.5949 7.0769 \
         13.8982 8.5 14 10.5 14 10.5 19 -6 19 -6 4";
    exact(&knob_out_of_a_bar(six_steps, bar), 3640.86, 1.0);
    let bar = "-1.5 14 -1.4389 14.8539 -1.257 15.6904 -0.9578 16.4925 -0.5475 17.2438 \
         -0.0345 17.9292 0.5708 18.5345 1.2562 19.0475 2.0075 19.4578 2.8096 19.757 \
         3.6461 19.9389 4.5 20 6.5 20 6.5 25 -6 25 -6 14";
    exact(&knob_out_of_a_bar(four_steps, bar), 2853.07, 1.0);
    // An outer corner of 8 mm.
    let bar = "-3.5 13 -3.3785 14.3892 -3.0175 15.7362 -2.4282 17 -1.6284 18.1423 -0.6423 \
         19.1284 0.5 19.9282 1.7638 20.5175 3.1108 20.8785 4.5 21 25 21 25 -1 -3.5 \
         -1";
    exact(&knob_out_of_a_bar(four_steps, bar), 10858.49, 2.0);
}
