//! A part comes in the same size whatever units its file is written in.

use vcad_kernel_geom::ConeSurface;
use vcad_kernel_primitives::make_cone;
use vcad_kernel_step::{read_step_from_buffer, write_step_to_buffer};
use vcad_kernel_tessellate::tessellate_brep;

const RADIAN: &str = "( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) )";
const MILLIMETRE: &str = "( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) )";

/// The unit `old` is written as, replaced by one defined from it. The old one
/// stays in the file, under a new number.
fn redefine(step: &str, old: &str, unit: &str, measure: &str, size: f64, name: &str) -> String {
    let at = if name == "INCH" { 9000 } else { 9100 };
    let new = format!(
        "( CONVERSION_BASED_UNIT('{name}',#{}) {unit}() NAMED_UNIT(*) )",
        at + 1
    );
    assert_eq!(step.matches(old).count(), 1);
    let extra = format!(
        "#{at} = {old};\n#{} = {measure}_WITH_UNIT({measure}({size:?}),#{at});\nENDSEC;\nEND-ISO",
        at + 1
    );
    step.replace(old, &new).replace("ENDSEC;\nEND-ISO", &extra)
}

/// Size along X, Y and Z, and volume.
fn measure(step: &str) -> [f64; 4] {
    let solids = read_step_from_buffer(step.as_bytes()).unwrap();
    assert_eq!(solids.len(), 1);
    // The mesh runs between the edges and wouldn't show a wrong angle here.
    let mut cones = solids[0]
        .geometry
        .surfaces
        .iter()
        .filter_map(|s| s.as_any().downcast_ref::<ConeSurface>());
    let angle = cones.next().unwrap().half_angle;
    assert!(
        (angle.to_degrees() - 45.0).abs() < 1e-9,
        "half angle {angle}"
    );

    let mesh = tessellate_brep(&solids[0], 64);
    let at = |i: u32| [0, 1, 2].map(|c| f64::from(mesh.vertices[3 * i as usize + c]));
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    let mut volume = 0.0;
    for t in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [at(t[0]), at(t[1]), at(t[2])];
        for p in [a, b, c] {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        volume += a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]);
    }
    [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2], volume / 6.0]
}

#[test]
fn a_cone_reads_the_same_in_degrees_and_in_inches() {
    // Half angle 45 degrees.
    let plain = String::from_utf8(write_step_to_buffer(&make_cone(6.0, 2.0, 4.0, 64)).unwrap());
    let plain = plain.unwrap();
    let mm = measure(&plain);
    assert!((mm[0] - 12.0).abs() < 0.02 && (mm[2] - 4.0).abs() < 1e-6);

    let quarter = "7.853981633974483E-1";
    assert_eq!(plain.matches(quarter).count(), 1);
    let degrees = redefine(
        &plain.replace(quarter, "45."),
        RADIAN,
        "PLANE_ANGLE_UNIT",
        "PLANE_ANGLE_MEASURE",
        0.01745329252,
        "DEGREE",
    );
    let inches = |step: &str| {
        let size = 25.4;
        redefine(
            step,
            MILLIMETRE,
            "LENGTH_UNIT",
            "LENGTH_MEASURE",
            size,
            "INCH",
        )
    };
    for (name, step, size) in [
        ("degrees", degrees.clone(), 1.0_f64),
        ("inches", inches(&plain), 25.4),
        ("both", inches(&degrees), 25.4),
    ] {
        let got = measure(&step);
        for k in 0..4 {
            let want = mm[k] * if k < 3 { size } else { size.powi(3) };
            assert!(
                (got[k] / want - 1.0).abs() < 1e-3,
                "{name}: {got:?}, {want}"
            );
        }
    }
}
