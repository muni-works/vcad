//! An imported mesh and an assembly part under a mirroring scale stay right side
//! out.

use serde_json::{json, Value};

/// A tetrahedron facing out, 10 × 20 × 30 mm: volume 1000 mm³.
const CORNERS: [[f32; 3]; 4] = [
    [0.0, 0.0, 0.0],
    [10.0, 0.0, 0.0],
    [0.0, 20.0, 0.0],
    [0.0, 0.0, 30.0],
];
const FACES: [[usize; 3]; 4] = [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]];

/// Unit normal of each face.
fn normals() -> [[f32; 3]; 4] {
    let n = [6.0f32, 3.0, 2.0].map(|v| v / 7.0);
    [[0.0, 0.0, -1.0], [0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], n]
}

/// Volume of the part. With `shading`, also checks that every normal is on
/// its triangle's outer side.
fn volume(op: Value, factor: [f64; 3], shading: bool) -> f64 {
    let [x, y, z] = factor;
    let doc = json!({
        "version": "0.1", "materials": {}, "part_materials": {},
        "nodes": {
            "1": { "id": 1, "name": "Mesh", "op": op },
            "2": { "id": 2, "op": { "type": "Scale", "child": 1, "factor": { "x": x, "y": y, "z": z } } },
        },
        "roots": [{ "root": 2, "material": "default" }],
    });
    let doc = serde_json::from_value(doc).unwrap();
    let scene = vcad_eval::evaluate_document(&doc, &Default::default()).unwrap();
    mesh_volume(&scene.parts[0].mesh, shading, &format!("{factor:?}"))
}

fn mesh_volume(m: &vcad_eval::EvaluatedMesh, shading: bool, what: &str) -> f64 {
    let at = |v: &[f32], i: u32| [0, 1, 2].map(|k| f64::from(v[i as usize * 3 + k]));
    let mut six = 0.0;
    for t in m.indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| at(&m.positions, i));
        let (u, w) = (
            [0, 1, 2].map(|k| b[k] - a[k]),
            [0, 1, 2].map(|k| c[k] - a[k]),
        );
        let n = [
            u[1] * w[2] - u[2] * w[1],
            u[2] * w[0] - u[0] * w[2],
            u[0] * w[1] - u[1] * w[0],
        ];
        let dot = |v: [f64; 3]| v[0] * n[0] + v[1] * n[1] + v[2] * n[2];
        six += dot(a);
        if shading {
            let normals = m.normals.as_ref().unwrap();
            assert!(dot(at(normals, t[0])) > 0.0, "{what}: normal inside");
        }
    }
    six / 6.0
}

const SCALES: [[f64; 3]; 5] = [
    [1.0, 1.0, 1.0],
    [-1.0, 1.0, 1.0],
    [1.0, 1.0, -1.0],
    [-1.0, -1.0, 1.0],
    [-1.0, -1.0, -1.0],
];

#[test]
fn a_mesh_in_the_document() {
    let op = json!({
        "type": "ImportedMesh",
        "positions": FACES.iter().flatten().flat_map(|&i| CORNERS[i]).collect::<Vec<_>>(),
        "indices": (0..12).collect::<Vec<u32>>(),
        "normals": normals().iter().flat_map(|n| [n, n, n]).flatten().collect::<Vec<_>>(),
    });
    for s in SCALES {
        let v = volume(op.clone(), s, true);
        assert!((v - 1000.0).abs() < 0.1, "{s:?}: {v}");
    }
}

/// The file's own scale (URDF `<mesh scale>`) can mirror as well.
#[test]
fn a_mesh_file_with_its_own_scale() {
    let mut stl = vec![0u8; 80];
    stl.extend(4u32.to_le_bytes());
    for (f, n) in FACES.iter().zip(normals()) {
        // Metres in the file.
        let corners = f.iter().flat_map(|&i| CORNERS[i].map(|v| v / 1000.0));
        for v in n.into_iter().chain(corners) {
            stl.extend(v.to_le_bytes());
        }
        stl.extend([0u8, 0]);
    }
    let path = std::env::temp_dir().join(format!("vcad-mirrored-{}.stl", std::process::id()));
    std::fs::write(&path, stl).unwrap();
    for own in SCALES {
        let [x, y, z] = own;
        for s in SCALES {
            let op = json!({
                "type": "mesh_import", "path": path.to_string_lossy(),
                "scale": { "x": x, "y": y, "z": z },
            });
            // The loader shares corners, so a normal fits only one of its faces.
            let v = volume(op, s, false);
            assert!((v - 1000.0).abs() < 0.1, "{own:?} then {s:?}: {v}");
        }
    }
    std::fs::remove_file(&path).unwrap();
}

/// A plate with a hole as an assembly part, plain and mirrored, at the default
/// number of segments and at another.
#[test]
fn a_mirrored_assembly_part() {
    let instance = |id: &str, x: f64, angle: f64| {
        json!({ "id": id, "partDefId": "plate", "name": id, "transform": {
            "translation": { "x": 100.0 * angle, "y": 0, "z": 0 },
            "rotation": { "x": angle, "y": 2.0 * angle, "z": 0 },
            "scale": { "x": x, "y": 1, "z": 1 },
        }})
    };
    let doc = json!({
        "version": "0.1", "materials": {}, "part_materials": {}, "roots": [],
        "nodes": {
            "1": { "id": 1, "op": { "type": "Cube", "size": { "x": 30, "y": 20, "z": 10 } } },
            "2": { "id": 2, "op": { "type": "Cylinder", "radius": 4, "height": 30, "segments": 0 } },
            "3": { "id": 3, "op": { "type": "Translate", "child": 2, "offset": { "x": 8, "y": 7, "z": -10 } } },
            "4": { "id": 4, "name": "Plate", "op": { "type": "Difference", "left": 1, "right": 3 } },
        },
        "partDefs": { "plate": { "id": "plate", "name": "Plate", "root": 4 } },
        "instances": [instance("plain", 1.0, 0.0), instance("mirrored", -1.0, 0.0), instance("turned", -1.0, 20.0)],
    });
    let doc = serde_json::from_value(doc).unwrap();
    let want = 6000.0 - std::f64::consts::PI * 160.0;
    for mesh_segments in [0, 48] {
        let opts = vcad_eval::EvalOptions {
            mesh_segments,
            ..Default::default()
        };
        let scene = vcad_eval::evaluate_document(&doc, &opts).unwrap();
        let placed = vcad_eval::placed_instance_meshes(&doc, &scene);
        assert_eq!(placed.len(), 3);
        for (id, mesh) in &placed {
            let what = format!("{id}, {mesh_segments} segments");
            let v = mesh_volume(mesh, mesh.normals.is_some(), &what);
            assert!((v - want).abs() < 0.002 * want, "{what}: {v}, not {want}");
        }
    }
}
