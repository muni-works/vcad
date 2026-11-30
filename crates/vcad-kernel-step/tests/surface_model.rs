//! Surface-model STEP files: geometry as a `SHELL_BASED_SURFACE_MODEL` of
//! `OPEN_SHELL`s with no `MANIFOLD_SOLID_BREP` at all (CubeMars' actuator
//! models are written this way). Each shell imports as an open face-set body
//! that tessellates, and the report says it is open.

use vcad_kernel_step::{read_step_assembly_from_buffer, read_step_from_buffer_with_report};
use vcad_kernel_tessellate::tessellate_brep;

/// A cylinder (r=10, h=20, axis Z) split into surface-model shells: an open
/// cup (lateral face + bottom disk, `#44`) and the loose top disk (`#46`).
/// `<EXTRA>` is substituted per test.
const SURFACE_MODEL: &str = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION((''), '2;1');
FILE_NAME('surface_model.step', '2024-01-01', (''), (''), '', '', '');
FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));
ENDSEC;
DATA;
#1 = CARTESIAN_POINT('', (10.0, 0.0, 0.0));
#2 = CARTESIAN_POINT('', (10.0, 0.0, 20.0));
#3 = VERTEX_POINT('', #1);
#4 = VERTEX_POINT('', #2);
#10 = CARTESIAN_POINT('', (0.0, 0.0, 0.0));
#11 = DIRECTION('', (0.0, 0.0, 1.0));
#12 = DIRECTION('', (1.0, 0.0, 0.0));
#13 = AXIS2_PLACEMENT_3D('', #10, #11, #12);
#14 = CIRCLE('', #13, 10.0);
#15 = CARTESIAN_POINT('', (0.0, 0.0, 20.0));
#16 = AXIS2_PLACEMENT_3D('', #15, #11, #12);
#17 = CIRCLE('', #16, 10.0);
#18 = VECTOR('', #11, 20.0);
#19 = LINE('', #1, #18);
#20 = EDGE_CURVE('', #3, #3, #14, .T.);
#21 = EDGE_CURVE('', #4, #4, #17, .T.);
#22 = EDGE_CURVE('', #3, #4, #19, .T.);
#23 = ORIENTED_EDGE('', *, *, #20, .T.);
#24 = ORIENTED_EDGE('', *, *, #22, .T.);
#25 = ORIENTED_EDGE('', *, *, #21, .F.);
#26 = ORIENTED_EDGE('', *, *, #22, .F.);
#27 = EDGE_LOOP('', (#23, #24, #25, #26));
#28 = FACE_OUTER_BOUND('', #27, .T.);
#29 = ADVANCED_FACE('', (#28), #40, .T.);
#30 = DIRECTION('', (0.0, 0.0, -1.0));
#31 = AXIS2_PLACEMENT_3D('', #10, #30, #12);
#32 = PLANE('', #31);
#33 = ORIENTED_EDGE('', *, *, #20, .F.);
#34 = EDGE_LOOP('', (#33));
#35 = FACE_OUTER_BOUND('', #34, .T.);
#36 = ADVANCED_FACE('', (#35), #32, .T.);
#37 = AXIS2_PLACEMENT_3D('', #15, #11, #12);
#38 = PLANE('', #37);
#39 = ORIENTED_EDGE('', *, *, #21, .T.);
#40 = CYLINDRICAL_SURFACE('', #13, 10.0);
#41 = EDGE_LOOP('', (#39));
#42 = FACE_OUTER_BOUND('', #41, .T.);
#43 = ADVANCED_FACE('', (#42), #38, .T.);
#44 = OPEN_SHELL('NONE', (#29, #36));
#46 = OPEN_SHELL('NONE', (#43));
#45 = SHELL_BASED_SURFACE_MODEL('NONE', (#44, #46));
<EXTRA>
ENDSEC;
END-ISO-10303-21;
"#;

fn fixture(extra: &str) -> String {
    SURFACE_MODEL.replace("<EXTRA>", extra)
}

/// Triangle area of a mesh, mm².
fn mesh_area(mesh: &vcad_kernel_tessellate::TriangleMesh) -> f64 {
    let v = |i: u32| {
        let i = i as usize * 3;
        [
            mesh.vertices[i] as f64,
            mesh.vertices[i + 1] as f64,
            mesh.vertices[i + 2] as f64,
        ]
    };
    mesh.indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[i, j, k]| {
            let (a, b, c) = (v(i), v(j), v(k));
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [
                u[1] * w[2] - u[2] * w[1],
                u[2] * w[0] - u[0] * w[2],
                u[0] * w[1] - u[1] * w[0],
            ];
            0.5 * (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
        })
        .sum()
}

fn assert_open_cup_and_lid(step: &str) {
    let read = read_step_from_buffer_with_report(step.as_bytes()).expect("surface model reads");
    assert_eq!(read.solids.len(), 2, "one body per OPEN_SHELL");
    assert_eq!(read.report.open_shell_count(), 2);
    let ids: Vec<u64> = read.report.solids.iter().map(|r| r.solid_id).collect();
    assert_eq!(
        ids,
        vec![44, 46],
        "bodies keyed by shell id, in model order"
    );
    for r in &read.report.solids {
        assert!(r.open_shell);
        assert!(r.is_clean(), "an open shell is not a skipped face");
        assert!(
            r.notes.iter().any(|n| n.contains("OPEN_SHELL")),
            "{:?}",
            r.notes
        );
    }
    // 'NONE' on every shell is boilerplate, not a part name.
    assert!(read.names.iter().all(Option::is_none), "{:?}", read.names);

    let cup = tessellate_brep(&read.solids[0], 64);
    let lid = tessellate_brep(&read.solids[1], 64);
    assert!(!cup.indices.is_empty() && !lid.indices.is_empty());
    let pi = std::f64::consts::PI;
    let (cup_area, lid_area) = (mesh_area(&cup), mesh_area(&lid));
    let cup_expected = 2.0 * pi * 10.0 * 20.0 + pi * 100.0;
    assert!(
        (cup_area - cup_expected).abs() / cup_expected < 0.02,
        "cup area {cup_area} vs {cup_expected}"
    );
    assert!(
        (lid_area - pi * 100.0).abs() / (pi * 100.0) < 0.02,
        "lid area {lid_area}"
    );
}

#[test]
fn anchorless_surface_model_imports_each_open_shell() {
    assert_open_cup_and_lid(&fixture(""));
}

#[test]
fn anchored_surface_model_imports_each_open_shell() {
    // The CubeMars layout: SDR -> MANIFOLD_SURFACE_SHAPE_REPRESENTATION,
    // whose items are the surface model (and a placement).
    let step = fixture(
        "#50 = MANIFOLD_SURFACE_SHAPE_REPRESENTATION('part', (#45, #13), $);\n\
         #51 = SHAPE_DEFINITION_REPRESENTATION($, #50);",
    );
    assert_open_cup_and_lid(&step);
}

#[test]
fn solid_closed_shell_is_not_read_twice() {
    // A solid next to the surface model: its CLOSED_SHELL is a shell entity
    // too, but only surface-model shells become bodies of their own.
    let step = fixture(
        "#47 = CLOSED_SHELL('', (#29, #36, #43));\n#48 = MANIFOLD_SOLID_BREP('part', #47);",
    );
    let read = read_step_from_buffer_with_report(step.as_bytes()).unwrap();
    let bodies: Vec<(u64, bool)> = read
        .report
        .solids
        .iter()
        .map(|r| (r.solid_id, r.open_shell))
        .collect();
    assert_eq!(bodies, vec![(44, true), (46, true), (48, false)]);
    assert_eq!(read.solids[2].topology.faces.len(), 3);
}

#[test]
fn assembly_read_sees_surface_model_shells() {
    let asm = read_step_assembly_from_buffer(fixture("").as_bytes()).unwrap();
    let faces: usize = asm
        .parts
        .iter()
        .flat_map(|p| &p.solids)
        .map(|s| s.topology.faces.len())
        .sum();
    assert_eq!(asm.parts.len(), 2);
    assert_eq!(faces, 3);
}

#[test]
fn seamless_band_with_two_outer_bounds_meshes() {
    // A full cylinder wall bounded only by its two end circles — no seam
    // edge — with BOTH rings written as FACE_OUTER_BOUND (CubeMars does
    // this). Keeping just one ring meshed the wall to nothing; the second
    // ring must become the band's inner loop.
    let step = fixture(
        "#60 = ORIENTED_EDGE('', *, *, #21, .F.);\n\
         #61 = EDGE_LOOP('', (#60));\n\
         #62 = FACE_OUTER_BOUND('', #61, .T.);\n\
         #63 = EDGE_LOOP('', (#23));\n\
         #64 = FACE_OUTER_BOUND('', #63, .T.);\n\
         #65 = ADVANCED_FACE('', (#64, #62), #40, .T.);\n\
         #66 = OPEN_SHELL('', (#65));\n\
         #67 = SHELL_BASED_SURFACE_MODEL('', (#66));",
    );
    let read = read_step_from_buffer_with_report(step.as_bytes()).unwrap();
    let i = read
        .report
        .solids
        .iter()
        .position(|r| r.solid_id == 66)
        .expect("band body");
    let band = &read.solids[i];
    let face = band.topology.faces.values().next().unwrap();
    assert_eq!(face.inner_loops.len(), 1, "second ring demoted to inner");
    assert!(
        read.report.solids[i]
            .notes
            .iter()
            .any(|n| n.contains("FACE_OUTER_BOUND")),
        "{:?}",
        read.report.solids[i].notes
    );
    let area = mesh_area(&tessellate_brep(band, 64));
    let expected = 2.0 * std::f64::consts::PI * 10.0 * 20.0;
    assert!(
        (area - expected).abs() / expected < 0.02,
        "band area {area} vs {expected}"
    );
}
