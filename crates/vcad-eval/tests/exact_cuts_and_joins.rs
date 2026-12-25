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
    closed(&made(&part), &part, 54787.2, 0.5);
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
