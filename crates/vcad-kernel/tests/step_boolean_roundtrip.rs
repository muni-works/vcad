//! STEP export of boolean results: BRep must survive to AP214 and back.
//!
//! Regression for "STEP export only supports primitive shapes": real
//! machined parts (an annulus = cylinder minus cylinder) must export to
//! STEP with analytic faces and re-import at matching volume.

use vcad_kernel::Solid;

fn annulus() -> Solid {
    let outer = Solid::cylinder(20.0, 10.0, 64);
    let bore = Solid::cylinder(10.0, 12.0, 64).translate(0.0, 0.0, -1.0);
    outer
        .try_difference(&bore)
        .expect("cylinder-minus-cylinder boolean must succeed")
}

#[test]
fn annulus_step_roundtrip_volume() {
    let ring = annulus();
    assert!(ring.can_export_step(), "boolean result must stay BRep");

    let buffer = ring.to_step_buffer().expect("boolean BRep exports to STEP");
    let content = String::from_utf8_lossy(&buffer);
    assert!(content.contains("MANIFOLD_SOLID_BREP"));
    assert!(
        content.contains("CYLINDRICAL_SURFACE"),
        "annulus must export analytic cylinder faces, not a mesh"
    );

    let reimported = Solid::from_step_buffer_all(&buffer).expect("vcad re-reads its own STEP");
    assert_eq!(reimported.len(), 1);

    let v_orig = ring.volume();
    let v_back = reimported[0].volume();
    let rel = (v_orig - v_back).abs() / v_orig;
    assert!(
        rel < 0.01,
        "round-trip volume drifted {:.3}% (orig {v_orig:.1}, back {v_back:.1})",
        rel * 100.0
    );

    // And against the analytic annulus volume, allowing tessellation error.
    let analytic = std::f64::consts::PI * (20.0f64.powi(2) - 10.0f64.powi(2)) * 10.0;
    let rel_analytic = (v_back - analytic).abs() / analytic;
    assert!(
        rel_analytic < 0.02,
        "re-imported volume {v_back:.1} vs analytic {analytic:.1} ({:.3}%)",
        rel_analytic * 100.0
    );
}

#[test]
fn multi_solid_step_file_has_named_bodies() {
    let a = Solid::cube(10.0, 10.0, 10.0);
    let b = annulus().translate(50.0, 0.0, 0.0);
    let buffer = Solid::solids_to_step_buffer(&[(&a, "plate"), (&b, "ring")])
        .expect("multi-solid export succeeds");
    let content = String::from_utf8_lossy(&buffer);
    assert_eq!(content.matches("MANIFOLD_SOLID_BREP").count(), 2);
    assert!(content.contains("'plate'"));
    assert!(content.contains("'ring'"));

    let reimported = Solid::from_step_buffer_all(&buffer).expect("multi-solid STEP re-reads");
    assert_eq!(reimported.len(), 2);
}

#[test]
fn mesh_only_solid_is_refused() {
    let mesh = Solid::cube(5.0, 5.0, 5.0).to_mesh(8);
    let mesh_solid = Solid::from_mesh(mesh);
    assert!(!mesh_solid.can_export_step());
    assert!(Solid::solids_to_step_buffer(&[(&mesh_solid, "scan")]).is_err());
}

#[test]
fn filleted_boolean_roundtrips_or_refuses_cleanly() {
    // A boolean against a filleted part exercises the NURBS face path.
    // Whether the kernel keeps BRep here or degrades, the exporter must
    // either produce a re-readable file or refuse — never emit garbage.
    let plate = Solid::cube(40.0, 40.0, 10.0)
        .fillet(2.0)
        .expect("r=2 fits a 40mm plate");
    let bore = Solid::cylinder(5.0, 12.0, 32).translate(20.0, 20.0, -1.0);
    let cut = plate.difference(&bore);
    if cut.can_export_step() {
        let buffer = cut.to_step_buffer().expect("BRep result must serialize");
        let reimported = Solid::from_step_buffer_all(&buffer).expect("exported STEP must re-read");
        assert_eq!(reimported.len(), 1);
    } else {
        assert!(cut.to_step_buffer().is_err());
    }
}

/// Every `EDGE_CURVE` of every written `CLOSED_SHELL` is used by exactly two
/// `ORIENTED_EDGE`s, and the file re-imports at the same volume (#880).
///
/// Boolean sewing leaves twinless ("orphan") half-edges along curved trims.
/// The writer used to emit an edge from each of the two loops sharing such a
/// boundary — and, for a hole, split the circle differently on each side
/// (two arcs on the cap, one closed arc or several strip arcs on the wall) —
/// so the shell declared `CLOSED_SHELL` with every trim a crack.
fn assert_watertight_roundtrip(name: &str, solid: &Solid) {
    assert!(
        solid.can_export_step(),
        "{name}: boolean result must stay BRep"
    );
    let buffer = solid.to_step_buffer().expect("BRep exports to STEP");
    let report =
        vcad_kernel::vcad_kernel_step::closed_shell_edge_use(&buffer).expect("written STEP parses");
    assert_eq!(report.shells.len(), 1, "{name}: one closed shell");
    assert!(
        report.is_watertight(),
        "{name}: STEP shell is open: {}",
        report.shells[0]
    );

    let back = Solid::from_step_buffer_all(&buffer).expect("vcad re-reads its own STEP");
    assert_eq!(back.len(), 1, "{name}: one solid back");
    let (v0, v1) = (solid.volume(), back[0].volume());
    let rel = (v0 - v1).abs() / v0;
    assert!(
        rel < 0.01,
        "{name}: round-trip volume drifted {:.3}% ({v0:.1} -> {v1:.1})",
        rel * 100.0
    );
}

#[test]
fn boolean_results_export_watertight() {
    let plate = Solid::cube(40.0, 40.0, 10.0);
    let disc = Solid::cylinder(30.0, 10.0, 64);

    // Hole cap is a free circle loop; the bore wall is anchored at its seam.
    assert_watertight_roundtrip("annulus", &annulus());
    assert_watertight_roundtrip(
        "through hole",
        &plate.difference(&Solid::cylinder(5.0, 12.0, 32).translate(20.0, 20.0, -1.0)),
    );
    assert_watertight_roundtrip(
        "blind pocket",
        &plate.difference(&Solid::cylinder(8.0, 12.0, 32).translate(20.0, 20.0, 5.0)),
    );
    // Straight orphan runs: both sides emitted the same LINE twice.
    assert_watertight_roundtrip(
        "box pocket in disc",
        &disc.difference(&Solid::cube(10.0, 10.0, 12.0).translate(5.0, 5.0, 5.0)),
    );
    // Batched difference: one fused tool, holes and a counterbore.
    let tools = Solid::cylinder(4.0, 12.0, 32)
        .translate(10.0, 10.0, -1.0)
        .union(&Solid::cylinder(4.0, 12.0, 32).translate(30.0, 30.0, -1.0))
        .union(&Solid::cylinder(6.0, 12.0, 32).translate(20.0, 20.0, 4.0));
    assert_watertight_roundtrip("batched cut", &plate.difference(&tools));
}
