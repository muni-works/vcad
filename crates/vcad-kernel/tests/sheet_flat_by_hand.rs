//! Flat patterns against sizes worked out by hand, on both ways to a DXF: a
//! part authored as sheet metal and the same part as a plain solid. And DXFs
//! changed on purpose, which the last gate has to refuse.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
use vcad_kernel::sheet_fold::folded_sheet_solid;
use vcad_kernel::sheet_json::{evaluate_sheet_metal_chain, flatten_solid_to_sheet_metal};
use vcad_kernel::vcad_kernel_math::{Point2, Point3};
use vcad_kernel::vcad_kernel_sheet::{
    add_edge_flange, base_flange_polygon_with_holes, check_dxf_folds_onto_part,
    edge_flange::EdgeFlangeParams, BendDirection, BendRow, BendTable, DrawingPose, FlangePosition,
    SheetMetalModel, FOLD_CHECK_TOL_MM,
};
use vcad_kernel::Solid;

/// Thickness, inside radius, K-factor.
const SHEETS: [(f64, f64, f64); 7] = [
    // 5052 at the shop's values.
    (3.18, 3.18, 0.44),
    (4.75, 4.75, 0.43),
    (6.35, 6.35, 0.42),
    // Steel.
    (2.0, 2.0, 0.44),
    (3.0, 4.5, 0.42),
    (6.0, 9.0, 0.42),
    (8.0, 12.0, 0.42),
];

/// A flange: parent panel, edge, length, angle, direction.
type Flange = (usize, usize, f64, f64, &'static str);

struct Part {
    name: &'static str,
    base: Vec<[f64; 2]>,
    /// Square hole: centre and side.
    hole: ([f64; 2], f64),
    flanges: Vec<Flange>,
}

const WIDE: f64 = 120.0;
const DEEP: f64 = 70.0;

/// Edge 1 is the one at +X, 3 at -X, 0 at -Y; a flange's far edge is 2.
fn parts() -> Vec<Part> {
    let base = vec![[0.0, 0.0], [WIDE, 0.0], [WIDE, DEEP], [0.0, DEEP]];
    let hole = ([31.0, 22.0], 9.0);
    let part = |name, flanges| Part {
        name,
        base: base.clone(),
        hole,
        flanges,
    };
    vec![
        part("L", vec![(0, 1, 60.0, FRAC_PI_2, "Up")]),
        part("L, 45 degrees", vec![(0, 1, 60.0, FRAC_PI_4, "Down")]),
        part(
            "U",
            vec![
                (0, 1, 60.0, FRAC_PI_2, "Down"),
                (0, 3, 45.0, FRAC_PI_2, "Down"),
            ],
        ),
        part(
            "Z",
            vec![(0, 1, 60.0, FRAC_PI_2, "Up"), (1, 2, 40.0, FRAC_PI_2, "Up")],
        ),
        part(
            "hat",
            vec![
                (0, 1, 60.0, FRAC_PI_2, "Up"),
                (1, 2, 40.0, FRAC_PI_2, "Up"),
                (0, 3, 60.0, FRAC_PI_2, "Up"),
                (3, 2, 35.0, FRAC_PI_2, "Up"),
            ],
        ),
        // Nothing here is the same when mirrored. The corner between the two
        // flanges is cut out, as a shop wants it.
        Part {
            name: "uneven",
            base: vec![
                [0.0, 0.0],
                [WIDE - 9.0, 0.0],
                [WIDE - 9.0, 9.0],
                [WIDE, 9.0],
                [WIDE, DEEP],
                [20.0, DEEP],
                [0.0, 0.5 * DEEP],
            ],
            hole,
            flanges: vec![
                (0, 3, 60.0, FRAC_PI_2, "Up"),
                (1, 2, 40.0, FRAC_PI_4, "Down"),
                (0, 0, 50.0, FRAC_PI_2, "Down"),
            ],
        },
    ]
}

fn square([x, y]: [f64; 2], side: f64) -> [[f64; 2]; 4] {
    let h = 0.5 * side;
    [
        [x - h, y - h],
        [x - h, y + h],
        [x + h, y + h],
        [x + h, y - h],
    ]
}

fn chain(part: &Part, t: f64, r: f64, k: f64) -> String {
    let mut ops = vec![serde_json::json!({
        "type": "BaseFlangePolygon", "outline": part.base,
        "holes": [square(part.hole.0, part.hole.1)],
        "thickness": t, "material": "al-soft",
    })];
    for &(panel, edge, length, angle, direction) in &part.flanges {
        ops.push(serde_json::json!({
            "type": "EdgeFlange", "panelId": panel, "edgeIndex": edge, "length": length,
            "angle": angle, "radius": r, "direction": direction, "manualK": k,
        }));
    }
    serde_json::to_string(&ops).unwrap()
}

fn model(part: &Part, t: f64, r: f64, k: f64) -> SheetMetalModel {
    let points = |v: &[[f64; 2]]| {
        v.iter()
            .map(|p| Point2::new(p[0], p[1]))
            .collect::<Vec<_>>()
    };
    let mut m = base_flange_polygon_with_holes(
        points(&part.base),
        vec![points(&square(part.hole.0, part.hole.1))],
        t,
    )
    .unwrap();
    for &(panel, edge_index, length, angle, direction) in &part.flanges {
        let params = EdgeFlangeParams {
            panel,
            edge_index,
            length,
            angle,
            radius: r,
            direction: match direction {
                "Up" => BendDirection::Up,
                _ => BendDirection::Down,
            },
            position: FlangePosition::MaterialInside,
            material: "al-soft".into(),
            manual_k: Some(k),
        };
        add_edge_flange(&mut m, &BendTable::builtin(), params).unwrap();
    }
    m
}

fn mesh(m: &SheetMetalModel) -> (Vec<f64>, Vec<u32>) {
    let mesh = folded_sheet_solid(m, 32).unwrap().to_mesh(96);
    let positions = mesh.vertices.iter().map(|&x| f64::from(x)).collect();
    (positions, mesh.indices.clone())
}

fn polylines(dxf: &str) -> Vec<Vec<[f64; 2]>> {
    dxf.split("0\nLWPOLYLINE\n8\nCUT\n")
        .skip(1)
        .map(|s| {
            let l: Vec<&str> = s.lines().collect();
            let count: usize = l[1].parse().unwrap();
            (0..count)
                .map(|i| [l[5 + 4 * i].parse().unwrap(), l[7 + 4 * i].parse().unwrap()])
                .collect()
        })
        .collect()
}

fn size(p: &[[f64; 2]], k: usize) -> f64 {
    let of = |f: fn(f64, f64) -> f64, s| p.iter().map(|q| q[k]).fold(s, f);
    of(f64::max, f64::NEG_INFINITY) - of(f64::min, f64::INFINITY)
}

/// Length along X and depth along Y of the flat, by hand: the straight
/// lengths plus angle x (R + K t) for each bend.
fn by_hand(part: &Part, t: f64, r: f64, k: f64) -> [f64; 2] {
    let mut total = [WIDE, DEEP];
    for &(panel, edge, length, angle, _) in &part.flanges {
        let along_y = panel == 0 && edge == 0;
        total[usize::from(along_y)] += length + angle * (r + k * t);
    }
    total
}

#[test]
fn authored_brackets_have_the_size_worked_out_by_hand() {
    for (t, r, k) in SHEETS {
        for part in parts() {
            let what = format!("{} t {t} r {r}", part.name);
            let out: serde_json::Value =
                serde_json::from_str(&evaluate_sheet_metal_chain(&chain(&part, t, r, k))).unwrap();
            assert!(out["error"].is_null(), "{what}: {}", out["error"]);
            let off = out["flat_pattern"]["fold_check"]["max_off_mm"]
                .as_f64()
                .unwrap();
            assert!(off < 0.05, "{what}: {off} off");
            let cuts = polylines(out["dxf"].as_str().unwrap());
            let hand = by_hand(&part, t, r, k);
            for axis in 0..2 {
                let is = size(&cuts[0], axis);
                assert!(
                    (is - hand[axis]).abs() < 0.01,
                    "{what}: {is}, by hand {}",
                    hand[axis]
                );
            }
            // The drawing starts at the base's corner, so the hole stays put.
            assert_eq!(cuts.len(), 2, "{what}");
            for corner in square(part.hole.0, part.hole.1) {
                assert!(
                    cuts[1]
                        .iter()
                        .any(|p| (p[0] - corner[0]).hypot(p[1] - corner[1]) < 0.01),
                    "{what}: no hole corner at {corner:?}"
                );
            }
        }
    }
}

#[test]
fn solid_brackets_have_the_size_worked_out_by_hand() {
    for (t, r, k) in SHEETS {
        for part in parts() {
            let what = format!("{} t {t} r {r}", part.name);
            let (positions, indices) = mesh(&model(&part, t, r, k));
            let request = serde_json::json!({
                "positions": positions, "indices": indices, "manualK": k,
            });
            let out: serde_json::Value =
                serde_json::from_str(&flatten_solid_to_sheet_metal(&request.to_string())).unwrap();
            assert!(out["error"].is_null(), "{what}: {}", out["error"]);
            let cuts = polylines(out["dxf"].as_str().unwrap());
            // The drawing may be turned, so compare the two sizes sorted.
            let mut is = [size(&cuts[0], 0), size(&cuts[0], 1)];
            let mut hand = by_hand(&part, t, r, k);
            is.sort_by(f64::total_cmp);
            hand.sort_by(f64::total_cmp);
            for i in 0..2 {
                // The solid's bends read 0.02 mm off their radius.
                assert!((is[i] - hand[i]).abs() < 0.05, "{what}: {is:?}, {hand:?}");
            }
        }
    }
}

struct Case {
    dxf: String,
    bends: Vec<BendRow>,
    thickness: f64,
    pose: DrawingPose,
    part: Vec<[Point3; 3]>,
}

impl Case {
    fn uneven() -> Self {
        let (t, r, k) = (3.0, 4.5, 0.42);
        let part = &parts()[5];
        let out: serde_json::Value =
            serde_json::from_str(&evaluate_sheet_metal_chain(&chain(part, t, r, k))).unwrap();
        let m = model(part, t, r, k);
        let (p, i) = mesh(&m);
        let at = |i: u32| {
            let i = 3 * i as usize;
            Point3::new(p[i], p[i + 1], p[i + 2])
        };
        let root = m.panels[0].frame_bent;
        Case {
            dxf: out["dxf"].as_str().unwrap().into(),
            bends: m
                .bends
                .iter()
                .map(|b| BendRow {
                    angle: b.angle,
                    radius: b.radius,
                    k_factor: b.k_factor,
                })
                .collect(),
            thickness: t,
            pose: DrawingPose {
                origin: root.origin,
                x: root.x_dir,
                y: root.y_dir,
            },
            part: i
                .chunks_exact(3)
                .map(|c| [at(c[0]), at(c[1]), at(c[2])])
                .collect(),
        }
    }

    fn check(&self) -> Result<f64, String> {
        check_dxf_folds_onto_part(
            &self.dxf,
            &self.bends,
            self.thickness,
            self.pose,
            &self.part,
            FOLD_CHECK_TOL_MM,
        )
    }

    /// Rewrite the numbers of the entities: `f(entity, code, value)`.
    fn redraw(&mut self, f: impl Fn(usize, &str, f64) -> f64) {
        let start = self.dxf.find("ENTITIES").unwrap();
        let (head, body) = self.dxf.split_at(start + "ENTITIES\n".len());
        let lines: Vec<&str> = body.lines().collect();
        let mut out = head.to_string();
        let mut entity = 0;
        for pair in lines.chunks(2) {
            let value = match pair[0] {
                "0" => {
                    entity += 1;
                    pair[1].to_string()
                }
                "10" | "11" | "20" | "21" => {
                    format!("{:.6}", f(entity - 1, pair[0], pair[1].parse().unwrap()))
                }
                _ => pair[1].to_string(),
            };
            out.push_str(&format!("{}\n{value}\n", pair[0]));
        }
        self.dxf = out;
    }

    fn swap_labels(&mut self) {
        self.dxf = self
            .dxf
            .replace("8\nBEND_UP", "8\nBEND_X")
            .replace("8\nBEND_DOWN", "8\nBEND_UP")
            .replace("8\nBEND_X", "8\nBEND_DOWN");
    }
}

#[test]
fn the_gate_accepts_the_drawing_from_either_side_of_the_sheet() {
    let mut case = Case::uneven();
    case.check().unwrap();

    // Seen from the other side: mirrored in X, and every bend goes the other
    // way for the viewer.
    let mirror = |_: usize, code: &str, v: f64| if code.starts_with('1') { -v } else { v };
    case.redraw(mirror);
    case.swap_labels();
    case.pose.x = -case.pose.x;
    case.check().unwrap();

    // Only the labels, or only the outline, is the wrong part.
    case.swap_labels();
    assert!(case.check().is_err(), "mirrored outline, old labels");
    case.redraw(mirror);
    case.pose.x = -case.pose.x;
    case.check().unwrap();
    case.swap_labels();
    assert!(case.check().is_err(), "old outline, swapped labels");
}

#[test]
fn the_gate_refuses_a_changed_drawing() {
    // Entities: 0 outline, 1 hole, 2..5 bend lines.
    type Change = fn(&mut Case);
    let changes: [(&str, Change); 10] = [
        ("a hairline slit beside a bend", |c| {
            // From the middle of the outline's first edge, 20 mm inward.
            let from = c.dxf.find("8\nCUT").unwrap();
            let mut l: Vec<String> = c.dxf[from..].lines().map(String::from).collect();
            let at = |i: usize| -> [f64; 2] {
                [l[7 + 4 * i].parse().unwrap(), l[9 + 4 * i].parse().unwrap()]
            };
            let (a, b) = (at(0), at(1));
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let d = dx.hypot(dy);
            let (u, n) = ([dx / d, dy / d], [-dy / d, dx / d]);
            let slit = [(0.0, 0.0), (0.0, 20.0), (0.02, 20.0), (0.02, 0.0)].map(|(s, h)| {
                let s = s + 0.5 * d;
                [a[0] + u[0] * s + n[0] * h, a[1] + u[1] * s + n[1] * h]
            });
            let count: usize = l[3].parse().unwrap();
            l[3] = (count + 4).to_string();
            let new = slit.iter().flat_map(|p| {
                [
                    "10".into(),
                    format!("{:.6}", p[0]),
                    "20".into(),
                    format!("{:.6}", p[1]),
                ]
            });
            l.splice(10..10, new.collect::<Vec<_>>());
            c.dxf.truncate(from);
            c.dxf.push_str(&(l.join("\n") + "\n"));
        }),
        ("one label swapped", |c| {
            let last = c.dxf.rfind("BEND_").unwrap();
            let (a, b) = c.dxf.split_at(last);
            let other = if b.starts_with("BEND_UP") {
                b.replacen("BEND_UP", "BEND_DOWN", 1)
            } else {
                b.replacen("BEND_DOWN", "BEND_UP", 1)
            };
            c.dxf = format!("{a}{other}");
        }),
        ("a bend line moved 0.5 mm", |c| {
            c.redraw(|e, code, v| {
                if e == 2 && code.starts_with('1') {
                    v + 0.5
                } else {
                    v
                }
            })
        }),
        ("the hole moved 0.5 mm", |c| {
            c.redraw(|e, code, v| if e == 1 && code == "20" { v + 0.5 } else { v })
        }),
        ("the hole is missing", |c| {
            let from = c.dxf.rfind("0\nLWPOLYLINE").unwrap();
            let to = from + c.dxf[from..].find("0\nLINE").unwrap();
            c.dxf.replace_range(from..to, "");
        }),
        ("the outline drawn 1 % larger", |c| {
            c.redraw(|_, _, v| v * 1.01)
        }),
        ("another K-factor in the table", |c| {
            for b in &mut c.bends {
                b.k_factor += 0.1;
            }
        }),
        ("another radius in the table", |c| c.bends[0].radius += 1.0),
        ("another angle in the table", |c| c.bends[1].angle += 0.05),
        ("a bend line is missing", |c| {
            let from = c.dxf.rfind("0\nLINE").unwrap();
            let to = from + c.dxf[from..].find("0\nENDSEC").unwrap();
            c.dxf.replace_range(from..to, "");
        }),
    ];
    for (what, change) in changes {
        let mut case = Case::uneven();
        change(&mut case);
        let why = case.check().expect_err(what);
        println!("{what}: {why}");
    }
}

#[test]
fn a_jog_is_an_error() {
    let out = evaluate_sheet_metal_chain(
        r#"[{"type":"BaseFlangeRect","width":100,"depth":50,"thickness":1.0,"material":"al-soft"},
            {"type":"Jog","panelId":0,"edgeIndex":0,"offset":5,"length":20,"direction":"Up"}]"#,
    );
    let out: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(out["error"].as_str().unwrap().contains("jogs are refused"));
    assert_eq!(out["dxf"], "");
}

fn block(lo: [f64; 3], hi: [f64; 3]) -> Solid {
    Solid::cube(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]).translate(lo[0], lo[1], lo[2])
}

/// Flattens a solid; the flat's size, or why there is none.
fn flatten(solid: &Solid) -> Result<[f64; 2], String> {
    let mesh = solid.to_mesh(64);
    let positions: Vec<f64> = mesh.vertices.iter().map(|&x| f64::from(x)).collect();
    let request = serde_json::json!({
        "positions": positions, "indices": mesh.indices, "manualK": 0.44,
    });
    let out: serde_json::Value =
        serde_json::from_str(&flatten_solid_to_sheet_metal(&request.to_string())).unwrap();
    match out["error"].as_str() {
        Some(why) => {
            assert_eq!(out["dxf"], "", "no DXF beside an error");
            Err(why.into())
        }
        None => {
            let cuts = polylines(out["dxf"].as_str().unwrap());
            Ok([size(&cuts[0], 0), size(&cuts[0], 1)])
        }
    }
}

#[test]
fn solids_with_no_right_flat_are_refused() {
    // A plain L of 4 mm sheet, inside radius 4, legs 60 and 40, 50 wide, with
    // the flange's thickness and width beside the bend to choose.
    let round = |r: f64| Solid::cylinder(r, 60.0, 64).translate(8.0, 8.0, -5.0);
    let bend = |lo: f64, hi: f64| {
        round(8.0)
            .difference(&round(4.0))
            .intersection(&block([0.0, 0.0, lo], [8.0, 8.0, hi]))
    };
    let base = block([8.0, 0.0, 0.0], [60.0, 4.0, 50.0]);
    let flange = |thick: f64| block([0.0, 8.0, 0.0], [thick, 40.0, 50.0]);
    let l = |thick: f64| base.union(&flange(thick)).union(&bend(0.0, 50.0));

    // By hand: 52 + 32 + 90 degrees x (4 + 0.44 x 4).
    let mut is = flatten(&l(4.0)).unwrap();
    is.sort_by(f64::total_cmp);
    assert!((is[0] - 50.0).abs() < 0.01, "{is:?}");
    assert!((is[1] - 93.048).abs() < 0.01, "{is:?}");

    let why = flatten(&l(5.0)).expect_err("flange thicker than the base");
    println!("unequal thickness: {why}");

    let drill = Solid::cylinder(3.0, 20.0, 48)
        .rotate(0.0, 90.0, 0.0)
        .translate(-5.0, 6.0, 25.0);
    let why = flatten(&l(4.0).difference(&drill)).expect_err("hole in the bend");
    println!("hole in the bend: {why}");

    // The bend is 12 wide in the middle. Beside it and two notches the flange
    // runs on 3 mm past the bend line.
    let past = block([8.0, 0.0, 19.0], [60.0, 4.0, 31.0])
        .union(&block([14.0, 0.0, 0.0], [60.0, 4.0, 50.0]))
        .union(&bend(19.0, 31.0))
        .union(&block([0.0, 7.9, 19.0], [4.0, 14.0, 31.0]))
        .union(&block([0.0, 10.0, 0.0], [4.0, 40.0, 50.0]))
        .union(&block([0.0, 5.0, 0.0], [4.0, 14.0, 17.5]))
        .union(&block([0.0, 5.0, 32.5], [4.0, 14.0, 50.0]));
    // There the flat keeps its size, with a gap between flange and base.
    let mut is = flatten(&past).unwrap();
    is.sort_by(f64::total_cmp);
    assert!((is[1] - 93.048).abs() < 0.01, "{is:?}");
}

#[test]
fn a_hem_is_an_error() {
    let out = evaluate_sheet_metal_chain(
        r#"[{"type":"BaseFlangeRect","width":100,"depth":50,"thickness":1.0,"material":"al-soft"},
            {"type":"Hem","panelId":0,"edgeIndex":0,"kind":"Closed","length":8,"direction":"Up"}]"#,
    );
    let out: serde_json::Value = serde_json::from_str(&out).unwrap();
    let why = out["error"].as_str().unwrap();
    assert!(why.contains("hems can't be checked yet"), "{why}");
    assert_eq!(out["dxf"], "");
}

/// Centres of the round holes in a DXF.
fn hole_centres(dxf: &str) -> Vec<[f64; 2]> {
    dxf.split("0\nCIRCLE\n8\nCUT\n")
        .skip(1)
        .map(|s| {
            let l: Vec<&str> = s.lines().collect();
            [l[1].parse().unwrap(), l[3].parse().unwrap()]
        })
        .collect()
}

/// Plates with one or two folded ends and round holes in every flange, by
/// hand: length of the flat, and how far every flange hole is from the one in
/// the base.
#[test]
fn holes_in_flanges_land_where_worked_out_by_hand() {
    // Thickness, inside radius, K-factor, fold directions of the two ends.
    let plates: [(f64, f64, f64, &[&'static str]); 5] = [
        (4.0, 4.0, 0.435, &["Up", "Up"]),
        (3.0, 4.5, 0.42, &["Down", "Down"]),
        (2.0, 2.0, 0.44, &["Down", "Down"]),
        (4.5, 6.75, 0.42, &["Down", "Down"]),
        (8.0, 12.0, 0.42, &["Up"]),
    ];
    const FLANGE: f64 = 45.0;
    // The base hole, and each flange hole: from the bend, and along it.
    let base_hole = [31.0, 22.0];
    let flange_holes = [(18.0, 20.0), (26.0, 47.0)];
    for (t, r, k, folds) in plates {
        let what = format!("t {t} r {r}, {folds:?}");
        let mut part = parts().swap_remove(0);
        part.flanges = folds
            .iter()
            .zip([1, 3])
            .map(|(&d, edge)| (0, edge, FLANGE, FRAC_PI_2, d))
            .collect();
        let mut solid = folded_sheet_solid(&model(&part, t, r, k), 32).unwrap();
        let reach = r + 0.5 * t;
        for (i, &fold) in folds.iter().enumerate() {
            let (d, y) = flange_holes[i];
            let x = [WIDE + reach, -reach][i];
            // "Up" folds the base's flange to -Z.
            let z = (reach + d) * if fold == "Up" { -1.0 } else { 1.0 };
            let drill = Solid::cylinder(3.0, 2.0 * t, 48)
                .rotate(0.0, 90.0, 0.0)
                .translate(x - t, y, z);
            solid = solid.difference(&drill);
        }
        let mesh = solid.to_mesh(96);
        let positions: Vec<f64> = mesh.vertices.iter().map(|&x| f64::from(x)).collect();
        let request = serde_json::json!({
            "positions": positions, "indices": mesh.indices, "manualK": k,
        });
        let out: serde_json::Value =
            serde_json::from_str(&flatten_solid_to_sheet_metal(&request.to_string())).unwrap();
        assert!(out["error"].is_null(), "{what}: {}", out["error"]);
        let cuts = polylines(out["dxf"].as_str().unwrap());
        let allowance = FRAC_PI_2 * (r + k * t);
        let long = WIDE + folds.len() as f64 * (FLANGE + allowance);
        let is = size(&cuts[0], 0).max(size(&cuts[0], 1));
        assert!((is - long).abs() < 0.05, "{what}: {is}, by hand {long}");

        let mut holes = hole_centres(out["dxf"].as_str().unwrap());
        assert_eq!(holes.len(), folds.len(), "{what}");
        // The base's own hole is square.
        assert_eq!((cuts.len(), cuts[1].len()), (2, 4), "{what}");
        holes.push([0, 1].map(|k| 0.25 * cuts[1].iter().map(|p| p[k]).sum::<f64>()));
        let apart = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
        for i in 0..folds.len() {
            let (d, y) = flange_holes[i];
            let to_edge = [WIDE - base_hole[0], base_hole[0]][i];
            let hand = (to_edge + allowance + d).hypot(y - base_hole[1]);
            assert!(
                holes
                    .iter()
                    .any(|&a| holes.iter().any(|&b| (apart(a, b) - hand).abs() < 0.05)),
                "{what}: no two holes are {hand} apart: {holes:?}"
            );
        }
    }
}

/// A part whose solid has corners up to 0.02 mm beside a bend's tangent line.
/// They put the line askew, and the flat came out with a slit along the bend.
#[test]
fn a_flat_has_no_hairline_slit_beside_the_bend() {
    let (t, r, k) = (2.0, 2.0, 0.44);
    let part = Part {
        name: "slit",
        base: vec![
            [0.0, 0.0],
            [80.0, 0.0],
            [80.0, 35.0],
            [55.0, 60.0],
            [0.0, 60.0],
        ],
        hole: ([16.0, 16.0], 9.0),
        flanges: vec![
            (0, 0, 30.0, FRAC_PI_2, "Up"),
            (1, 2, 15.0, FRAC_PI_2, "Up"),
            (0, 3, 20.0, FRAC_PI_2, "Down"),
        ],
    };
    // Through STEP, and with corners closer than 0.05 mm joined.
    let step = folded_sheet_solid(&model(&part, t, r, k), 32)
        .unwrap()
        .to_step_buffer()
        .unwrap();
    let mesh = Solid::from_step_buffer(&step).unwrap().to_mesh(32);
    let mut corners: Vec<[f64; 3]> = Vec::new();
    let mut known = std::collections::BTreeMap::new();
    let of: Vec<usize> = mesh
        .vertices
        .chunks(3)
        .map(|p| {
            let key = [p[0], p[1], p[2]].map(|x| (f64::from(x) * 20.0).round() as i64);
            *known.entry(key).or_insert_with(|| {
                corners.push([p[0], p[1], p[2]].map(f64::from));
                corners.len() - 1
            })
        })
        .collect();
    let indices: Vec<usize> = mesh
        .indices
        .chunks(3)
        .map(|c| [of[c[0] as usize], of[c[1] as usize], of[c[2] as usize]])
        .filter(|c| c[0] != c[1] && c[1] != c[2] && c[2] != c[0])
        .flatten()
        .collect();
    let request = serde_json::json!({
        "positions": corners.concat(), "indices": indices, "manualK": k,
    });
    let out: serde_json::Value =
        serde_json::from_str(&flatten_solid_to_sheet_metal(&request.to_string())).unwrap();
    assert!(out["error"].is_null(), "{}", out["error"]);
    // Five corners of the base, less two on the bends, and the flanges'.
    let cuts = polylines(out["dxf"].as_str().unwrap());
    assert!(cuts[0].len() <= 10, "{:?}", cuts[0]);
}

#[test]
fn bends_meeting_in_a_point_say_what_to_do() {
    let mut part = parts().swap_remove(0);
    part.base[3][0] = 20.0;
    part.flanges = vec![
        (0, 1, 40.0, FRAC_PI_2, "Up"),
        (0, 0, 40.0, FRAC_PI_2, "Down"),
    ];
    let solid = folded_sheet_solid(&model(&part, 3.0, 4.5, 0.42), 32).unwrap();
    let why = flatten(&solid).expect_err("two bends in one point");
    assert!(why.contains("add a cut-out in the corner"), "{why}");
    assert!(why.contains("draw the part as sheet metal"), "{why}");
}
