//! A flat ring narrower than the chords its circles are cut into.
//!
//! The reader cuts a circle into 64 straight pieces. On a radius of 10 they
//! run 0.012 mm inside it, so on a ring 0.005 mm wide the two outlines
//! crossed, unless both circles happened to be cut at the same angles. The
//! part came out open.

use std::f64::consts::PI;
use vcad_kernel::vcad_kernel_primitives::BRepSolid;
use vcad_kernel::vcad_kernel_step::read_step_from_buffer_with_report;
use vcad_kernel::Solid;

const TURN: f64 = 0.05;

/// A round block of radius 10 with a slightly thinner one on top, 10 high
/// each. The upper circles start `TURN` further round than the lower ones and
/// have their centre at `shift`.
fn stepped(upper: f64, shift: f64) -> String {
    let mut data = String::new();
    let mut line = |id: u32, text: String| data.push_str(&format!("#{id} = {text};\n"));
    line(1, "DIRECTION('', (0.0, 0.0, 1.0))".into());
    line(2, "DIRECTION('', (0.0, 0.0, -1.0))".into());
    line(3, "DIRECTION('', (1.0, 0.0, 0.0))".into());
    line(4, "VECTOR('', #1, 10.0)".into());
    // Four circles as edges #x8, each with its plane's axes as #x3.
    for (at, radius, x, z, turn) in [
        (10, 10.0, 0.0, 0.0, 0.0),
        (20, 10.0, 0.0, 10.0, 0.0),
        (30, upper, shift, 10.0, TURN),
        (40, upper, shift, 20.0, TURN),
    ] {
        line(at, format!("CARTESIAN_POINT('', ({x:.6}, 0.0, {z:.6}))"));
        let (sin, cos) = f64::sin_cos(turn);
        let (px, py) = (x + radius * cos, radius * sin);
        line(
            at + 1,
            format!("CARTESIAN_POINT('', ({px:.12}, {py:.12}, {z:.6}))"),
        );
        line(at + 2, format!("VERTEX_POINT('', #{})", at + 1));
        line(at + 3, format!("AXIS2_PLACEMENT_3D('', #{at}, #1, #3)"));
        line(at + 4, format!("CIRCLE('', #{}, {radius:.6})", at + 3));
        let v = at + 2;
        line(
            at + 8,
            format!("EDGE_CURVE('', #{v}, #{v}, #{}, .T.)", at + 4),
        );
    }
    // The two walls: circle, seam up, circle back, seam down.
    for (at, low, high, radius) in [(50, 10, 20, 10.0), (70, 30, 40, upper)] {
        line(at, format!("LINE('', #{}, #4)", low + 1));
        let (a, b) = (low + 2, high + 2);
        line(at + 1, format!("EDGE_CURVE('', #{a}, #{b}, #{at}, .T.)"));
        for (i, (edge, way)) in [
            (low + 8, 'T'),
            (at + 1, 'T'),
            (high + 8, 'F'),
            (at + 1, 'F'),
        ]
        .into_iter()
        .enumerate()
        {
            line(
                at + 2 + i as u32,
                format!("ORIENTED_EDGE('', *, *, #{edge}, .{way}.)"),
            );
        }
        let [p, q, r, s] = [2, 3, 4, 5].map(|i| at + i);
        line(at + 6, format!("EDGE_LOOP('', (#{p}, #{q}, #{r}, #{s}))"));
        line(at + 7, format!("FACE_OUTER_BOUND('', #{}, .T.)", at + 6));
        line(
            at + 8,
            format!("CYLINDRICAL_SURFACE('', #{}, {radius:.6})", low + 3),
        );
        line(
            at + 9,
            format!("ADVANCED_FACE('', (#{}), #{}, .T.)", at + 7, at + 8),
        );
    }
    // The flat faces: floor, ring, top.
    for (at, circle, way, kind, bounds, axes, normal) in [
        (90, 18, 'F', "OUTER_", "#92", 10, 2),
        (100, 28, 'T', "OUTER_", "#102, #112", 20, 1),
        (110, 38, 'F', "", "", 20, 1),
        (120, 48, 'T', "OUTER_", "#122", 40, 1),
    ] {
        line(at, format!("ORIENTED_EDGE('', *, *, #{circle}, .{way}.)"));
        line(at + 1, format!("EDGE_LOOP('', (#{at}))"));
        line(at + 2, format!("FACE_{kind}BOUND('', #{}, .T.)", at + 1));
        if !bounds.is_empty() {
            line(
                at + 3,
                format!("AXIS2_PLACEMENT_3D('', #{axes}, #{normal}, #3)"),
            );
            line(at + 4, format!("PLANE('', #{})", at + 3));
            line(
                at + 5,
                format!("ADVANCED_FACE('', ({bounds}), #{}, .T.)", at + 4),
            );
        }
    }
    line(130, "CLOSED_SHELL('', (#95, #59, #105, #79, #125))".into());
    line(131, "MANIFOLD_SOLID_BREP('stepped', #130)".into());
    format!(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''), '2;1');\n\
         FILE_NAME('', '', (''), (''), '', '', '');\n\
         FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\nENDSEC;\nDATA;\n{data}ENDSEC;\nEND-ISO-10303-21;\n"
    )
}

/// Edge pieces in all outlines, so every edge counts twice.
fn pieces(solid: &BRepSolid) -> usize {
    let topo = &solid.topology;
    let outlines = topo
        .faces
        .values()
        .flat_map(|f| std::iter::once(&f.outer_loop).chain(&f.inner_loops));
    outlines.map(|&l| topo.loop_half_edges(l).count()).sum()
}

#[test]
fn a_ring_narrower_than_the_chords_reads_closed() {
    // The first is wide enough to be read as ever.
    for upper in [9.9, 9.995, 9.999, 9.9995] {
        let step = stepped(upper, 0.0);
        let read = read_step_from_buffer_with_report(step.as_bytes()).unwrap();
        assert_eq!(read.report.solids[0].crossed_faces, 0, "radius {upper}");
        assert_eq!(read.report.summary(), None);

        let part = Solid::from_step_buffer(step.as_bytes()).unwrap();
        assert_eq!(part.open_edges(), 0, "radius {upper}");
        let want = PI * 10.0 * (100.0 + upper * upper);
        let got = part.signed_volume();
        assert!(
            (got - want).abs() < 0.002 * want,
            "radius {upper}: volume {got}, not {want}"
        );
    }
}

/// Only the circles that need it are cut finer.
#[test]
fn a_wide_ring_keeps_its_pieces() {
    let read = |upper| {
        let step = stepped(upper, 0.0);
        let read = read_step_from_buffer_with_report(step.as_bytes()).unwrap();
        pieces(&read.solids[0])
    };
    // Four circles of 64 pieces and two seams.
    assert_eq!(read(9.9), 2 * (4 * 64 + 2));
    assert_eq!(read(9.995), 2 * (2 * 64 + 2 * 256 + 2));
}

/// The upper block sticks out over the lower one, so the two circles really
/// cross. Shorter pieces are no cure: the arcs stay as they were, and the
/// import says so.
#[test]
fn outlines_that_really_cross_are_named() {
    let step = stepped(9.9, 0.5);
    let read = read_step_from_buffer_with_report(step.as_bytes()).unwrap();
    assert_eq!(read.report.solids[0].crossed_faces, 1);
    assert_eq!(pieces(&read.solids[0]), 2 * (4 * 64 + 2));
    let summary = read.report.summary().unwrap();
    assert!(summary.contains("1 flat face(s) cross"), "{summary}");
}
