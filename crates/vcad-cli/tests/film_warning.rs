//! Faces back to back with no material between them are named on export, and the
//! file is still written.

use std::process::Command;

/// Corners and triangles of a box, turned inside out for a pocket.
fn block(min: [f64; 3], max: [f64; 3], out: bool, mesh: &mut (Vec<f64>, Vec<usize>)) {
    let base = mesh.0.len() / 3;
    for i in 0..8 {
        mesh.0
            .extend((0..3).map(|k| if i >> k & 1 == 1 { max[k] } else { min[k] }));
    }
    for [a, b, c, d] in [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ] {
        for [p, q, r] in [[a, b, c], [a, c, d]] {
            let t = if out { [p, q, r] } else { [p, r, q] };
            mesh.1.extend(t.map(|i| base + i));
        }
    }
}

/// Export a block with a pocket whose floor is at `floor`.
fn export(floor: f64) -> String {
    let mut mesh = Default::default();
    block([0.0; 3], [10.0, 10.0, 5.0], true, &mut mesh);
    block([3.0, 3.0, floor], [7.0, 7.0, 4.0], false, &mut mesh);
    let doc = format!(
        r#"{{"version":"0.1","materials":{{}},"part_materials":{{}},
        "nodes":{{"1":{{"id":1,"name":"tray","op":{{"type":"ImportedMesh","positions":{:?},"indices":{:?}}}}}}},
        "roots":[{{"root":1,"material":"steel"}}]}}"#,
        mesh.0, mesh.1
    );
    let dir = tempfile::tempdir().unwrap();
    let (source, file) = (dir.path().join("tray.vcad"), dir.path().join("tray.stl"));
    std::fs::write(&source, doc).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_vcad"))
        .args(["export", "--no-cache"])
        .args([&source, &file])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success() && file.exists(), "{said}");
    said
}

#[test]
fn a_pocket_closed_by_a_skin_is_named() {
    let said = export(0.0);
    let warnings: Vec<&str> = said
        .lines()
        .filter(|l| l.contains("back to back"))
        .collect();
    assert_eq!(warnings.len(), 1, "{said}");
    assert!(warnings[0].starts_with("warning: 'tray' has"), "{said}");
}

#[test]
fn a_pocket_with_a_floor_is_not() {
    let said = export(1.0);
    assert!(!said.contains("back to back"), "{said}");
}
