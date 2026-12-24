//! `vcad export part.loon part.dxf`: the flat pattern of a bent part, with its
//! bend table and the measures to check it by.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use vcad_eval::sheet_chain::{flat_parts, flat_pattern, FlatPart};
use vcad_kernel::sheet_export::SheetExport;

/// What `vcad export` was asked for beside the two files.
#[derive(Debug, Clone, Default)]
pub struct FlatOptions {
    /// Name of the part, if there are several.
    pub part: Option<String>,
    /// K-factor of every bend of an ordinary solid.
    pub k_factor: Option<f64>,
    /// Smallest distance from a hole's edge to a bend (mm).
    pub hole_to_bend: Option<f64>,
}

impl FlatOptions {
    /// An option that has no effect is a mistake, so say so.
    pub fn refuse_for(&self, ext: &str) -> Result<()> {
        let given = [
            ("--part", self.part.is_some()),
            ("--k-factor", self.k_factor.is_some()),
            ("--hole-to-bend", self.hole_to_bend.is_some()),
        ];
        if let Some((flag, _)) = given.iter().find(|g| g.1) {
            bail!("{flag} is for flat patterns (.dxf), not for .{ext}");
        }
        Ok(())
    }
}

fn pick(parts: Vec<FlatPart>, wanted: Option<&str>) -> Result<FlatPart> {
    let names = parts.iter().map(|p| format!("'{}'", p.name));
    let names = names.collect::<Vec<_>>().join(", ");
    let mut found = parts
        .into_iter()
        .filter(|p| wanted.is_none_or(|w| p.name == w || format!("node {}", p.root) == w));
    match (found.next(), found.next(), wanted) {
        (Some(part), None, _) => Ok(part),
        (None, _, None) => bail!("the file has no part to unfold"),
        (None, _, Some(w)) => bail!("no part is called '{w}'; there are {names}"),
        (Some(_), Some(_), None) => {
            bail!("a flat pattern is of one part; name it with --part: {names}")
        }
        (Some(a), Some(b), Some(w)) => bail!(
            "several parts are called '{w}'; use --part 'node {}' or 'node {}'",
            a.root,
            b.root
        ),
    }
}

/// How near a hole may come to bend `i`, and who says so.
fn hole_limit(out: &SheetExport, i: usize, given: Option<f64>) -> (f64, String) {
    if let Some(mm) = given {
        return (mm, "--hole-to-bend".into());
    }
    if let Some((shop, mm)) = &out.shop_hole_limit {
        return (*mm, format!("{shop}, built-in shop data"));
    }
    (
        2.5 * out.thickness + out.bends[i].radius,
        "rule of thumb, 2.5 x thickness + inside radius; set your shop's with --hole-to-bend"
            .into(),
    )
}

/// The holes that are too close to a bend, one line each.
fn hole_warnings(out: &SheetExport, given: Option<f64>) -> Vec<String> {
    out.facts
        .holes
        .iter()
        .filter_map(|h| {
            let (limit, source) = hole_limit(out, h.bend, given);
            (h.distance + 1e-6 < limit).then(|| {
                format!(
                    "the hole at ({:.2}, {:.2}) is {:.2} mm from bend {}, less than {limit:.2} mm \
                     ({source}); bending can pull it out of shape",
                    h.at[0],
                    h.at[1],
                    h.distance,
                    h.bend + 1
                )
            })
        })
        .collect()
}

/// Everything there is to say about a flat pattern, for the terminal and for
/// the file beside the DXF.
fn report(name: &str, dxf: &str, out: &SheetExport, given: Option<f64>) -> String {
    let mut s = String::new();
    let [fx, fy, fz] = out.folded_size;
    let _ = writeln!(s, "flat pattern of '{name}', {dxf}, all sizes in mm");
    let _ = writeln!(
        s,
        "sheet        {:.3} thick, {}",
        out.thickness, out.material
    );
    let _ = writeln!(
        s,
        "flat size    {:.2} x {:.2}, measured in the DXF",
        out.facts.size[0], out.facts.size[1]
    );
    let _ = writeln!(
        s,
        "bent size    {fx:.2} x {fy:.2} x {fz:.2}, outside, along the part's X, Y and Z"
    );
    let _ = writeln!(
        s,
        "fold check   passed: the DXF folded back up is at most {:.3} off the part (limit {})",
        out.fold_off, out.fold_limit
    );
    if out.bends.is_empty() {
        s.push_str("bends        none\n");
        return s;
    }
    let [nx, ny, nz] = out.seen_from;
    let _ = writeln!(
        s,
        "drawn from   the side facing ({nx:.2}, {ny:.2}, {nz:.2}) in the part. up: folds toward \
         you as drawn, down: away from you"
    );
    s.push_str(
        "\nbend  direction  angle   inside radius  K-factor  allowance  middle of the bend in the DXF\n",
    );
    for (i, (b, line)) in out.bends.iter().zip(&out.facts.bends).enumerate() {
        let [[ax, ay], [bx, by]] = line.line;
        let _ = writeln!(
            s,
            "{:<4}  {:<9}  {:<6.2}  {:<13.2}  {:<8.3}  {:<9.3}  ({ax:.2}, {ay:.2}) to ({bx:.2}, {by:.2})",
            i + 1,
            if line.up { "up" } else { "down" },
            b.angle.to_degrees(),
            b.radius,
            b.k_factor,
            b.allowance,
        );
    }
    s.push_str("angle: how far the sheet is bent from flat, in degrees\n");
    let mut sources: Vec<&str> = out
        .bends
        .iter()
        .map(|b| b.k_factor_source.trim_start_matches("measured:"))
        .collect();
    sources.sort_unstable();
    sources.dedup();
    let _ = writeln!(s, "K-factor from: {}", sources.join(", "));
    if sources
        .iter()
        .any(|&k| k != "manual" && !k.starts_with("shop:"))
    {
        s.push_str(
            "  It was not given. The flat's length depends on it, and the fold check can't tell: \
             use the shop's own value.\n",
        );
    }
    let warnings = hole_warnings(out, given);
    if out.facts.holes.is_empty() {
        return s;
    }
    let mut limits: Vec<String> = Vec::new();
    for h in &out.facts.holes {
        let (mm, source) = hole_limit(out, h.bend, given);
        let line = format!("{mm:.2} ({source})");
        if !limits.contains(&line) {
            limits.push(line);
        }
    }
    let _ = writeln!(
        s,
        "holes: {} of {} too close to a bend. Limit from the hole's edge to the start of the bend: {}",
        warnings.len(),
        out.facts.holes.len(),
        limits.join(" or ")
    );
    s
}

/// Write the DXF of one part and its bend table beside it.
pub fn export_dxf(doc: &vcad_ir::Document, output: &Path, options: &FlatOptions) -> Result<()> {
    let positive = |flag: &str, x: Option<f64>, max: f64| match x {
        Some(x) if !(x >= 0.0 && x <= max) => bail!("{flag} {x} is not between 0 and {max}"),
        _ => Ok(()),
    };
    positive("--k-factor", options.k_factor, 1.0)?;
    positive("--hole-to-bend", options.hole_to_bend, 1000.0)?;
    let parts = flat_parts(doc).map_err(anyhow::Error::msg)?;
    let part = pick(parts, options.part.as_deref())?;
    let out = flat_pattern(doc, &part, options.k_factor)
        .map_err(|why| anyhow::anyhow!("no flat pattern for '{}': {why}", part.name))?;
    let file = output.file_name().unwrap_or_default().to_string_lossy();
    let mut text = report(&part.name, &file, &out, options.hole_to_bend);
    let table: PathBuf = output.with_extension("bends.txt");
    let warnings: Vec<String> = out
        .warnings
        .iter()
        .cloned()
        .chain(hole_warnings(&out, options.hole_to_bend))
        .collect();
    print!("{text}");
    for w in &warnings {
        eprintln!("warning: {w}");
        let _ = writeln!(text, "warning: {w}");
    }
    std::fs::write(output, &out.dxf)?;
    std::fs::write(&table, text)?;
    println!(
        "Exported flat pattern to {}, bend table to {}",
        output.display(),
        table.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;
    use vcad_kernel::Solid;

    fn doc(source: &str) -> vcad_ir::Document {
        vcad_loon::eval_vcad(source, None).unwrap()
    }

    fn export(source: &str, options: &FlatOptions) -> Result<(String, String)> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("part.dxf");
        let result = export_dxf(&doc(source), &file, options);
        let read = |f: &str| std::fs::read_to_string(dir.path().join(f));
        if result.is_err() {
            assert!(read("part.dxf").is_err() && read("part.bends.txt").is_err());
        }
        result?;
        Ok((read("part.dxf")?, read("part.bends.txt")?))
    }

    fn only(source: &str, k_factor: Option<f64>) -> SheetExport {
        let doc = doc(source);
        flat_pattern(&doc, &flat_parts(&doc).unwrap()[0], k_factor).unwrap()
    }

    /// Outside size and volume of the STEP file `vcad export` writes.
    fn step(source: &str) -> ([f64; 3], f64) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("part.step");
        crate::write_step(&doc(source), &file).unwrap();
        let solid = Solid::from_step_buffer(&std::fs::read(file).unwrap()).unwrap();
        let (lo, hi) = solid.bounding_box();
        ([0, 1, 2].map(|i| hi[i] - lo[i]), solid.volume())
    }

    fn close(what: &str, a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() < tol, "{what}: {a} instead of {b}");
    }

    /// A U with holes in both flanges: thickness, inside radius, K-factor.
    const PLATES: [(f64, f64, f64); 5] = [
        (4.0, 4.0, 0.435),
        (2.0, 2.0, 0.44),
        (3.0, 4.5, 0.42),
        (4.5, 6.75, 0.42),
        (8.0, 12.0, 0.42),
    ];

    fn u(t: f64, r: f64, k: f64) -> String {
        format!(
            r#"[let part [pipe [sheet-base-flange-rect 120.0 60.0 {t:?} "steel-mild"]
                 [sheet-edge-flange-at 0 1 70.0 90.0 {r:?} "up" {k:?}]
                 [sheet-edge-flange-at 0 3 70.0 90.0 {r:?} "up" {k:?}]
                 [sheet-hole 1 30.0 50.0 9.0] [sheet-hole 2 30.0 50.0 9.0]]]
               "#
        )
    }

    #[test]
    fn drawn_as_sheet_metal_and_as_a_solid_the_sizes_are_those_worked_out_by_hand() {
        for (t, r, k) in PLATES {
            let bend = FRAC_PI_2 * (r + k * t);
            let long = 120.0 + 2.0 * (bend + 70.0);
            let bent = [120.0 + 2.0 * (r + t), 60.0, 70.0 + r + t];
            let holes = 2.0 * std::f64::consts::PI * 4.5 * 4.5 * t;
            let quarter = FRAC_PI_2 * (r + 0.5 * t) * t * 60.0;
            let volume = (120.0 + 140.0) * 60.0 * t + 2.0 * quarter - holes;

            let drawn = u(t, r, k) + "[root part \"steel-mild\"]";
            // One more hole, cut into the solid: no longer a sheet-metal part.
            let cut = u(t, r, k)
                + "[root [difference [translate 60.0 30.0 -50.0 [cylinder 5.0 100.0]] part] \"steel-mild\"]";
            for (what, source, given) in [("drawn", drawn, None), ("solid", cut, Some(k))] {
                let what = format!("{what}, t {t}");
                let out = only(&source, given);
                let [a, b] = out.facts.size;
                close(&what, a.max(b), long, 0.05);
                close(&what, a.min(b), 60.0, 0.01);
                for i in 0..3 {
                    // A folded solid has a step of 0.02 mm at each bend.
                    close(&what, out.folded_size[i], bent[i], 0.05);
                }
                assert!(out.fold_off < 0.1);
                assert_eq!(out.bends.len(), 2);
                assert_eq!(out.facts.holes.len(), 2 + usize::from(given.is_some()));
                for b in &out.bends {
                    close(&what, b.radius, r, 0.03);
                    close(&what, b.angle, FRAC_PI_2, 1e-3);
                    assert_eq!((b.k_factor, b.k_factor_source.as_str()), (k, "manual"));
                }
                // 50 mm out, less the hole's radius.
                let near = |h: &&vcad_kernel::vcad_kernel_sheet::HoleAtBend| {
                    (h.distance - 45.5).abs() < 0.05
                };
                assert_eq!(out.facts.holes.iter().filter(near).count(), 2, "{what}");

                let (size, is) = step(&source);
                let extra = if given.is_some() {
                    std::f64::consts::PI * 25.0 * t
                } else {
                    0.0
                };
                for i in 0..3 {
                    close(&what, size[i], bent[i], 0.05);
                }
                close(&what, is / (volume - extra), 1.0, 0.002);
            }
        }
    }

    #[test]
    fn the_bend_table_says_what_was_used() {
        let source = u(4.0, 4.0, 0.435) + "[root part \"steel-mild\"]";
        let (dxf, table) = export(&source, &FlatOptions::default()).unwrap();
        assert!(dxf.contains("BEND_DOWN") && dxf.ends_with("EOF\n"));
        for part in [
            "4.000 thick, steel-mild",
            "down       90.00",
            "0.435",
            "K-factor from: manual",
            "facing (0.00, 0.00, 1.00)",
            "bent size    136.00 x 60.00 x 78.00",
            "fold check   passed",
        ] {
            assert!(table.contains(part), "{part} is not in\n{table}");
        }
        assert!(!table.contains("was not given"));
        // Without one the table says where it was taken from.
        let guess = source.replace("0.435", "0.0");
        let (_, table) = export(&guess, &FlatOptions::default()).unwrap();
        assert!(
            table.contains("K-factor from: builtin:steel-mild/") && table.contains("not given")
        );
    }

    #[test]
    fn a_hole_too_close_to_a_bend_is_a_warning_with_its_limit() {
        // In the flange, 15 mm from the bend to the hole's edge; in the base 6.
        let source = r#"[let part [pipe [sheet-base-flange-rect 120.0 60.0 2.0 "steel-mild"]
              [sheet-edge-flange-at 0 1 40.0 90.0 2.0 "up" 0.44]
              [sheet-hole 1 30.0 20.0 10.0] [sheet-hole 0 110.0 30.0 8.0]]]
            [root part "steel-mild"]"#;
        let warnings = |given| hole_warnings(&only(source, None), given);
        let by_rule = warnings(None);
        assert_eq!(by_rule.len(), 1, "{by_rule:?}");
        assert!(by_rule[0].contains("6.00 mm from bend 1, less than 7.00 mm (rule of thumb"));
        assert_eq!(warnings(Some(5.9)).len(), 0);
        let both = warnings(Some(15.1));
        assert_eq!(both.len(), 2);
        assert!(both.iter().all(|w| w.contains("15.10 mm (--hole-to-bend)")));
        let given = FlatOptions {
            hole_to_bend: Some(15.1),
            ..Default::default()
        };
        let (_, table) = export(source, &given).unwrap();
        assert_eq!(table.matches("warning: the hole at").count(), 2);
    }

    #[test]
    fn a_named_shop_sets_radius_k_and_limit_in_the_flat_and_in_the_solid() {
        let source = r#"[let part [pipe
              [sheet-base-flange-rect-shop 100.0 60.0 1.6 "al-5052" "sendcutsend"]
              [sheet-edge-flange "east" 40.0 90.0] [sheet-hole 1 30.0 5.0 6.0]]]
            [root part "al-5052"]"#;
        let out = only(source, None);
        assert!(out.bends[0].k_factor_source.starts_with("shop:"));
        assert!((out.bends[0].radius - 0.89).abs() < 0.02, "{:?}", out.bends);
        let (size, _) = step(source);
        for i in 0..3 {
            close("size", size[i], out.folded_size[i], 0.05);
        }
        let warning = hole_warnings(&out, None).remove(0);
        assert!(warning.contains("built-in shop data"), "{warning}");
    }

    #[test]
    fn several_parts_need_a_name() {
        let source = r#"[root-named [cube 60.0 40.0 2.0] "al-soft" "plate"]
            [root-named [cube 10.0 10.0 10.0] "al-soft" "block"]
            [root-named [translate 0.0 90.0 0.0 [cylinder 9.0 1.0]] "al-soft" "disc"]"#;
        let ask = |part: Option<&str>| {
            export(
                source,
                &FlatOptions {
                    part: part.map(String::from),
                    ..Default::default()
                },
            )
        };
        let why = ask(None).unwrap_err().to_string();
        assert!(why.contains("--part: 'plate', 'block', 'disc'"), "{why}");
        let why = ask(Some("lid")).unwrap_err().to_string();
        assert!(why.contains("no part is called 'lid'"), "{why}");
        assert!(ask(Some("plate")).unwrap().1.contains("60.00 x 40.00"));
        assert!(ask(Some("disc")).unwrap().0.contains("0\nLWPOLYLINE"));
    }

    #[test]
    fn what_can_not_be_a_flat_pattern_leaves_no_file() {
        let none = FlatOptions::default();
        let refuse = |source: &str, options: &FlatOptions, says: &str| {
            let why = export(source, options).unwrap_err().to_string();
            assert!(why.contains(says), "{why}");
        };
        refuse("[root [sphere 10.0] \"al-soft\"]", &none, "no flat pattern");
        let hem = r#"[let part [pipe [sheet-base-flange-rect 60.0 40.0 1.0 "al-soft"]
            [sheet-hem "north" 8.0]]] [root part "al-soft"]"#;
        refuse(hem, &none, "hem");
        let k = |k| FlatOptions {
            k_factor: Some(k),
            ..Default::default()
        };
        let drawn = u(2.0, 2.0, 0.44) + "[root part \"steel-mild\"]";
        refuse(&drawn, &k(0.4), "each bend has its own K-factor");
        refuse(
            "[root [cube 60.0 40.0 2.0] \"al-soft\"]",
            &k(4.4),
            "not between 0 and 1",
        );
        assert!(k(0.4).refuse_for("stl").is_err());
        assert!(none.refuse_for("stl").is_ok());
    }
}
