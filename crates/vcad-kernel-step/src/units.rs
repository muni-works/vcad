//! The units a STEP file declares.
//!
//! A unit that isn't SI is defined from one that is: `CONVERSION_BASED_UNIT
//! ('DEGREE', #n)` with `#n = PLANE_ANGLE_MEASURE_WITH_UNIT(
//! PLANE_ANGLE_MEASURE(0.01745...), #radian)`. The file then holds both, and
//! only its `GLOBAL_UNIT_ASSIGNED_CONTEXT` tells which of them it uses.

use crate::error::StepError;
use stepperoni::{Parser, StepEntity, StepFile, StepValue};

/// Parse a STEP file and bring its angles to radians, whatever its unit.
///
/// Lengths stay in the file's unit; see [`length_unit_mm`].
pub(crate) fn parse(data: &[u8]) -> Result<StepFile, StepError> {
    let mut file = Parser::parse(data)?;
    let radians = declared(&file, Kind::Angle).unwrap_or(1.0);
    if radians == 1.0 {
        return Ok(file);
    }
    let on_circle = |e: &StepEntity| {
        let basis = e.args.get(1).and_then(StepValue::as_entity_ref);
        let basis = basis.and_then(|id| file.get(id));
        basis.is_some_and(|b| matches!(b.type_name.as_str(), "CIRCLE" | "ELLIPSE"))
    };
    // Where each entity keeps its angles.
    let angles: Vec<(u64, &[usize])> = file
        .entities
        .values()
        .filter_map(|e| match e.type_name.as_str() {
            "CONICAL_SURFACE" => Some((e.id, &[3][..])),
            "TRIMMED_CURVE" if on_circle(e) => Some((e.id, &[2, 3][..])),
            _ => None,
        })
        .collect();
    for (id, at) in angles {
        let Some(entity) = file.entities.get_mut(&id) else {
            continue;
        };
        for &i in at {
            if let Some(value) = entity.args.get_mut(i) {
                scale(value, radians);
            }
        }
    }
    Ok(file)
}

/// Millimetres per length unit; 1 when the file declares none.
pub(crate) fn length_unit_mm(file: &StepFile) -> f64 {
    declared(file, Kind::Length).unwrap_or(1.0)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// In millimetres.
    Length,
    /// In radians.
    Angle,
}

/// Multiply every number in a value.
fn scale(value: &mut StepValue, by: f64) {
    match value {
        StepValue::Real(x) => *x *= by,
        StepValue::Integer(n) => *value = StepValue::Real(*n as f64 * by),
        StepValue::List(inner) => inner.iter_mut().for_each(|v| scale(v, by)),
        StepValue::Typed { args, .. } => args.iter_mut().for_each(|v| scale(v, by)),
        _ => {}
    }
}

/// An entity's components: itself, and for a complex one the typed values
/// behind its first.
fn components(e: &StepEntity) -> impl Iterator<Item = (&str, &[StepValue])> {
    std::iter::once((e.type_name.as_str(), e.args.as_slice())).chain(e.args.iter().filter_map(
        |a| match a {
            StepValue::Typed { type_name, args } => Some((type_name.as_str(), args.as_slice())),
            _ => None,
        },
    ))
}

/// The unit the file uses, in ours. `None` when it declares none.
fn declared(file: &StepFile, kind: Kind) -> Option<f64> {
    let mut contexts: Vec<(u64, &[StepValue])> = Vec::new();
    let mut bases: Vec<u64> = Vec::new();
    let mut units: Vec<u64> = Vec::new();
    let name = match kind {
        Kind::Length => "LENGTH_UNIT",
        Kind::Angle => "PLANE_ANGLE_UNIT",
    };
    for e in file.entities.values() {
        for (component, args) in components(e) {
            if component == "GLOBAL_UNIT_ASSIGNED_CONTEXT" {
                contexts.push((e.id, args));
            } else if component == name {
                units.push(e.id);
            } else if component == "CONVERSION_BASED_UNIT" {
                let measure = args.get(1).and_then(StepValue::as_entity_ref);
                let measure = measure.and_then(|id| file.get(id));
                let args = measure.into_iter().flat_map(|m| &m.args);
                bases.extend(args.filter_map(StepValue::as_entity_ref));
            }
        }
    }
    contexts.sort_unstable_by_key(|c| c.0);
    units.sort_unstable();
    let assigned = contexts.iter().flat_map(|(_, args)| {
        let listed = args.iter().filter_map(StepValue::as_list).flatten();
        listed.filter_map(StepValue::as_entity_ref)
    });
    // Without a context: a unit no other is defined from.
    let loose = units.iter().copied().filter(|u| !bases.contains(u));
    assigned
        .filter(|u| units.binary_search(u).is_ok())
        .chain(loose)
        .find_map(|u| size(file, u, kind, 0))
}

/// How large a unit is, in ours.
fn size(file: &StepFile, unit: u64, kind: Kind, depth: usize) -> Option<f64> {
    if depth > 4 {
        return None;
    }
    components(file.get(unit)?).find_map(|(component, args)| match component {
        "SI_UNIT" => {
            let prefix = match args.first().and_then(StepValue::as_enum) {
                None => 1.0,
                Some(p) => match p.trim_matches('.') {
                    "KILO" => 1e3,
                    "DECI" => 1e-1,
                    "CENTI" => 1e-2,
                    "MILLI" => 1e-3,
                    "MICRO" => 1e-6,
                    "NANO" => 1e-9,
                    _ => return None,
                },
            };
            let whole = if kind == Kind::Length { 1000.0 } else { 1.0 };
            Some(prefix * whole)
        }
        "CONVERSION_BASED_UNIT" => {
            let defined = args.get(1).and_then(StepValue::as_entity_ref);
            let defined = defined.and_then(|id| {
                components(file.get(id)?).find_map(|(_, args)| {
                    let count = args.iter().find_map(|v| match v {
                        StepValue::Typed { args, .. } => args.first()?.as_real(),
                        v => v.as_real(),
                    })?;
                    let base = args.iter().find_map(StepValue::as_entity_ref)?;
                    Some(count * size(file, base, kind, depth + 1)?)
                })
            });
            let name = args.first().and_then(StepValue::as_string);
            let named = match name.unwrap_or("").to_ascii_uppercase().as_str() {
                "INCH" | "IN" => Some(25.4),
                "FOOT" | "FT" => Some(304.8),
                "DEGREE" | "DEGREES" => Some(1f64.to_radians()),
                _ => None,
            };
            // Files round the number (0.01745329252); a known unit's is exact.
            match (defined, named) {
                (Some(d), Some(n)) if (d - n).abs() > 1e-6 * n => Some(d),
                (d, n) => n.or(d),
            }
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RADIAN: &str = "#1 = (NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($, .RADIAN.));\n";
    const DEGREE: &str =
        "#2 = PLANE_ANGLE_MEASURE_WITH_UNIT(PLANE_ANGLE_MEASURE(1.745329251994E-2), #1);\n\
         #3 = (CONVERSION_BASED_UNIT('DEGREE', #2) NAMED_UNIT(*) PLANE_ANGLE_UNIT());\n";
    const MILLIMETRE: &str = "#4 = (LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI., .METRE.));\n";
    const INCH: &str = "#5 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4), #4);\n\
         #6 = (CONVERSION_BASED_UNIT('INCH', #5) LENGTH_UNIT() NAMED_UNIT(*));\n";

    fn read(data: &str) -> StepFile {
        let whole = format!(
            "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''), '2;1');\nENDSEC;\nDATA;\n{data}ENDSEC;\nEND-ISO-10303-21;\n"
        );
        parse(whole.as_bytes()).unwrap()
    }

    fn context(units: &str) -> String {
        format!("#9 = (GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT(({units})) REPRESENTATION_CONTEXT('', '3'));\n")
    }

    /// A cone's half angle and an arc's ends, after reading.
    fn angles(file: &StepFile) -> Vec<f64> {
        fn numbers(v: &StepValue, out: &mut Vec<f64>) {
            match v {
                StepValue::List(l) | StepValue::Typed { args: l, .. } => {
                    l.iter().for_each(|v| numbers(v, out));
                }
                v => out.extend(v.as_real()),
            }
        }
        let mut out = Vec::new();
        numbers(&file.get(20).unwrap().args[3], &mut out);
        file.get(22).unwrap().args[2..4]
            .iter()
            .for_each(|v| numbers(v, &mut out));
        out
    }

    fn shapes(cone: f64, from: f64, to: f64) -> String {
        format!(
            "#20 = CONICAL_SURFACE('', #30, 2., {cone:?});\n#21 = CIRCLE('', #30, 2.);\n\
             #22 = TRIMMED_CURVE('', #21, (PARAMETER_VALUE({from:?})), (PARAMETER_VALUE({to:?})), .T., .PARAMETER.);\n\
             #23 = LINE('', #31, #32);\n\
             #24 = TRIMMED_CURVE('', #23, (PARAMETER_VALUE(0.)), (PARAMETER_VALUE(90.)), .T., .PARAMETER.);\n"
        )
    }

    #[test]
    fn angles_come_in_the_unit_the_file_uses() {
        let quarter = std::f64::consts::FRAC_PI_2;
        let want = [quarter / 2.0, 0.0, quarter];
        let close = |got: Vec<f64>| {
            assert_eq!(got.len(), 3);
            got.iter()
                .zip(want)
                .for_each(|(g, w)| assert!((g - w).abs() < 1e-12, "{got:?}"));
        };
        // The degree is defined from the radian, so both files hold a radian.
        let degrees = shapes(45.0, 0.0, 90.0);
        let file = read(&format!("{RADIAN}{DEGREE}{}{degrees}", context("#3")));
        close(angles(&file));
        // Along a line a parameter is no angle.
        let along = format!("{:?}", file.get(24).unwrap().args[3]);
        assert!(along.contains("90"), "{along}");
        close(angles(&read(&format!("{RADIAN}{DEGREE}{degrees}"))));

        let radians = shapes(quarter / 2.0, 0.0, quarter);
        let used = context("#1");
        close(angles(&read(&format!("{RADIAN}{radians}"))));
        close(angles(&read(&format!("{RADIAN}{DEGREE}{used}{radians}"))));
        close(angles(&read(&radians)));
    }

    #[test]
    fn lengths_come_in_the_unit_the_file_uses() {
        let mm = |data: String| length_unit_mm(&read(&data));
        assert_eq!(mm(format!("{MILLIMETRE}{INCH}{}", context("#6, #1"))), 25.4);
        assert_eq!(mm(format!("{MILLIMETRE}{INCH}")), 25.4);
        assert_eq!(mm(format!("{MILLIMETRE}{INCH}{}", context("#4"))), 1.0);
        assert_eq!(mm(MILLIMETRE.into()), 1.0);
        // An accuracy names the unit too, and defines nothing from it.
        let accuracy = "#7 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-6), #6, '', '');\n";
        assert_eq!(mm(format!("{MILLIMETRE}{INCH}{accuracy}")), 25.4);
        assert_eq!(mm(MILLIMETRE.replace(".MILLI.", "$")), 1000.0);
        assert_eq!(mm(MILLIMETRE.replace("MILLI", "CENTI")), 10.0);
        assert_eq!(mm(MILLIMETRE.replace("MILLI", "MICRO")), 1e-3);
        assert_eq!(mm(String::new()), 1.0);
        // Unnamed here, but its size is in the file.
        let own = INCH.replace("25.4", "2.0").replace("'INCH'", "'HALF'");
        assert_eq!(mm(format!("{MILLIMETRE}{own}")), 2.0);
    }
}
