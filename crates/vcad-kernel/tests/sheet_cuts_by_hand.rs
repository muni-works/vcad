//! Holes and shaped ends on every flange of a folded part, against positions
//! worked out by hand: drawn as sheet metal and as a plain solid.

use serde_json::{json, Value};
use std::f64::consts::{FRAC_PI_2, PI};
use vcad_kernel::sheet_json::{
    evaluate_sheet_metal_chain, flatten_solid_to_sheet_metal, nested_sheet_metal_dxf,
    sheet_metal_folded_step,
};
use vcad_kernel::vcad_kernel_math::{Point3, Vec3};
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

/// Smallest and largest corner, volume, and the edges not shared by two
/// triangles that run opposite ways.
fn measure(positions: &[f64], indices: &[usize]) -> ([f64; 3], [f64; 3], f64, usize) {
    let p = |i: usize| [0, 1, 2].map(|k| positions[3 * i + k]);
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    let mut volume = 0.0;
    let mut edges = std::collections::BTreeMap::<_, i32>::new();
    for t in indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(p);
        for q in [a, b, c] {
            for k in 0..3 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
        volume += (a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
        let key = |q: [f64; 3]| q.map(|x| (x * 1e3).round() as i64);
        for (q, r) in [(a, b), (b, c), (c, a)] {
            *edges.entry((key(q), key(r))).or_default() += 1;
            *edges.entry((key(r), key(q))).or_default() -= 1;
        }
    }
    let open = edges.values().filter(|&&n| n != 0).count();
    (lo, hi, volume, open)
}

/// The mesh in the result is the folded part with its bend radii, so measuring
/// it gives what the solid gives.
#[test]
fn the_mesh_in_the_result_has_the_size_of_the_folded_part() {
    for (t, r, k, folds) in PLATES {
        for angle in [0.5, FRAC_PI_2, 2.2] {
            let what = format!("t {t}, angle {angle}");
            let mut ops = chain(t, r, k, folds);
            for op in &mut ops {
                if op["type"] == "EdgeFlange" {
                    op["angle"] = json!(angle);
                }
            }
            let out = run(&ops);
            assert!(out["error"].is_null(), "{what}: {}", out["error"]);
            let positions: Vec<f64> =
                serde_json::from_value(out["mesh"]["positions"].clone()).unwrap();
            let indices: Vec<usize> =
                serde_json::from_value(out["mesh"]["indices"].clone()).unwrap();
            let (lo, hi, volume, open) = measure(&positions, &indices);
            assert_eq!(open, 0, "{what}");
            // Every normal points out of its triangle.
            let normals: Vec<f64> = serde_json::from_value(out["mesh"]["normals"].clone()).unwrap();
            for t in indices.as_chunks::<3>().0 {
                let p = t.map(|i| [0, 1, 2].map(|k| positions[3 * i + k]));
                let (u, v) = (
                    [0, 1, 2].map(|k| p[1][k] - p[0][k]),
                    [0, 1, 2].map(|k| p[2][k] - p[0][k]),
                );
                let n = [
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ];
                let size = n.iter().map(|x| x * x).sum::<f64>().sqrt();
                if size > 1e-3 {
                    for i in t {
                        let dot: f64 = (0..3).map(|k| n[k] * normals[3 * i + k]).sum();
                        assert!(dot > 0.9 * size, "{what}: {dot} {size}");
                    }
                }
            }
            if angle == FRAC_PI_2 {
                // By hand: a flange reaches half the sheet, the radius and its
                // own length past the base's middle.
                let high = (hi[2] - lo[2]) - (t + r + FLANGE);
                assert!(high.abs() < 0.01, "{what}: {high}");
            }
            let step: Value =
                serde_json::from_str(&sheet_metal_folded_step(&json!(ops).to_string())).unwrap();
            let solid = Solid::from_step_buffer(step["step"].as_str().unwrap().as_bytes())
                .unwrap()
                .to_mesh(96);
            let positions: Vec<f64> = solid.vertices.iter().map(|&x| f64::from(x)).collect();
            let indices: Vec<usize> = solid.indices.iter().map(|&i| i as usize).collect();
            let (solid_lo, solid_hi, solid_volume, _) = measure(&positions, &indices);
            for axis in 0..3 {
                assert!(
                    (lo[axis] - solid_lo[axis]).abs() < 0.05,
                    "{what}: {lo:?} {solid_lo:?}"
                );
                assert!(
                    (hi[axis] - solid_hi[axis]).abs() < 0.05,
                    "{what}: {hi:?} {solid_hi:?}"
                );
            }
            assert!(
                (volume / solid_volume - 1.0).abs() < 0.003,
                "{what}: {volume} {solid_volume}"
            );
        }
    }
}

#[test]
fn a_nested_sheet_is_read_back_and_compared() {
    use vcad_kernel::vcad_kernel_sheet::{check_nested_dxf, PlacedPart};
    let (t, r, k, folds) = PLATES[2];
    let mut ops = chain(t, r, k, folds);
    ops[0]["engravings"] = json!([{"type": "Text", "text": "A4", "x": 60, "y": 20, "height": 6}]);
    let own = run(&ops)["dxf"].as_str().unwrap().to_string();
    let small = [
        json!({"type": "BaseFlangeRect", "width": 30, "depth": 20, "thickness": t,
        "material": "al-soft"}),
    ];
    let small_dxf = run(&small)["dxf"].as_str().unwrap().to_string();
    let nest = |at: &[(usize, f64, f64, bool)]| -> Value {
        let list: Vec<Value> = at
            .iter()
            .map(|&(sheet, x, y, rotated)| {
                json!({"chain": ops, "sheet": sheet, "dxMm": x, "dyMm": y, "rotated": rotated})
            })
            .chain([json!({"chain": small, "sheet": 0, "dxMm": 400, "dyMm": 5})])
            .collect();
        serde_json::from_str(&nested_sheet_metal_dxf(&json!(list).to_string())).unwrap()
    };
    let good = nest(&[
        (0, 5.0, 5.0, false),
        (0, 5.0, 70.0, true),
        (1, 0.0, 0.0, true),
    ]);
    assert!(good["error"].is_null(), "{}", good["error"]);
    assert_eq!(good["sheets"].as_array().unwrap().len(), 2);
    for overlapping in [
        [(0, 5.0, 5.0, false), (0, 100.0, 30.0, true)],
        [(0, 5.0, 5.0, false), (0, 5.0, 5.0, false)],
        // Side by side with nothing between them: one is 60 deep.
        [(0, 5.0, 5.0, false), (0, 5.0, 65.0, false)],
    ] {
        let out = nest(&overlapping);
        let why = out["error"].as_str().unwrap();
        assert!(why.contains("overlap"), "{why}");
        assert_eq!(out["sheets"], json!([]));
    }

    // Sheets changed on purpose.
    let sheet = good["sheets"][0].as_str().unwrap().to_string();
    let parts = [
        PlacedPart {
            dxf: &own,
            corner: [5.0, 5.0],
        },
        PlacedPart {
            dxf: &own,
            corner: [5.0, 70.0],
        },
        PlacedPart {
            dxf: &small_dxf,
            corner: [400.0, 5.0],
        },
    ];
    check_nested_dxf(&sheet, &parts).unwrap();
    // Every number of a group code changed, from the entities on.
    let change = |codes: &[&str], f: &dyn Fn(f64) -> f64| -> String {
        let (head, body) = sheet.split_at(sheet.find("ENTITIES").unwrap());
        let lines: Vec<&str> = body.lines().collect();
        let mut out = vec![lines[0].to_string()];
        for pair in lines[1..].as_chunks::<2>().0 {
            out.push(pair[0].into());
            out.push(match pair[1].parse::<f64>() {
                Ok(x) if codes.contains(&pair[0]) => format!("{:.6}", f(x)),
                _ => pair[1].into(),
            });
        }
        head.to_string() + &out.join("\n") + "\n"
    };
    assert!(check_nested_dxf(&change(&["10"], &|x| x), &parts).is_ok());
    let circle = sheet.find("0\nCIRCLE").unwrap();
    let after = circle + 2 + sheet[circle + 2..].find("\n0\n").unwrap() + 1;
    for (what, bad) in [
        ("mirrored", change(&["10", "11"], &|x| 500.0 - x)),
        ("moved", change(&["10", "11"], &|x| x + 1.0)),
        (
            "larger",
            change(&["10", "11", "20", "21", "40"], &|x| x * 1.001),
        ),
        ("larger holes", change(&["40"], &|x| x + 0.1)),
        (
            "labels swapped",
            sheet
                .replace("8\nBEND_DOWN", "8\nBEND_X")
                .replace("8\nBEND_UP", "8\nBEND_DOWN")
                .replace("8\nBEND_X", "8\nBEND_UP"),
        ),
        (
            "a hole missing",
            format!("{}{}", &sheet[..circle], &sheet[after..]),
        ),
        (
            "a hole too many",
            format!(
                "{}{}{}",
                &sheet[..after],
                &sheet[circle..after],
                &sheet[after..]
            ),
        ),
    ] {
        assert_ne!(bad, sheet, "{what}");
        assert!(check_nested_dxf(&bad, &parts).is_err(), "{what}");
    }
}

/// A sloped flange with a hole, drawn as an ordinary solid. The hole's thin
/// triangles split the sloped face, and a hole could make 60° read as 120°.
#[test]
fn a_solid_with_a_hole_in_a_sloped_flange_unfolds_at_every_angle() {
    use vcad_kernel::sheet_export::export_sheet_solid;
    use vcad_kernel::sheet_json::sheet_metal_model;
    let (t, r, k) = (4.0, 4.0, 0.43);
    for degrees in [15.0, 30.0, 45.0, 60.0, 75.0, 120.0, 135.0, 150.0_f64] {
        for other in [None, Some(90.0_f64), Some(60.0)] {
            let mut ops = vec![
                json!({"type": "BaseFlangeRect", "width": 150, "depth": 70, "thickness": t,
                       "material": "al-soft"}),
                json!({"type": "EdgeFlange", "panelId": 0, "edgeIndex": 1, "length": 45,
                       "angle": degrees.to_radians(), "radius": r, "direction": "Up", "manualK": k}),
                json!({"type": "Cut", "panelId": 1, "shape":
                       {"type": "Circle", "center": {"x": 20, "y": 25}, "radius": 2.75}}),
            ];
            let mut turned = degrees;
            let mut hand = 150.0 + 45.0;
            if let Some(o) = other {
                ops.push(
                    json!({"type": "EdgeFlange", "panelId": 0, "edgeIndex": 3, "length": 35,
                       "angle": o.to_radians(), "radius": r, "direction": "Down", "manualK": k}),
                );
                turned += o;
                hand += 35.0;
            }
            hand += turned.to_radians() * (r + k * t);
            let what = format!("{degrees} and {other:?}");
            let model = sheet_metal_model(&json!(ops).to_string()).unwrap();
            let solid = vcad_kernel::folded_sheet_solid(&model, 32).unwrap();
            // Far from the origin, where rounding is coarser.
            let solid = solid.translate(700.0, -300.0, 90.0);
            let out = export_sheet_solid(&solid, "al-soft", Some(k), None)
                .unwrap_or_else(|why| panic!("{what}: {why}"));
            let [a, b] = out.facts.size;
            assert!(
                (a.max(b) - hand).abs() < 0.06,
                "{what}: {a} x {b}, by hand {hand}"
            );
            assert!((a.min(b) - 70.0).abs() < 0.01, "{what}");
            assert_eq!(out.facts.holes.len(), 1, "{what}");
            let mut angles: Vec<f64> = out.bends.iter().map(|b| b.angle.to_degrees()).collect();
            angles.sort_by(f64::total_cmp);
            let mut wanted: Vec<f64> = std::iter::once(degrees).chain(other).collect();
            wanted.sort_by(f64::total_cmp);
            for (a, w) in angles.iter().zip(&wanted) {
                assert!((a - w).abs() < 0.05, "{what}: {angles:?}");
            }
        }
    }
}

#[test]
fn a_countersink_must_be_there_as_it_is_listed() {
    use vcad_kernel::sheet_export::export_sheet_solid;
    use vcad_kernel::vcad_kernel_sheet::{
        check_dxf_folds_onto_solid, Countersink, DrawingPose, FOLD_CHECK_TOL_MM,
    };
    let blank = Solid::cube(60.0, 40.0, 5.0);
    let sink = Solid::cone(2.0, 5.0, 3.0, 64).translate(20.0, 15.0, 3.0);
    let hole = Solid::cylinder(2.0, 9.0, 64).translate(20.0, 15.0, -1.0);
    let solid = blank.difference(&sink).difference(&hole);
    let out = export_sheet_solid(&solid, "al-soft", None, None).unwrap();
    let right = out.countersinks[0].sink;

    let mesh = solid.to_mesh(96);
    let corner = |i: &u32| {
        let at = |k: usize| f64::from(mesh.vertices[3 * *i as usize + k]);
        Point3::new(at(0), at(1), at(2))
    };
    let part: Vec<[Point3; 3]> = mesh
        .indices
        .chunks_exact(3)
        .map(|t| [corner(&t[0]), corner(&t[1]), corner(&t[2])])
        .collect();
    let ask = |sinks: &[Countersink]| {
        let pose = DrawingPose {
            origin: Point3::new(0.0, 0.0, 2.5),
            x: Vec3::x(),
            y: Vec3::y(),
        };
        check_dxf_folds_onto_solid(&out.dxf, &[], 5.0, pose, &part, FOLD_CHECK_TOL_MM, sinks)
    };
    assert_eq!(ask(&[right]).unwrap().countersinks.len(), 1);
    assert!(ask(&[]).unwrap_err().contains("sloped cut"));
    for wrong in [
        Countersink {
            at: right.at + Vec3::x(),
            ..right
        },
        Countersink {
            at: Point3::new(20.0, 15.0, 0.0),
            normal: Vec3::new(0.0, 0.0, -1.0),
            ..right
        },
        Countersink {
            width: right.width + 0.4,
            ..right
        },
        Countersink {
            angle: 82f64.to_radians(),
            ..right
        },
        Countersink { hole: 3.0, ..right },
    ] {
        assert!(ask(&[wrong]).is_err(), "{wrong:?}");
    }
    // One too many, in a place without any.
    let extra = Countersink {
        at: right.at + Vec3::x() * 20.0,
        ..right
    };
    assert!(ask(&[right, extra]).is_err());
}
