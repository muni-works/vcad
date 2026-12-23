//! A round shape scaled by different amounts in different directions is an
//! error on that part, never a wrong shape; everything the kernel gets right
//! under a scale stays allowed. The plain functions the benchmark graders
//! call must not change.

use std::f64::consts::PI;

use vcad_eval::incremental::IncrementalCache;
use vcad_eval::{checked, EvalOptions, EvaluatedMesh, EvaluatedScene};
use vcad_ir::{CsgOp, Document, Instance, Node, NodeId, PartDef, SceneEntry, Transform3D, Vec3};

/// Builds a document node by node.
#[derive(Default)]
struct Doc(Document);

impl Doc {
    fn add(&mut self, op: CsgOp) -> NodeId {
        let id = self.0.nodes.len() as NodeId + 1;
        self.0.nodes.insert(id, Node { id, name: None, op });
        id
    }
    fn named(&mut self, name: &str, op: CsgOp) -> NodeId {
        let id = self.add(op);
        self.0.nodes.get_mut(&id).unwrap().name = Some(name.into());
        id
    }
    fn scale(&mut self, child: NodeId, x: f64, y: f64, z: f64) -> NodeId {
        let factor = Vec3::new(x, y, z);
        self.add(CsgOp::Scale { child, factor })
    }
    fn rotate(&mut self, child: NodeId, x: f64, y: f64, z: f64) -> NodeId {
        let angles = Vec3::new(x, y, z);
        self.add(CsgOp::Rotate { child, angles })
    }
    fn shift(&mut self, child: NodeId, x: f64, y: f64, z: f64) -> NodeId {
        let offset = Vec3::new(x, y, z);
        self.add(CsgOp::Translate { child, offset })
    }
    fn root(&mut self, root: NodeId) -> &mut Self {
        self.0.roots.push(SceneEntry {
            root,
            material: "default".into(),
            visible: None,
        });
        self
    }
}

fn ball(radius: f64) -> CsgOp {
    CsgOp::Sphere {
        radius,
        segments: 64,
    }
}
fn rod(radius: f64, height: f64) -> CsgOp {
    CsgOp::Cylinder {
        radius,
        height,
        segments: 64,
    }
}
fn cone() -> CsgOp {
    CsgOp::Cone {
        radius_bottom: 10.0,
        radius_top: 4.0,
        height: 20.0,
        segments: 64,
    }
}
fn ring() -> CsgOp {
    CsgOp::Torus {
        major_radius: 20.0,
        minor_radius: 5.0,
        segments: 64,
    }
}
fn block(x: f64, y: f64, z: f64) -> CsgOp {
    CsgOp::Cube {
        size: Vec3::new(x, y, z),
    }
}

fn opts() -> EvalOptions {
    EvalOptions {
        skip_clash_detection: true,
        mesh_segments: 128,
        ..Default::default()
    }
}
fn eval(d: &Doc) -> EvaluatedScene {
    checked::evaluate_document(&d.0, &opts()).unwrap()
}

/// One root made by `build`, evaluated by the checked function.
fn one(build: impl Fn(&mut Doc) -> NodeId) -> (Doc, EvaluatedScene) {
    let mut d = Doc::default();
    let r = build(&mut d);
    d.root(r);
    let s = eval(&d);
    (d, s)
}

fn volume(m: &EvaluatedMesh) -> f64 {
    let p = |i: u32| {
        let i = i as usize * 3;
        [0, 1, 2].map(|k| f64::from(m.positions[i + k]))
    };
    m.indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[a, b, c]| {
            let (a, b, c) = (p(a), p(b), p(c));
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

#[track_caller]
fn refused(what: &str, face: &str, build: impl Fn(&mut Doc) -> NodeId) {
    let (d, s) = one(build);
    assert_eq!(s.failures.len(), 1, "{what}: {:?}", s.failures);
    let why = &s.failures[0].error;
    assert!(why.contains("can't be scaled like this"), "{what}: {why}");
    assert!(why.contains(face), "{what}: {why}");
    assert!(why.contains("same amount in every direction"), "{why}");
    assert!(s.parts[0].mesh.indices.is_empty(), "{what}: has a mesh");
    assert!(s.parts[0].solid.is_none(), "{what}: has a solid");
    let step = checked::evaluate_root_solids(&d.0).map(|_| ()).unwrap_err();
    assert!(step.to_string().contains(face), "{what}: {step}");
    assert!(checked::refuse_uneven_scale(&d.0, &s).is_err(), "{what}");

    // What the graders call: no failure, and the part is still there.
    let plain = vcad_eval::evaluate_document(&d.0, &opts()).unwrap();
    assert!(plain.failures.is_empty(), "{what}: {:?}", plain.failures);
    assert!(!plain.parts[0].mesh.indices.is_empty(), "{what}");
    assert!(vcad_eval::evaluate_root_solids(&d.0).is_ok(), "{what}");
}

/// Allowed, with the right volume, and every mesh point `on` the true shape
/// (`on` returns the distance from it in mm).
#[track_caller]
fn allowed(
    what: &str,
    want: f64,
    on: impl Fn([f64; 3]) -> f64,
    build: impl Fn(&mut Doc) -> NodeId,
) {
    let (d, s) = one(build);
    assert!(s.failures.is_empty(), "{what}: {:?}", s.failures);
    assert!(checked::evaluate_root_solids(&d.0).is_ok(), "{what}");
    let m = &s.parts[0].mesh;
    let v = volume(m);
    assert!((v - want).abs() < 0.002 * want, "{what}: {v} != {want}");
    let off = (m.positions.as_chunks::<3>().0.iter())
        .map(|p| on(p.map(f64::from)))
        .fold(0.0, f64::max);
    assert!(off < 1e-3, "{what}: {off} mm off the true shape");
}

/// Distance of a point known to be on the skin of an upright rod from it.
fn off_rod(r: f64, h: f64) -> impl Fn([f64; 3]) -> f64 {
    move |[x, y, z]| {
        let rho = x.hypot(y);
        let cap = z.abs().min((z - h).abs()) + (rho - r).max(0.0);
        cap.min((rho - r).abs() + (-z).max(z - h).max(0.0))
    }
}

#[test]
fn round_shapes_scaled_unevenly_are_refused() {
    for (x, y, z) in [(2.0, 1.0, 1.0), (1.0, 2.0, 1.0), (1.0, 1.0, 2.0)] {
        let f = format!("{x},{y},{z}");
        for (name, face, op) in [
            ("ball", "ball-shaped", ball(10.0)),
            ("cone", "conical", cone()),
            ("ring", "ring-shaped", ring()),
        ] {
            refused(&format!("{name} {f}"), face, |d| {
                let c = d.add(op.clone());
                d.scale(c, x, y, z)
            });
        }
    }
    refused("rod across its axis", "cylindrical", |d| {
        let c = d.add(rod(10.0, 20.0));
        d.scale(c, 2.0, 1.0, 1.0)
    });
    refused("mirrored and uneven", "ball-shaped", |d| {
        let c = d.add(ball(10.0));
        d.scale(c, -1.0, 1.0, 2.0)
    });
    refused("rounded block", "", |d| {
        let c = d.add(block(30.0, 20.0, 10.0));
        let r = d.add(CsgOp::Fillet {
            child: c,
            radius: 2.0,
        });
        d.scale(r, 1.0, 1.0, 2.0)
    });
}

#[test]
fn what_counts_is_the_combined_transform_of_each_face() {
    refused("scale inside translate and rotate", "ball-shaped", |d| {
        let c = d.add(ball(10.0));
        let s = d.scale(c, 1.0, 1.0, 2.0);
        let r = d.rotate(s, 30.0, 0.0, 10.0);
        d.shift(r, 5.0, 6.0, 7.0)
    });
    refused("scale around a group", "cylindrical", |d| {
        let (a, b) = (d.add(block(30.0, 30.0, 10.0)), d.add(rod(5.0, 30.0)));
        let g = d.add(CsgOp::Union { left: a, right: b });
        d.scale(g, 2.0, 1.0, 1.0)
    });
    // The scale runs along neither the rod nor across it: a shear.
    refused("rod at 45 degrees", "cylindrical", |d| {
        let c = d.add(rod(10.0, 20.0));
        let r = d.rotate(c, 45.0, 0.0, 0.0);
        d.scale(r, 1.0, 1.0, 2.0)
    });
    // Neither scale is wrong for a rod along z, but the turn between them is.
    refused("rotation between two scales", "cylindrical", |d| {
        let c = d.add(rod(10.0, 20.0));
        let s = d.scale(c, 1.0, 1.0, 2.0);
        let r = d.rotate(s, 90.0, 0.0, 0.0);
        d.scale(r, 1.0, 1.0, 0.5)
    });
    // The wall of a stretched rod is right, its rounded rim is not.
    refused("rod with a rounded rim", "ring-shaped", |d| {
        let c = d.add(rod(10.0, 20.0));
        let r = d.add(CsgOp::Fillet {
            child: c,
            radius: 2.0,
        });
        d.scale(r, 1.0, 1.0, 2.0)
    });
    // Cancels out, but the cut in between was made on the wrong shape.
    refused("a cut between two scales", "ball-shaped", |d| {
        let (a, b) = (d.add(ball(10.0)), d.add(block(5.0, 5.0, 5.0)));
        let s = d.scale(a, 2.0, 1.0, 1.0);
        let c = d.add(CsgOp::Difference { left: s, right: b });
        d.scale(c, 0.5, 1.0, 1.0)
    });
    // Nothing of the ball is left in the part; it is refused all the same.
    refused("cut away completely", "ball-shaped", |d| {
        let (a, b) = (d.add(block(30.0, 30.0, 30.0)), d.add(ball(3.0)));
        let s = d.scale(b, 2.0, 1.0, 1.0);
        let far = d.shift(s, 100.0, 0.0, 0.0);
        d.add(CsgOp::Difference {
            left: a,
            right: far,
        })
    });
}

#[test]
fn right_shapes_stay_allowed() {
    let off_ball = |r: f64| move |[x, y, z]: [f64; 3]| (x.hypot(y).hypot(z) - r).abs();
    let ball_v = |r: f64| 4.0 / 3.0 * PI * r.powi(3);
    allowed("even", ball_v(20.0), off_ball(20.0), |d| {
        let c = d.add(ball(10.0));
        d.scale(c, 2.0, 2.0, 2.0)
    });
    allowed("scales that cancel", ball_v(10.0), off_ball(10.0), |d| {
        let c = d.add(ball(10.0));
        let s = d.scale(c, 4.0, 1.0, 1.0);
        d.scale(s, 0.25, 1.0, 1.0)
    });
    allowed("rounding noise", ball_v(100.0), off_ball(100.0), |d| {
        let c = d.add(ball(100.0));
        d.scale(c, 1.0, 1.0, 1.000_000_1)
    });
    let rod_v = |r: f64, h: f64| PI * r * r * h;
    allowed("rod, longer", rod_v(10.0, 40.0), off_rod(10.0, 40.0), |d| {
        let c = d.add(rod(10.0, 20.0));
        d.scale(c, 1.0, 1.0, 2.0)
    });
    allowed(
        "rod, thicker",
        rod_v(20.0, 20.0),
        off_rod(20.0, 20.0),
        |d| {
            let c = d.add(rod(10.0, 20.0));
            d.scale(c, 2.0, 2.0, 1.0)
        },
    );
    // Lying along y when it is stretched along y.
    let lying = |[x, y, z]: [f64; 3]| off_rod(10.0, 40.0)([x, z, -y]);
    allowed("turned rod, longer", rod_v(10.0, 40.0), lying, |d| {
        let c = d.add(rod(10.0, 20.0));
        let r = d.rotate(c, 90.0, 0.0, 0.0);
        d.scale(r, 1.0, 2.0, 1.0)
    });
    // Flat sides, even sheared.
    allowed(
        "sheared block",
        6000.0 * 2.0,
        |_| 0.0,
        |d| {
            let c = d.add(block(30.0, 20.0, 10.0));
            let r = d.rotate(c, 20.0, 30.0, 40.0);
            d.scale(r, 2.0, 0.5, 2.0)
        },
    );
}

/// Rounding in a deep chain of rotations and even scales, on a part 2 m
/// across, stays far below the limit.
#[test]
fn a_big_part_in_nested_even_scales_is_not_refused() {
    let shapes = [
        ("ball", ball(1.0)),
        ("rod", rod(1.0, 2.0)),
        (
            "cone",
            CsgOp::Cone {
                radius_bottom: 1.0,
                radius_top: 0.3,
                height: 2.0,
                segments: 64,
            },
        ),
        (
            "ring",
            CsgOp::Torus {
                major_radius: 0.8,
                minor_radius: 0.2,
                segments: 64,
            },
        ),
    ];
    for (name, op) in shapes {
        for turn in 0..12 {
            let a = f64::from(turn) * 29.7;
            let (d, s) = one(|d| {
                let mut c = d.add(op.clone());
                // 0.1, 25.4 and their inverses have no exact binary value.
                for f in [25.4, 0.1, 1.0 / 25.4, 7.3, 1000.0 / 7.3, 0.1, 100.0] {
                    c = d.rotate(c, a, 1.7 * a, -0.6 * a);
                    c = d.scale(c, f, f, f);
                    c = d.shift(c, 0.1 * f, -3.3, a);
                }
                c
            });
            assert!(s.failures.is_empty(), "{name} at {a}: {:?}", s.failures);
            let solid = checked::evaluate_root_solids(&d.0).unwrap();
            let solid = solid[0].solid.as_ref().unwrap();
            let (lo, hi) = solid.bounding_box();
            assert!(hi[0] - lo[0] > 900.0, "{name}: {lo:?} {hi:?}");
        }
    }
}

/// Mirroring is not an uneven scale and must not get this error, alone or
/// with an allowed stretch.
#[test]
fn a_mirrored_round_shape_is_not_refused() {
    for z in [1.0, 2.0] {
        let (_, s) = one(|d| {
            let c = d.add(rod(10.0, 20.0));
            d.scale(c, -1.0, 1.0, z)
        });
        assert!(s.failures.is_empty(), "{:?}", s.failures);
        assert!(!s.parts[0].mesh.indices.is_empty());
    }
}

/// A mirrored round shape has the right shape, right way out.
#[test]
fn a_mirrored_round_shape_is_right() {
    let v = 4.0 / 3.0 * PI * 1000.0;
    let on = |[x, y, z]: [f64; 3]| (x.hypot(y).hypot(z) - 10.0).abs();
    allowed("mirrored ball", v, on, |d| {
        let c = d.add(ball(10.0));
        d.scale(c, -1.0, 1.0, 1.0)
    });
    let v = PI * 100.0 * 40.0;
    allowed("mirrored, longer rod", v, off_rod(10.0, 40.0), |d| {
        let c = d.add(rod(10.0, 20.0));
        d.scale(c, -1.0, 1.0, 2.0)
    });
}

/// A cut through a mirrored round shape removes what it should.
#[test]
fn a_cut_after_a_mirror_is_right() {
    allowed(
        "half a mirrored rod",
        PI * 50.0 * 20.0,
        |_| 0.0,
        |d| {
            let c = d.add(rod(10.0, 20.0));
            let s = d.scale(c, -1.0, 1.0, 1.0);
            let b = d.add(block(50.0, 50.0, 100.0));
            let b = d.shift(b, 0.0, -25.0, -20.0);
            d.add(CsgOp::Difference { left: s, right: b })
        },
    );
}

/// A cut after an allowed stretch meets the round face where it is.
#[test]
fn a_cut_after_an_allowed_scale_is_right() {
    for (what, xy, z, h) in [("longer", 1.0, 2.0, 40.0), ("thicker", 2.0, 1.0, 20.0)] {
        // Half of the rod: a flat cut through its axis.
        allowed(
            what,
            PI * 50.0 * xy * xy * h,
            |_| 0.0,
            |d| {
                let c = d.add(rod(10.0, 20.0));
                let s = d.scale(c, xy, xy, z);
                let b = d.add(block(50.0, 50.0, 100.0));
                let b = d.shift(b, 0.0, -25.0, -20.0);
                d.add(CsgOp::Difference { left: s, right: b })
            },
        );
    }
}

#[test]
fn an_imported_mesh_scales_freely() {
    let (_, s) = one(|d| {
        let c = d.add(ball(10.0));
        let m = {
            let mut t = Doc::default();
            t.0.nodes = d.0.nodes.clone();
            t.root(c);
            eval(&t).parts[0].mesh.clone()
        };
        let c = d.add(CsgOp::ImportedMesh {
            positions: m.positions.iter().map(|v| f64::from(*v)).collect(),
            indices: m.indices,
            normals: None,
            source: None,
        });
        d.scale(c, 3.0, 1.0, 1.0)
    });
    assert!(s.failures.is_empty(), "{:?}", s.failures);
    let (v, want) = (volume(&s.parts[0].mesh), 4000.0 * PI);
    assert!((v - want).abs() < 0.002 * want, "{v} != {want}");
}

#[test]
fn an_imported_step_ball_is_refused() {
    let dir = std::env::temp_dir().join(format!("vcad-uneven-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ball.step");
    vcad_kernel::Solid::sphere(10.0, 32).to_step(&path).unwrap();
    for (z, bad) in [(1.0, 0), (2.0, 1)] {
        let (_, s) = one(|d| {
            let c = d.add(CsgOp::StepImport {
                path: path.to_string_lossy().into_owned(),
                solid_index: None,
            });
            d.scale(c, 1.0, 1.0, z)
        });
        assert_eq!(s.failures.len(), bad, "z {z}: {:?}", s.failures);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// One shape used three times: only the use that is wrong is reported, by
/// name, and hidden roots are left out.
#[test]
fn only_the_affected_part_is_named() {
    let mut d = Doc::default();
    let c = d.named("knob", ball(10.0));
    let (even, uneven) = (d.scale(c, 2.0, 2.0, 2.0), d.scale(c, 1.0, 1.0, 3.0));
    d.root(c).root(even).root(uneven);
    let s = eval(&d);
    assert_eq!(s.failures.len(), 1, "{:?}", s.failures);
    assert_eq!(s.failures[0].node_id, uneven);
    assert!(s.failures[0].error.starts_with("'knob' can't"), "{:?}", s);
    assert!(!s.parts[0].mesh.indices.is_empty() && !s.parts[1].mesh.indices.is_empty());
    assert!(checked::refuse_uneven_scale(&d.0, &s).is_err());

    d.0.roots[2].visible = Some(false);
    let s = eval(&d);
    checked::refuse_uneven_scale(&d.0, &s).unwrap();
    assert_eq!(checked::evaluate_root_solids(&d.0).unwrap().len(), 2);
}

/// Both parts of an assembly: `def` as its own shape, placed with `scale`.
fn assembly(def_z: f64, scale: Vec3, spare: bool) -> Doc {
    let mut d = Doc::default();
    let c = d.add(ball(10.0));
    let good = d.scale(c, 1.0, 1.0, def_z);
    let mut defs = std::collections::HashMap::new();
    let def = |id: &str, root| PartDef {
        id: id.into(),
        name: None,
        root,
        default_material: None,
        inertial: None,
        colliders: Default::default(),
    };
    defs.insert("ball".to_string(), def("ball", good));
    if spare {
        let bad = d.scale(c, 1.0, 1.0, 2.0);
        defs.insert("spare".to_string(), def("spare", bad));
    }
    d.0.part_defs = Some(defs);
    d.0.instances = Some(vec![Instance {
        id: "i1".into(),
        part_def_id: "ball".into(),
        name: None,
        transform: Some(Transform3D {
            translation: Vec3::new(0.0, 0.0, 0.0),
            rotation: Vec3::new(0.0, 0.0, 0.0),
            scale,
        }),
        material: None,
        tags: Default::default(),
        explode: None,
    }]);
    d
}

/// An instance scaled unevenly is placed as a mesh, which is right.
#[test]
fn a_scaled_instance_has_the_right_shape() {
    let d = assembly(1.0, Vec3::new(1.0, 1.0, 2.0), false);
    let s = eval(&d);
    assert!(s.failures.is_empty(), "{:?}", s.failures);
    let placed = vcad_eval::placed_instance_meshes(&d.0, &s);
    let (v, want) = (volume(&placed[0].1), 8000.0 / 3.0 * PI);
    assert!((v - want).abs() < 0.002 * want, "{v} != {want}");
}

/// A definition no instance places is not in the file and doesn't stop it.
#[test]
fn an_unused_definition_does_not_block_an_export() {
    let one = Vec3::new(1.0, 1.0, 1.0);
    let d = assembly(1.0, one, true);
    let s = eval(&d);
    assert_eq!(s.failures.len(), 1);
    checked::refuse_uneven_scale(&d.0, &s).unwrap();
    let d = assembly(2.0, one, false);
    assert!(checked::refuse_uneven_scale(&d.0, &eval(&d)).is_err());
}

/// The editor's evaluator: the error stays while something else is edited,
/// and goes when the scale is fixed.
#[test]
fn a_live_edit_keeps_the_error_until_the_scale_is_fixed() {
    let mut d = Doc::default();
    let c = d.add(ball(10.0));
    let (bad, other) = (d.scale(c, 1.0, 1.0, 2.0), d.add(block(1.0, 1.0, 1.0)));
    d.root(bad).root(other);
    let mut cache = IncrementalCache::new();
    let mut run =
        |d: &Doc| checked::evaluate_document_incremental(&d.0, &opts(), &mut cache).unwrap();
    for size in [1.0, 2.0, 2.0] {
        d.0.nodes.get_mut(&other).unwrap().op = block(size, 1.0, 1.0);
        let s = run(&d);
        assert_eq!(s.failures.len(), 1, "size {size}");
        assert!(!s.parts[1].mesh.indices.is_empty());
    }
    d.0.nodes.get_mut(&bad).unwrap().op = CsgOp::Scale {
        child: c,
        factor: Vec3::new(2.0, 2.0, 2.0),
    };
    let s = run(&d);
    assert!(s.failures.is_empty(), "{:?}", s.failures);
    assert!(!s.parts[0].mesh.indices.is_empty());
}

/// Parts are drawn while others are still being built: a refused one must
/// not show up in between.
#[test]
fn a_refused_part_is_never_drawn() {
    let mut d = Doc::default();
    let c = d.add(ball(10.0));
    let (bad, good) = (d.scale(c, 1.0, 1.0, 2.0), d.add(block(1.0, 1.0, 1.0)));
    d.root(good).root(bad);
    let drawn = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = || {
        let drawn = drawn.clone();
        Some(Box::new(move |i: usize, _: usize, m: &EvaluatedMesh| {
            if !m.indices.is_empty() {
                drawn.lock().unwrap().push(i);
            }
        }) as vcad_eval::OnRoot)
    };
    let o = EvalOptions {
        on_root: hook(),
        on_root_ready: hook(),
        ..opts()
    };
    checked::evaluate_document(&d.0, &o).unwrap();
    let drawn = drawn.lock().unwrap();
    assert!(
        !drawn.is_empty() && drawn.iter().all(|i| *i == 0),
        "{drawn:?}"
    );
}
