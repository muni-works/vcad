//! Holes and shaped ends on every flange of a folded part, against positions
//! worked out by hand: drawn as sheet metal and as a plain solid.

use serde_json::{json, Value};
use std::f64::consts::{FRAC_PI_2, PI};
use vcad_kernel::sheet_json::{
    evaluate_sheet_metal_chain, flatten_solid_to_sheet_metal, sheet_metal_folded_step,
};
use vcad_kernel::Solid;

const WIDE: f64 = 120.0;
const DEEP: f64 = 60.0;
const FLANGE: f64 = 50.0;

/// Thickness, inside radius, K-factor, fold directions of the ends at +X, -X.
const PLATES: [(f64, f64, f64, &[&str]); 5] = [
    (4.0, 4.0, 0.435, &["Up", "Up"]),
    (3.0, 4.5, 0.42, &["Down", "Down"]),
    (2.0, 2.0, 0.44, &["Down", "Down"]),
    (4.5, 6.75, 0.42, &["Up", "Up"]),
    (8.0, 12.0, 0.42, &["Up"]),
];

/// Round holes: panel, centre, radius. Panel 1 is the flange at +X, 2 at -X.
const HOLES: [(usize, [f64; 2], f64); 4] = [
    (0, [31.0, 22.0], 2.75),
    (1, [14.0, 21.0], 2.15),
    (1, [44.0, 37.0], 4.0),
    (2, [19.0, 25.0], 3.3),
];

fn line(a: [f64; 2], b: [f64; 2]) -> Value {
    json!({"type": "Line", "start": {"x": a[0], "y": a[1]}, "end": {"x": b[0], "y": b[1]}})
}

fn arc(a: [f64; 2], b: [f64; 2], c: [f64; 2], ccw: bool) -> Value {
    json!({"type": "Arc", "start": {"x": a[0], "y": a[1]}, "end": {"x": b[0], "y": b[1]},
        "center": {"x": c[0], "y": c[1]}, "ccw": ccw})
}

/// Everything beyond a half round of the flange's full width at its end.
fn round_end() -> Value {
    let r = 0.5 * DEEP;
    let y = FLANGE - r;
    let out = 5.0;
    json!({"type": "Outline", "segments": [
        arc([DEEP, y], [0.0, y], [r, y], true),
        line([0.0, y], [-out, y]),
        line([-out, y], [-out, FLANGE + out]),
        line([-out, FLANGE + out], [DEEP + out, FLANGE + out]),
        line([DEEP + out, FLANGE + out], [DEEP + out, y]),
        line([DEEP + out, y], [DEEP, y]),
    ]})
}

fn chain(t: f64, r: f64, k: f64, folds: &[&str]) -> Vec<Value> {
    let mut ops = vec![
        json!({"type": "BaseFlangeRect", "width": WIDE, "depth": DEEP,
        "thickness": t, "material": "al-soft"}),
    ];
    for (fold, edge) in folds.iter().zip([1, 3]) {
        ops.push(
            json!({"type": "EdgeFlange", "panelId": 0, "edgeIndex": edge, "length": FLANGE,
            "angle": FRAC_PI_2, "radius": r, "direction": fold, "manualK": k}),
        );
    }
    for (panel, c, r) in HOLES {
        if panel <= folds.len() {
            ops.push(json!({"type": "Cut", "panelId": panel, "shape":
                {"type": "Circle", "center": {"x": c[0], "y": c[1]}, "radius": r}}));
        }
    }
    // The end at +X is round, the one at -X loses a corner of 12 mm.
    ops.push(json!({"type": "Cut", "panelId": 1, "shape": round_end()}));
    if folds.len() > 1 {
        let (x, y) = (12.0, FLANGE - 12.0);
        ops.push(
            json!({"type": "Cut", "panelId": 2, "shape": {"type": "Outline", "segments": [
                line([x, FLANGE], [0.0, FLANGE]),
                line([0.0, FLANGE], [0.0, y]),
                line([0.0, y], [x, FLANGE]),
            ]}}),
        );
    }
    ops
}

fn run(ops: &[Value]) -> Value {
    serde_json::from_str(&evaluate_sheet_metal_chain(&json!(ops).to_string())).unwrap()
}

/// A point of a panel in the flat, by hand. The flange at +X starts one bend
/// allowance past the base; its X runs up the edge. The one at -X runs down.
fn in_flat(panel: usize, [x, y]: [f64; 2], allowance: f64) -> [f64; 2] {
    match panel {
        0 => [x, y],
        1 => [WIDE + allowance + y, x],
        _ => [-allowance - y, DEEP - x],
    }
}

fn numbers(dxf: &str, entity: &str) -> Vec<Vec<f64>> {
    dxf.split(&format!("0\n{entity}\n8\nCUT\n"))
        .skip(1)
        .map(|s| {
            let l: Vec<&str> = s.lines().collect();
            l.as_chunks::<2>()
                .0
                .iter()
                .take_while(|p| p[0] != "0")
                .filter(|p| ["10", "20", "40"].contains(&p[0]))
                .map(|p| p[1].parse().unwrap())
                .collect()
        })
        .collect()
}

/// Centre and radius of every circle.
fn circles(dxf: &str) -> Vec<[f64; 3]> {
    let of = |c: Vec<f64>| [c[0], c[1], c[2]];
    numbers(dxf, "CIRCLE").into_iter().map(of).collect()
}

fn outline(dxf: &str) -> Vec<[f64; 2]> {
    let all = numbers(dxf, "LWPOLYLINE");
    assert_eq!(all.len(), 1, "every hole is a circle");
    all[0].as_chunks::<2>().0.to_vec()
}

fn area(p: &[[f64; 2]]) -> f64 {
    let s: f64 = (0..p.len())
        .map(|i| (p[i], p[(i + 1) % p.len()]))
        .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
        .sum();
    0.5 * s.abs()
}

/// Area inside the flat's outline, by hand.
fn area_by_hand(folds: usize, allowance: f64) -> f64 {
    let r = 0.5 * DEEP;
    let round_off = 2.0 * r * r - 0.5 * PI * r * r;
    let corner = if folds > 1 { 72.0 } else { 0.0 };
    DEEP * (WIDE + folds as f64 * (allowance + FLANGE)) - round_off - corner
}

#[test]
fn drawn_as_sheet_metal_every_cut_is_where_worked_out_by_hand() {
    for (t, r, k, folds) in PLATES {
        let what = format!("t {t}");
        let out = run(&chain(t, r, k, folds));
        assert!(out["error"].is_null(), "{what}: {}", out["error"]);
        let off = out["flat_pattern"]["fold_check"]["max_off_mm"].as_f64();
        assert!(off.unwrap() < 0.02, "{what}: {off:?} off");
        let dxf = out["dxf"].as_str().unwrap();
        let allowance = FRAC_PI_2 * (r + k * t);
        let is = circles(dxf);
        let holes: Vec<_> = HOLES.iter().filter(|h| h.0 <= folds.len()).collect();
        assert_eq!(is.len(), holes.len(), "{what}");
        for (panel, c, radius) in holes {
            let c = in_flat(*panel, *c, allowance);
            assert!(
                is.iter().any(|h| (h[0] - c[0]).abs() < 0.002
                    && (h[1] - c[1]).abs() < 0.002
                    && (h[2] - radius).abs() < 0.002),
                "{what}: no hole of radius {radius} at {c:?}: {is:?}"
            );
        }
        let outline = outline(dxf);
        let hand = area_by_hand(folds.len(), allowance);
        assert!(
            (area(&outline) - hand).abs() < 0.5,
            "{what}: {} {hand}",
            area(&outline)
        );
        // The tip of the round end, and the corner cut off the other one.
        let tip = outline.iter().map(|p| p[0]).fold(f64::MIN, f64::max);
        assert!(
            (tip - in_flat(1, [0.0, FLANGE], allowance)[0]).abs() < 0.01,
            "{what}: {tip}"
        );
        let mut marks = Vec::new();
        if folds.len() > 1 {
            marks.push(in_flat(2, [12.0, FLANGE], allowance));
            marks.push(in_flat(2, [0.0, FLANGE - 12.0], allowance));
        }
        for m in marks {
            assert!(
                outline
                    .iter()
                    .any(|p| (p[0] - m[0]).hypot(p[1] - m[1]) < 0.01),
                "{what}: nothing at {m:?}"
            );
        }
    }
}

#[test]
fn as_a_solid_every_cut_comes_out_the_same() {
    for (t, r, k, folds) in PLATES {
        let what = format!("t {t}");
        let ops = chain(t, r, k, folds);
        // The folded part goes through STEP, as one from another program does.
        let step: Value =
            serde_json::from_str(&sheet_metal_folded_step(&json!(ops).to_string())).unwrap();
        assert!(step["error"].is_null(), "{what}: {}", step["error"]);
        let step = step["step"].as_str().unwrap();
        // The holes are true cylinders in it.
        for (_, _, radius) in HOLES.iter().filter(|h| h.0 <= folds.len()) {
            assert!(
                step.lines()
                    .any(|l| l.contains("CYLINDRICAL_SURFACE") && ends_in(l, *radius)),
                "{what}: no cylinder of radius {radius}"
            );
        }
        let mesh = Solid::from_step_buffer(step.as_bytes())
            .unwrap()
            .to_mesh(96);
        let positions: Vec<f64> = mesh.vertices.iter().map(|&x| f64::from(x)).collect();
        let request = json!({"positions": positions, "indices": mesh.indices, "manualK": k});
        let out: Value =
            serde_json::from_str(&flatten_solid_to_sheet_metal(&request.to_string())).unwrap();
        assert!(out["error"].is_null(), "{what}: {}", out["error"]);
        let dxf = out["dxf"].as_str().unwrap();

        let allowance = FRAC_PI_2 * (r + k * t);
        let hand = area_by_hand(folds.len(), allowance);
        let is = area(&outline(dxf));
        assert!(
            (is - hand).abs() < 0.001 * hand,
            "{what}: {is}, by hand {hand}"
        );
        // The drawing may be turned or seen from the other side, so compare
        // how far the holes are from each other.
        let is = circles(dxf);
        let holes: Vec<_> = HOLES.iter().filter(|h| h.0 <= folds.len()).collect();
        assert_eq!(is.len(), holes.len(), "{what}: {is:?}");
        let find = |r: f64| is.iter().find(|h| (h[2] - r).abs() < 0.01).unwrap();
        for a in &holes {
            for b in &holes {
                let (p, q) = (in_flat(a.0, a.1, allowance), in_flat(b.0, b.1, allowance));
                let hand = (p[0] - q[0]).hypot(p[1] - q[1]);
                let (p, q) = (find(a.2), find(b.2));
                let is = (p[0] - q[0]).hypot(p[1] - q[1]);
                assert!((is - hand).abs() < 0.05, "{what}: {is}, by hand {hand}");
            }
        }
    }
}

fn ends_in(line: &str, radius: f64) -> bool {
    line.rsplit(',')
        .next()
        .and_then(|s| s.trim_end_matches([')', ';']).trim().parse::<f64>().ok())
        .is_some_and(|r| (r - radius).abs() < 1e-6)
}

/// A flange that is a disc running into a strap beside the bend.
#[test]
fn a_disc_on_a_strap_is_a_free_outline() {
    let (t, r, k) = (4.0, 4.0, 0.435);
    let (disc, strap, up) = (21.0f64, 10.0f64, 45.0f64);
    let (w, c) = (50.0, 25.0);
    // Where the strap runs into the disc.
    let join = up - (disc * disc - strap * strap).sqrt();
    let top = up + disc + 5.0;
    let ops = [
        // The fold takes only the strap's width of the plate's edge.
        json!({"type": "BaseFlangePolygon", "thickness": t, "material": "al-soft",
            "outline": [[0.0, 0.0], [w, 0.0], [w, 40.0], [0.0, 40.0]]}),
        json!({"type": "EdgeFlange", "panelId": 0, "edgeIndex": 0, "length": up + disc,
            "angle": FRAC_PI_2, "radius": r, "direction": "Down", "manualK": k}),
        // Left and right of it, starting 6 mm from the bend.
        json!({"type": "Cut", "panelId": 1, "shape": {"type": "Outline", "segments": [
            line([-5.0, 6.0], [c - strap, 6.0]),
            line([c - strap, 6.0], [c - strap, join]),
            arc([c - strap, join], [c, up + disc], [c, up], false),
            line([c, up + disc], [c, top]),
            line([c, top], [-5.0, top]),
            line([-5.0, top], [-5.0, 6.0]),
        ]}}),
        json!({"type": "Cut", "panelId": 1, "shape": {"type": "Outline", "segments": [
            line([w + 5.0, 6.0], [c + strap, 6.0]),
            line([c + strap, 6.0], [c + strap, join]),
            arc([c + strap, join], [c, up + disc], [c, up], true),
            line([c, up + disc], [c, top]),
            line([c, top], [w + 5.0, top]),
            line([w + 5.0, top], [w + 5.0, 6.0]),
        ]}}),
        json!({"type": "Cut", "panelId": 1, "shape":
            {"type": "Circle", "center": {"x": c, "y": up}, "radius": 11.0}}),
    ];
    let out = run(&ops);
    assert!(out["error"].is_null(), "{}", out["error"]);
    let dxf = out["dxf"].as_str().unwrap();
    // Plate, bend and the 6 mm beside it, strap, and the disc less the piece
    // of it the strap already covers.
    let half = (strap / disc).asin();
    let covered = disc * disc * (half - half.sin() * half.cos());
    let allowance = FRAC_PI_2 * (r + k * t);
    let hand =
        w * (40.0 + allowance + 6.0) + 2.0 * strap * (join - 6.0) + PI * disc * disc - covered;
    let is = area(&outline(dxf));
    assert!((is - hand).abs() < 0.6, "{is}, by hand {hand}");
    let hole = circles(dxf)[0];
    assert!((hole[1] + allowance + up).abs() < 0.002 && (hole[2] - 11.0).abs() < 0.002);
}

/// The gate reads circles too.
#[test]
fn a_changed_circle_is_refused() {
    use vcad_kernel::vcad_kernel_math::{Point3, Vec3};
    use vcad_kernel::vcad_kernel_sheet::{check_dxf_folds_onto_part, DrawingPose};
    let plate = Solid::cube(40.0, 30.0, 2.0).translate(0.0, 0.0, -1.0);
    let hole = Solid::cylinder(4.0, 6.0, 64).translate(12.0, 14.0, -3.0);
    let mesh = plate.difference(&hole).to_mesh(64);
    let corner = |i: u32| {
        let p = &mesh.vertices[3 * i as usize..][..3];
        Point3::new(p[0].into(), p[1].into(), p[2].into())
    };
    let part: Vec<[Point3; 3]> = mesh
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| t.map(corner))
        .collect();
    let pose = DrawingPose {
        origin: Point3::new(0.0, 0.0, 0.0),
        x: Vec3::new(1.0, 0.0, 0.0),
        y: Vec3::new(0.0, 1.0, 0.0),
    };
    let check = |circle: &str| {
        let dxf = format!(
            "0\nSECTION\n2\nENTITIES\n0\nLWPOLYLINE\n8\nCUT\n90\n4\n70\n1\n10\n0\n20\n0\n10\n40\n20\n0\n10\n40\n20\n30\n10\n0\n20\n30\n{circle}0\nENDSEC\n0\nEOF\n"
        );
        check_dxf_folds_onto_part(&dxf, &[], 2.0, pose, &part, 0.1)
    };
    let circle = |x, y, r| format!("0\nCIRCLE\n8\nCUT\n10\n{x}\n20\n{y}\n40\n{r}\n");
    assert!(check(&circle(12.0, 14.0, 4.0)).unwrap() < 0.02);
    for bad in [
        circle(12.3, 14.0, 4.0),
        circle(12.0, 14.0, 3.8),
        circle(12.0, 14.0, 4.2),
        circle(12.0, 14.0, -4.0),
        String::new(),
        "0\nCIRCLE\n8\nCUT\n10\n12\n20\n14\n".into(),
        "0\nELLIPSE\n8\nCUT\n10\n12\n20\n14\n".into(),
    ] {
        assert!(check(&bad).is_err(), "{bad}");
    }
}

#[test]
fn a_cut_that_reaches_a_bend_names_it() {
    let (t, r, k, folds) = PLATES[0];
    for (panel, y) in [(1, 2.0), (2, 3.0)] {
        let mut ops = chain(t, r, k, folds);
        ops.push(json!({"type": "Cut", "panelId": panel, "shape":
            {"type": "Circle", "center": {"x": 30.0, "y": y}, "radius": 3.0}}));
        let out = run(&ops);
        let why = out["error"].as_str().unwrap();
        let bend = format!("panel {panel} reaches into bend {}", panel - 1);
        assert!(why.contains(&bend), "{why}");
        assert_eq!(out["dxf"], "");
    }
}
