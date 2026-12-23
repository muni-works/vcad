//! A drill through a ring (torus). That pair of surfaces has no exact cut, and
//! the ring came back whole, or empty at some angles, without a word. The
//! hole must be there at every angle and size; a tool that takes nothing away
//! must leave the ring as it was.

use std::collections::HashMap;

use vcad_eval::{evaluate_document, EvalOptions, EvaluatedPart};

fn eval(part: &str) -> EvaluatedPart {
    let doc = vcad_loon::eval_vcad(&format!("[root {part} \"steel\"]"), None).expect("loon");
    let mut scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluates");
    assert!(scene.failures.is_empty(), "{part}: {:?}", scene.failures);
    scene.parts.remove(0)
}

/// Volume of the mesh, which is what an export writes.
fn volume(part: &EvaluatedPart) -> f64 {
    let p = |i: u32| {
        let v = &part.mesh.positions[i as usize * 3..i as usize * 3 + 3];
        [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
    };
    let six: f64 = (part.mesh.indices.as_chunks::<3>().0.iter())
        .map(|t| {
            let [a, b, c] = t.map(p);
            a[0] * (b[1] * c[2] - b[2] * c[1])
                + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0])
        })
        .sum();
    six / 6.0
}

fn open_edges(part: &EvaluatedPart) -> usize {
    let key = |i: u32| {
        let v = &part.mesh.positions[i as usize * 3..i as usize * 3 + 3];
        [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
    };
    let mut net = HashMap::<_, i32>::new();
    for t in part.mesh.indices.as_chunks::<3>().0 {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a != b {
                *net.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
            }
        }
    }
    net.values().map(|n| n.unsigned_abs() as usize).sum()
}

const RING: &str = "[torus 10 3]";

/// A drill of this radius along x, half a millimetre above the ring's middle,
/// turned by `deg` about the ring's axis.
fn drill(radius: f64, deg: f64) -> String {
    format!(
        "[translate 0 0 0.5 [rotate 0 0 {deg:?} [rotate 0 90 0 [translate 0 0 -30 [cylinder {radius:?} 60]]]]]"
    )
}

/// What that drill takes out of the exact ring: both crossings, summed over
/// the drill's cross-section.
fn removed(radius: f64) -> f64 {
    const N: usize = 400;
    let step = 2.0 * radius / N as f64;
    let mut sum = 0.0;
    for i in 0..N {
        for j in 0..N {
            let (y, h) = (
                -radius + (i as f64 + 0.5) * step,
                -radius + (j as f64 + 0.5) * step,
            );
            if y * y + h * h <= radius * radius {
                let w = (9.0 - (h + 0.5).powi(2)).sqrt();
                sum += ((10.0 + w).powi(2) - y * y).sqrt() - ((10.0 - w).powi(2) - y * y).sqrt();
            }
        }
    }
    2.0 * sum * step * step
}

#[test]
fn a_drilled_ring_has_its_hole_at_every_angle() {
    let whole = volume(&eval(RING));
    for deg in [0.0, 1.0, 10.0, 20.0, 30.0, 45.0, 90.0] {
        let part = eval(&format!("[difference {} {RING}]", drill(1.0, deg)));
        assert_eq!(open_edges(&part), 0, "{deg}°");
        let gone = whole - volume(&part);
        let want = removed(1.0);
        assert!(
            (gone - want).abs() < 0.05 * want,
            "{deg}°: {gone} mm3 removed, drawn {want}"
        );
    }
}

/// Holes of 1.9 % of the ring down to 0.02 %, far below what comparing the
/// volumes of two different meshes can tell apart.
#[test]
fn a_very_small_hole_is_not_lost() {
    let whole = volume(&eval(RING));
    for radius in [0.1, 0.3, 0.5] {
        let part = eval(&format!("[difference {} {RING}]", drill(radius, 0.0)));
        assert_eq!(open_edges(&part), 0, "r {radius}");
        let (gone, want) = (whole - volume(&part), removed(radius));
        assert!(want < 0.02 * whole);
        assert!(
            (gone - want).abs() < 0.15 * want,
            "r {radius}: {gone} mm3 removed, drawn {want}"
        );
    }
}

#[test]
fn a_hole_survives_the_next_cut() {
    for deg in [-20.0, 0.0, 10.0] {
        let cut = "[translate -30 9 -17 [cube 60 30 40]]";
        let both = eval(&format!(
            "[pipe {RING} [difference {}] [difference {cut}]]",
            drill(1.0, deg)
        ));
        let one = eval(&format!("[difference {cut} {RING}]"));
        assert_eq!(open_edges(&both), 0, "{deg}°");
        let gone = volume(&one) - volume(&both);
        let want = removed(1.0);
        assert!(
            (gone - want).abs() < 0.05 * want,
            "{deg}°: {gone} mm3 removed, drawn {want}"
        );
    }
}

/// Tools that take nothing away: the ring stays as drawn, exact surfaces and
/// all, and is no error.
#[test]
fn a_tool_that_misses_leaves_the_ring_alone() {
    let ring = eval(RING);
    for (what, tool) in [
        ("far outside", "[translate 40 0 0 [cylinder 2 10]]"),
        ("in the ring's eye", "[translate 0 0 -20 [cylinder 3 40]]"),
        (
            "beside, boxes overlap",
            "[translate 12 12 -20 [cylinder 1 40]]",
        ),
        ("touches from above", "[translate -20 -20 3 [cube 40 40 5]]"),
        (
            "touches the inner side",
            "[translate 0 0 -20 [cylinder 7 40]]",
        ),
    ] {
        let part = eval(&format!("[difference {tool} {RING}]"));
        assert!(
            part.mesh.positions == ring.mesh.positions && part.mesh.indices == ring.mesh.indices,
            "{what}: volume {} of {}",
            volume(&part),
            volume(&ring)
        );
    }
}

/// A pin that touches the ring from outside in one point: the exact cut left
/// nothing of the ring.
#[test]
fn a_pin_that_touches_the_ring_does_not_eat_it() {
    let whole = volume(&eval(RING));
    let part = eval(&format!(
        "[difference [translate 15 0 -20 [cylinder 2 40]] {RING}]"
    ));
    assert_eq!(open_edges(&part), 0);
    let left = volume(&part);
    assert!((left - whole).abs() < 1e-3 * whole, "{left} of {whole}");
}

/// The kernel's own figure for a plain ring read 304 mm³ instead of 1754: the
/// default fineness wasn't filled in.
#[test]
fn the_volume_figure_is_that_of_the_exported_mesh() {
    let ring = eval(RING);
    let (figure, mesh) = (ring.solid.as_ref().unwrap().volume(), volume(&ring));
    assert!((figure - mesh).abs() < 1e-4 * mesh, "{figure}, mesh {mesh}");
    let exact = 2.0 * std::f64::consts::PI.powi(2) * 10.0 * 9.0;
    assert!((figure - exact).abs() < 0.02 * exact, "{figure} of {exact}");
}

/// Nothing left is right where a bigger block takes all of a smaller one, also
/// when the two share faces.
#[test]
fn a_block_that_is_cut_away_completely_is_no_lost_cut() {
    for bigger in [
        "[cube 10 10 10]",
        "[translate -1 0 0 [cube 12 10 10]]",
        "[translate -1 -1 -1 [cube 12 12 7]]",
    ] {
        let src = format!("[root [difference {bigger} [cube 10 10 5]] \"steel\"]");
        let doc = vcad_loon::eval_vcad(&src, None).expect("loon");
        let scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluates");
        let errors: Vec<&str> = scene.failures.iter().map(|f| f.error.as_str()).collect();
        assert!(
            !errors.iter().any(|e| e.contains("cut failed")),
            "{bigger}: {errors:?}"
        );
        assert!(
            scene.parts.iter().all(|p| p.mesh.indices.is_empty()),
            "{bigger}: something is left"
        );
    }
}
