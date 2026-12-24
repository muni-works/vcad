//! `vcad export part.loon part.dxf`: the flat pattern of a bent part, with its
//! bend table and the measures to check it by.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use vcad_eval::sheet_chain::{flat_parts, flat_pattern, FlatPart};
use vcad_kernel::sheet_export::{edge_hole_text, ExportBend, SheetExport};
use vcad_kernel::vcad_kernel_sheet::{bend_limit, BendLimit, DrawnCountersink};

/// What `vcad export` was asked for beside the two files.
#[derive(Debug, Clone, Default)]
pub struct FlatOptions {
    /// Name of the part, if there are several.
    pub part: Option<String>,
    /// K-factor of every bend of an ordinary solid.
    pub k_factor: Option<f64>,
    /// Smallest distance from a hole's edge to a bend (mm).
    pub hole_to_bend: Option<f64>,
    /// Side a flat plate is drawn from: x, y or z with its sign.
    pub from: Option<String>,
}

impl FlatOptions {
    /// An option that has no effect is a mistake, so say so.
    pub fn refuse_for(&self, ext: &str) -> Result<()> {
        let given = [
            ("--part", self.part.is_some()),
            ("--k-factor", self.k_factor.is_some()),
            ("--hole-to-bend", self.hole_to_bend.is_some()),
            ("--from", self.from.is_some()),
        ];
        if let Some((flag, _)) = given.iter().find(|g| g.1) {
            bail!("{flag} is for flat patterns (.dxf), not for .{ext}");
        }
        Ok(())
    }
}

fn side(name: &str) -> Result<[f64; 3]> {
    Ok(match name {
        "+x" | "x" => [1.0, 0.0, 0.0],
        "-x" => [-1.0, 0.0, 0.0],
        "+y" | "y" => [0.0, 1.0, 0.0],
        "-y" => [0.0, -1.0, 0.0],
        "+z" | "z" => [0.0, 0.0, 1.0],
        "-z" => [0.0, 0.0, -1.0],
        _ => bail!("--from {name} is not one of +x, -x, +y, -y, +z, -z"),
    })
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

/// Everything the shop or the author should look at, one line each.
fn warnings(out: &SheetExport, given: Option<f64>) -> Vec<String> {
    let mut all = out.warnings.clone();
    let limit = bend_limit(&out.material, out.thickness);
    for (i, b) in out.bends.iter().enumerate() {
        let Some(limit) = &limit else {
            break;
        };
        let (n, r, t) = (i + 1, b.radius, out.thickness);
        // Radii measured on a solid are up to 0.02 mm off.
        if r < limit.radius - 0.03 {
            all.push(format!(
                "bend {n}: the inside radius of {r:.2} is below the usual minimum of {:.2} for {} \
                 at {t:.2} thick ({}{}); it can crack",
                limit.radius,
                limit.material,
                limit.source,
                if limit.beyond_table {
                    ", which ends at 3.2 thick: this sheet needs more"
                } else {
                    ""
                },
            ));
        } else if limit.beyond_table && limit.material.ends_with("-T6") {
            all.push(format!(
                "bend {n}: no minimum radius is known for {} at {t:.2} thick; {} ends at 3.2. It \
                 cracks easily when bent: ask the shop",
                limit.material, limit.source
            ));
        }
    }
    for h in &out.facts.holes {
        let Some((bend, distance)) = h.bend else {
            continue;
        };
        let (limit, source) = hole_limit(out, bend, given);
        if distance + 1e-6 < limit {
            all.push(format!(
                "the hole at ({:.2}, {:.2}) is {distance:.2} from bend {}, less than {limit:.2} \
                 ({source}); bending can pull it out of shape",
                h.at[0],
                h.at[1],
                bend + 1
            ));
        }
    }
    all
}

/// Different texts, in the order they first come.
fn distinct(texts: impl Iterator<Item = String>) -> Vec<String> {
    let mut all = Vec::new();
    for t in texts {
        if !all.contains(&t) {
            all.push(t);
        }
    }
    all
}

/// Everything there is to say about a flat pattern, for the terminal and for
/// the file beside the DXF.
fn report(name: &str, dxf: &str, out: &SheetExport, given: Option<f64>) -> String {
    let mut s = String::new();
    let limit = bend_limit(&out.material, out.thickness);
    let _ = writeln!(s, "flat pattern of '{name}', {dxf}, all sizes in mm");
    let _ = writeln!(s, "thickness    {:.3}", out.thickness);
    let material = match (out.material.as_str(), &limit) {
        ("", _) => "not named in the part".into(),
        (m, Some(l)) if l.assumed => format!(
            "{m} (no alloy with its temper: name it in the order; treated as {} here)",
            l.material
        ),
        (m, _) => m.to_string(),
    };
    let _ = writeln!(s, "material     {material}");
    let _ = writeln!(
        s,
        "flat size    {:.2} x {:.2}, measured in the DXF",
        out.facts.size[0], out.facts.size[1]
    );
    let [x, y, z] = out.folded_size;
    let what = if out.bends.is_empty() {
        "part size"
    } else {
        "bent size"
    };
    let _ = writeln!(
        s,
        "{what}    {x:.2} x {y:.2} x {z:.2}, outside, along the part's X, Y and Z"
    );
    let _ = writeln!(
        s,
        "fold check   passed: the DXF{} is at most {:.3} off the part (limit {})",
        if out.bends.is_empty() {
            ""
        } else {
            " folded back up"
        },
        out.fold_off,
        out.fold_limit
    );
    let [nx, ny, nz] = out.seen_from;
    let _ = writeln!(
        s,
        "drawn from   the side facing ({nx:.2}, {ny:.2}, {nz:.2}) in the part{}",
        if out.bends.is_empty() {
            ""
        } else {
            ". up: folds toward you as drawn, down: away from you"
        }
    );
    if out.bends.is_empty() {
        s.push_str("bends        none\n");
    } else {
        bend_table(&mut s, out, limit.as_ref());
    }
    if !out.edge_holes.is_empty() {
        let _ = writeln!(
            s,
            "\nin the edge  {} hole(s) or groove(s), not in the DXF, to be made after cutting. Places and \
             directions in the part, depth along the axis without a drill's tip:",
            out.edge_holes.len()
        );
        for hole in &out.edge_holes {
            let _ = writeln!(s, "  {}", edge_hole_text(hole));
        }
    }
    if out.facts.holes.is_empty() {
        s.push_str("\nholes        none\n");
        return s;
    }
    let bent = !out.bends.is_empty();
    let _ = writeln!(
        s,
        "\nhole  size             middle in the DXF{}",
        if bent {
            "     edge to the nearest bend"
        } else {
            ""
        }
    );
    for (i, h) in out.facts.holes.iter().enumerate() {
        let size = if h.round {
            format!("diameter {:.2}", h.size[0])
        } else {
            format!("{:.2} x {:.2}", h.size[0], h.size[1])
        };
        let at = format!("({:.2}, {:.2})", h.at[0], h.at[1]);
        let line = match h.bend {
            Some((bend, d)) => format!(
                "{:<4}  {size:<15}  {at:<20}  {d:.2} to bend {}",
                i + 1,
                bend + 1
            ),
            None => format!("{:<4}  {size:<15}  {at}", i + 1),
        };
        let _ = writeln!(s, "{line}");
    }
    countersink_table(&mut s, out);
    let limits = distinct(out.facts.holes.iter().filter_map(|h| {
        let (mm, source) = hole_limit(out, h.bend?.0, given);
        Some(format!("{mm:.2} ({source})"))
    }));
    if !limits.is_empty() {
        let _ = writeln!(
            s,
            "smallest distance from a hole's edge to the start of a bend: {}",
            limits.join(" or ")
        );
    }
    s
}

/// The countersinks, each with the number of its hole in the list above it.
fn countersink_table(s: &mut String, out: &SheetExport) {
    if out.countersinks.is_empty() {
        return;
    }
    s.push_str(
        "\ncountersinks, to be made after cutting. The holes above are the through holes. front: the \
         side the drawing shows, back: the other one\n\
         hole  side   face in the part      large diameter  angle   through  cone depth  straight bore above the cone\n",
    );
    let number = |c: &DrawnCountersink| {
        let far = |h: &[f64; 2]| (h[0] - c.at[0]).hypot(h[1] - c.at[1]);
        let holes = out.facts.holes.iter().enumerate();
        let nearest = holes.min_by(|(_, a), (_, b)| far(&a.at).total_cmp(&far(&b.at)));
        nearest.map_or(0, |(i, _)| i + 1)
    };
    let mut rows: Vec<_> = out.countersinks.iter().map(|c| (number(c), c)).collect();
    rows.sort_by_key(|(number, c)| (*number, !c.front));
    for (number, c) in rows {
        let n = c.sink.normal;
        let face = format!("({:.2}, {:.2}, {:.2})", n.x + 0.0, n.y + 0.0, n.z + 0.0);
        let bore = match c.sink.sunk {
            0.0 => "none".into(),
            deep => format!("{deep:.2} deep"),
        };
        let _ = writeln!(
            s,
            "{number:<4}  {:<5}  {face:<20}  {:<14.2}  {:<6.1}  {:<7.2}  {:<10.2}  {bore}",
            if c.front { "front" } else { "back" },
            c.sink.width,
            c.sink.angle.to_degrees(),
            c.sink.hole,
            c.sink.cone,
        );
    }
}

fn bend_table(s: &mut String, out: &SheetExport, limit: Option<&BendLimit>) {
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
    let radii = distinct(out.bends.iter().map(|b| b.radius_source.clone()));
    let _ = writeln!(s, "radius from: {}", radii.join(", "));
    let _ = match limit {
        Some(l) => writeln!(
            s,
            "  usual minimum: {}{:.2} for {} ({})",
            if l.beyond_table { "more than " } else { "" },
            l.radius,
            l.material,
            l.source
        ),
        None => writeln!(
            s,
            "  no usual minimum is known for this material: ask the shop"
        ),
    };
    let sources = distinct(out.bends.iter().map(|b| match b.k_factor_source.as_str() {
        "manual" => "given by hand".into(),
        k => match k.strip_prefix("builtin:") {
            Some(row) => format!("vcad's built-in table, row {row}"),
            None => k.trim_start_matches("measured:").into(),
        },
    }));
    let _ = writeln!(s, "K-factor from: {}", sources.join(", "));
    let own =
        |b: &ExportBend| b.k_factor_source == "manual" || b.k_factor_source.starts_with("shop:");
    if !out.bends.iter().all(own) {
        s.push_str(
            "  Replace it with the shop's own value: the flat's length depends on it, and the fold \
             check can't find a wrong one.\n",
        );
    }
}

/// Write the DXF of one part and its bend table beside it.
pub fn export_dxf(doc: &vcad_ir::Document, output: &Path, options: &FlatOptions) -> Result<()> {
    let positive = |flag: &str, x: Option<f64>, max: f64| match x {
        Some(x) if !(x >= 0.0 && x <= max) => bail!("{flag} {x} is not between 0 and {max}"),
        _ => Ok(()),
    };
    positive("--k-factor", options.k_factor, 1.0)?;
    positive("--hole-to-bend", options.hole_to_bend, 1000.0)?;
    let from = options.from.as_deref().map(side).transpose()?;
    let parts = flat_parts(doc).map_err(anyhow::Error::msg)?;
    let part = pick(parts, options.part.as_deref())?;
    let out = flat_pattern(doc, &part, options.k_factor, from)
        .map_err(|why| anyhow::anyhow!("no flat pattern for '{}': {why}", part.name))?;
    let file = output.file_name().unwrap_or_default().to_string_lossy();
    let mut text = report(&part.name, &file, &out, options.hole_to_bend);
    let table: PathBuf = output.with_extension("bends.txt");
    print!("{text}");
    for w in &warnings(&out, options.hole_to_bend) {
        eprintln!("warning: {w}");
        let _ = writeln!(text, "warning: {w}");
    }
    std::fs::write(output, &out.dxf)?;
    std::fs::write(&table, text)?;
    println!(
        "Exported flat pattern to {}, its sizes to {}",
        output.display(),
        table.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;
    use vcad_kernel::vcad_kernel_sheet::EdgeHole;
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
        flat_pattern(&doc, &flat_parts(&doc).unwrap()[0], k_factor, None).unwrap()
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
                let holes = out.facts.holes.iter().filter_map(|h| h.bend);
                let near = holes.filter(|b| (b.1 - 45.5).abs() < 0.05);
                assert_eq!(near.count(), 2, "{what}");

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
            "thickness    4.000",
            "material     steel-mild",
            "radius from: given in the part",
            "usual minimum: 2.00",
            "diameter 9.00",
            "45.50 to bend 1",
            "down       90.00",
            "0.435",
            "K-factor from: given by hand",
            "facing (0.00, 0.00, 1.00)",
            "bent size    136.00 x 60.00 x 78.00",
            "fold check   passed",
        ] {
            assert!(table.contains(part), "{part} is not in\n{table}");
        }
        assert!(!table.contains("Replace it"));
        // Without one the table says where it was taken from.
        let guess = source.replace("0.435", "0.0");
        let (_, table) = export(&guess, &FlatOptions::default()).unwrap();
        assert!(table.contains("built-in table, row steel-mild/") && table.contains("Replace it"));
    }

    #[test]
    fn a_hole_too_close_to_a_bend_is_a_warning_with_its_limit() {
        // In the flange, 15 mm from the bend to the hole's edge; in the base 6.
        let source = r#"[let part [pipe [sheet-base-flange-rect 120.0 60.0 2.0 "steel-mild"]
              [sheet-edge-flange-at 0 1 40.0 90.0 2.0 "up" 0.44]
              [sheet-hole 1 30.0 20.0 10.0] [sheet-hole 0 110.0 30.0 8.0]]]
            [root part "steel-mild"]"#;
        let ask = |given| warnings(&only(source, None), given);
        let by_rule = ask(None);
        assert_eq!(by_rule.len(), 1, "{by_rule:?}");
        assert!(by_rule[0].contains("6.00 from bend 1, less than 7.00 (rule of thumb"));
        assert_eq!(ask(Some(5.9)).len(), 0);
        let both = ask(Some(15.1));
        assert_eq!(both.len(), 2);
        assert!(both.iter().all(|w| w.contains("15.10 (--hole-to-bend)")));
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
        // The shop's radius is below the usual minimum: both are said.
        let all = warnings(&out, None);
        assert!(all[0].contains("0.89 is below the usual minimum of 1.60"));
        assert!(all[1].contains("built-in shop data"), "{all:?}");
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

    #[test]
    fn a_flat_plate_has_its_sizes_and_holes_and_the_same_check() {
        // 7075 as an ordinary solid: round holes, a window, far from the origin.
        let source = r#"[let plate [cube 160.0 90.0 6.35]]
            [let hole [translate 20.0 30.0 -5.0 [cylinder 3.3 20.0]]]
            [let window [translate 60.0 40.0 -5.0 [cube 40.0 12.0 20.0]]]
            [root-named [translate 500.0 200.0 80.0 [difference window [difference hole plate]]]
              "7075-T6" "plate"]"#;
        let (dxf, text) = export(source, &FlatOptions::default()).unwrap();
        assert_eq!(dxf.matches("0\nCIRCLE").count(), 1);
        for part in [
            "thickness    6.350",
            "material     7075-T6\n",
            "part size    160.00 x 90.00 x 6.35",
            "fold check   passed",
            "bends        none",
            "diameter 6.60",
        ] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        assert!(text.contains("40.00 x 12.00") || text.contains("12.00 x 40.00"));
        assert!(!text.contains("warning") && !text.contains("K-factor"));
        // Not cut right through, so no laser can make it.
        for cut in [
            "[translate 20.0 30.0 5.0 [cylinder 3.3 20.0]]",
            "[translate 20.0 30.0 4.0 [cone 3.0 6.0 3.0]]",
            "[translate 20.0 30.0 5.0 [cone 3.0 23.0 2.0]]",
        ] {
            let source = format!("[root [difference {cut} [cube 160.0 90.0 6.35]] \"7075-T6\"]");
            let why = export(&source, &FlatOptions::default()).unwrap_err();
            assert!(why.to_string().contains("no flat pattern"), "{why}");
        }
        // The same in a bent part, from both sides and in the flange.
        for cut in [
            "[translate 40.0 -0.5 25.0 [rotate -90.0 0.0 0.0 [cone 6.0 3.0 3.0]]]",
            "[translate 40.0 8.5 25.0 [rotate 90.0 0.0 0.0 [cone 6.0 3.0 3.0]]]",
            "[translate 120.5 60.0 25.0 [rotate 0.0 -90.0 0.0 [cone 6.0 3.0 3.0]]]",
            "[translate 40.0 -0.5 25.0 [rotate -90.0 0.0 0.0 [cone 9.0 1.0 2.0]]]",
        ] {
            let source = format!(
                "[let l [extrude 0 0 50 [sketch 0 0 0 1 0 0 0 1 0
                  #[[line 0 0 100 0] [arc 100 0 120 20 100 20 true] [line 120 20 120 100]
                    [line 120 100 112 100] [line 112 100 112 20] [arc 112 20 100 8 100 20 false]
                    [line 100 8 0 8] [line 0 8 0 0]]]]] [root [difference {cut} l] \"steel\"]"
            );
            let why = export(&source, &FlatOptions::default()).unwrap_err();
            assert!(why.to_string().contains("no flat pattern"), "{why}");
        }
    }

    #[test]
    fn a_radius_too_small_for_the_temper_is_a_warning() {
        let ask = |material: &str, t: f64, r: f64| {
            let source = format!(
                r#"[let part [pipe [sheet-base-flange-rect 120.0 60.0 {t:?} "{material}"]
                     [sheet-edge-flange-at 0 1 40.0 90.0 {r:?} "up" 0.42]]] [root part "{material}"]"#
            );
            warnings(&only(&source, None), None)
        };
        let tight = ask("6061-T6", 3.0, 3.0);
        assert!(tight.len() == 1 && tight[0].contains("usual minimum of 7.50 for 6061-T6"));
        assert!(ask("7075-T6", 2.0, 8.0)[0].contains("usual minimum of 12.00 for 7075-T6"));
        // Thicker than the table: never without a word for T6.
        assert!(ask("7075-T6", 6.0, 30.0)[0].contains("needs more"));
        assert!(ask("6061-T6", 6.0, 30.0)[0].contains("ask the shop"));
        assert_eq!(ask("6061-T6", 3.0, 7.5), [""; 0]);
        assert_eq!(ask("5052-H32", 4.0, 6.0), [""; 0]);
        assert_eq!(ask("steel-mild", 2.0, 2.0), [""; 0]);
    }

    #[test]
    fn a_plate_is_drawn_from_its_upper_side_or_the_one_asked_for() {
        // Three holes that tell every turned or mirrored drawing apart.
        let solid = r#"[let hole [fn [x y] [translate x y -5.0 [cylinder 2.0 20.0]]]]
            [root PLACE [difference [union [hole 10.0 10.0] [union [hole 90.0 10.0] [hole 10.0 45.0]]]
              [cube 100.0 60.0 4.0]] "steel"]"#;
        let sheet = r#"[root PLACE [pipe [sheet-base-flange-rect 100.0 60.0 4.0 "steel-mild"]
            [sheet-hole 0 10.0 10.0 4.0] [sheet-hole 0 90.0 10.0 4.0] [sheet-hole 0 10.0 45.0 4.0]]
            "steel"]"#;
        let place = |source: &str, by: &str| match by {
            "" => source.replace("PLACE ", ""),
            by => source.replace("PLACE ", &format!("[{by} ")).replacen(
                "] \"steel\"]",
                "]] \"steel\"]",
                1,
            ),
        };
        let look = |source: &str, from: Option<&str>| {
            let options = FlatOptions {
                from: from.map(Into::into),
                ..Default::default()
            };
            let doc = doc(source);
            let side = options.from.as_deref().map(side).transpose().unwrap();
            let out = flat_pattern(&doc, &flat_parts(&doc).unwrap()[0], None, side).unwrap();
            let mut at: Vec<_> = out
                .facts
                .holes
                .iter()
                .map(|h| h.at.map(|x| x.round() as i32))
                .collect();
            at.sort();
            let (dxf, text) = export(source, &options).unwrap();
            let said = out.seen_from.map(|x| format!("{x:.4}")).join(", ");
            assert!(dxf.contains(&format!("drawn from the side facing ({said}) in the part.")));
            assert!(text.contains("drawn from   the side facing"));
            (out.seen_from.map(|x| x.round() as i32), at)
        };
        for source in [solid, sheet] {
            let up = ([0, 0, 1], vec![[10, 10], [10, 45], [90, 10]]);
            assert_eq!(look(&place(source, ""), None), up);
            assert_eq!(look(&place(source, ""), Some("+z")), up);
            // From below, X stays and Y turns over.
            let down = ([0, 0, -1], vec![[10, -45], [10, -10], [90, -10]]);
            assert_eq!(look(&place(source, ""), Some("-z")), down);
        }
        // Turned over in the part, it is again seen from +Z.
        let over = ([0, 0, 1], vec![[10, -45], [10, -10], [90, -10]]);
        assert_eq!(look(&place(solid, "rotate 180.0 0.0 0.0"), None), over);
        // Upright: part (x, y, z) is now (x, -z, y), and from +Y the drawing's
        // Y is the part's -Z.
        let upright = place(solid, "rotate 90.0 0.0 0.0");
        assert_eq!(
            look(&upright, None),
            ([0, 1, 0], vec![[10, -45], [10, -10], [90, -10]])
        );
        assert_eq!(
            look(&upright, Some("-y")),
            ([0, -1, 0], vec![[10, 10], [10, 45], [90, 10]])
        );

        let from = |f: &str| FlatOptions {
            from: Some(f.into()),
            ..Default::default()
        };
        let why = export(&place(solid, ""), &from("+x")).unwrap_err();
        assert!(
            why.to_string().contains("can't be drawn from (1, 0, 0)"),
            "{why}"
        );
        assert!(export(&place(solid, ""), &from("up")).is_err());
        assert!(
            export(L_BENT, &from("+z")).is_err(),
            "a bent part has its base panel"
        );
    }

    /// Plain L drawn as sheet metal.
    const L_BENT: &str = r#"[let part [pipe [sheet-base-flange-rect 60.0 40.0 2.0 "steel-mild"]
        [sheet-edge-flange-at 0 1 30.0 90.0 2.0 "up" 0.42]]] [root part "steel-mild"]"#;

    #[test]
    fn a_hole_that_stops_short_is_named() {
        let source = r#"[let hole [fn [x l] [translate x 30.0 -1.0 [cylinder 3.0 l]]]]
            [let csk [translate 50.0 10.0 5.0 [cone 1.0 4.0 3.0]]]
            [root [difference [union csk [union [hole 40.0 12.0] [union [hole 10.0 6.0] [hole 25.0 4.5]]]]
              [cube 60.0 50.0 6.0]] "steel"]"#;
        let why = export(source, &FlatOptions::default())
            .unwrap_err()
            .to_string();
        for part in [
            "2 hole(s) or pocket(s) don't go through: ",
            "1.00 mm left at (10.00, ",
            "2.50 mm left at (25.00, 30.00, 3.50)",
            "1 countersink(s), chamfer(s) or other sloped cut(s): (50.00, 10.00, ",
        ] {
            assert!(why.contains(part), "{part} is not in: {why}");
        }
    }

    #[test]
    fn holes_drilled_into_the_edge_are_named_and_stay_out_of_the_dxf() {
        let plate = |cut: &str| {
            format!(
                r#"[let into [fn [x r] [translate x -1.0 4.0 [rotate -90.0 0.0 0.0 [cylinder r 17.0]]]]]
                [let tilted [translate 90.0 -1.0 4.0 [rotate 0.0 0.0 10.0 [rotate -90.0 0.0 0.0 [cylinder 1.65 17.0]]]]]
                [root [difference {cut} [cube 120.0 60.0 8.0]] "7075-T6"]"#
            )
        };
        let ask = |cut: &str| export(&plate(cut), &FlatOptions::default());
        let (dxf, text) = ask("[union [into 30.0 1.65] tilted]").unwrap();
        assert!(!dxf.contains("CIRCLE") && dxf.matches("LWPOLYLINE").count() == 1);
        assert!(
            text.contains("in the edge  2 hole(s) or groove(s), not in the DXF"),
            "{text}"
        );
        // 17 long from 1 mm outside: 16 deep, the tilted one along its own axis.
        for hole in [
            "diameter 3.30, 16.00 deep, opens at (30.00, 0.00, 4.00), drilled along (0.000, 1.000, 0.000)",
            "diameter 3.30, 15.98 deep, opens at (89.82, 0.00, 4.00), drilled along (-0.174, 0.985, 0.000)",
        ] {
            assert!(text.contains(hole), "{hole} is not in\n{text}");
        }
        assert!(text.contains("flat size    120.00 x 60.00") && text.contains("holes        none"));
        // A groove along the edge doesn't change the outline either.
        let (_, text) = ask("[translate -5.0 -1.0 3.0 [cube 200.0 3.0 2.0]]").unwrap();
        assert!(text.contains("in the edge  1 "), "{text}");
        // Not so: a hole that comes out of a face, a rebate, a cavity.
        assert!(ask("[translate 0.0 0.0 3.0 [into 30.0 1.65]]").is_err());
        assert!(ask("[translate -5.0 -1.0 3.0 [cube 200.0 9.0 20.0]]").is_err());
        assert!(ask("[translate 20.0 20.0 3.0 [cube 20.0 20.0 2.0]]").is_err());
    }

    #[test]
    fn a_hole_from_edge_to_edge_or_into_a_cut_out_opens_twice() {
        let ask = |cuts: &str| {
            let source = format!(
                r#"[let across [translate -5.0 25.0 3.0 [rotate 0.0 90.0 0.0 [cylinder 1.25 90.0]]]]
                [root [difference {cuts} [cube 80.0 50.0 6.0]] "steel"]"#
            );
            only(&source, None).edge_holes
        };
        let x_of = |hole: &EdgeHole| hole.openings.iter().map(|p| p[0]).collect::<Vec<_>>();
        let near = |a: &[f64], b: &[f64]| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.1)
        };
        let holes = ask("across");
        assert_eq!(holes.len(), 1);
        assert!(near(&x_of(&holes[0]), &[0.0, 80.0]), "{holes:?}");
        let round = holes[0].round.unwrap();
        close("diameter", round.diameter, 2.5, 0.01);
        close("depth", round.depth, 80.0, 0.01);

        // A window or a round hole in its way: a hole on each side of it.
        for cut in [
            "[translate 30.0 15.0 -1.0 [cube 20.0 20.0 8.0]]",
            "[translate 40.0 25.0 -1.0 [cylinder 10.0 8.0]]",
        ] {
            let mut holes = ask(&format!("[union across {cut}]"));
            holes.sort_by(|a, b| a.openings[0][0].total_cmp(&b.openings[0][0]));
            assert_eq!(holes.len(), 2, "{holes:?}");
            assert!(near(&x_of(&holes[0]), &[0.0, 30.0]), "{holes:?}");
            assert!(near(&x_of(&holes[1]), &[50.0, 80.0]), "{holes:?}");
            for hole in holes {
                close("depth", hole.round.unwrap().depth, 30.0, 0.1);
            }
        }
    }

    /// A round hole through a 100 x 60 x 6 plate, and a cone in its upper face
    /// and in its lower one: large diameter, included angle, straight bore.
    const SINKS: &str = r#"
        [let hole [fn [x y] [translate x y -5.0 [cylinder 2.15 20.0]]]]
        [let top [fn [x y] [translate x y 4.15 [cone 2.15 5.0 2.85]]]]
        [let under [fn [x y] [translate x y -1.0 [cone 5.0 2.15 2.85]]]]
        [let bored [fn [x y] [union [translate x y 5.3 [cylinder 3.9 2.0]] [translate x y 3.55 [cone 2.15 3.9 1.75]]]]]
    "#;

    fn with_sinks(cuts: &str) -> String {
        format!("{SINKS} [root [difference {cuts} [cube 100.0 60.0 6.0]] \"steel\"]")
    }

    #[test]
    fn a_countersink_is_listed_with_its_sizes_and_only_its_hole_is_cut() {
        let source = with_sinks(
            "[union [union [hole 20.0 15.0] [top 20.0 15.0]]
              [union [union [hole 50.0 40.0] [under 50.0 40.0]] [union [hole 80.0 20.0] [bored 80.0 20.0]]]]",
        );
        let out = only(&source, None);
        assert_eq!(out.countersinks.len(), 3);
        // x, y, large diameter, straight bore, depth of the cone, upper side
        for (x, y, width, sunk, cone, upper) in [
            (20.0, 15.0, 8.0, 0.0, 1.85, true),
            (50.0, 40.0, 8.0, 0.0, 1.85, false),
            (80.0, 20.0, 7.8, 0.7, 1.75, true),
        ] {
            let at = |c: &&DrawnCountersink| (c.sink.at.x - x).hypot(c.sink.at.y - y) < 0.01;
            let c = out.countersinks.iter().find(at).unwrap();
            assert_eq!(c.front, upper);
            close(
                "face",
                c.sink.normal.z,
                if upper { 1.0 } else { -1.0 },
                1e-9,
            );
            close("height", c.sink.at.z, if upper { 6.0 } else { 0.0 }, 0.01);
            close("large diameter", c.sink.width, width, 0.02);
            close("through", c.sink.hole, 4.3, 0.01);
            close("angle", c.sink.angle.to_degrees(), 90.0, 0.3);
            close("bore", c.sink.sunk, sunk, 0.01);
            close("cone", c.sink.cone, cone, 0.02);
        }
        assert!(out
            .facts
            .holes
            .iter()
            .all(|h| (h.size[0] - 4.3).abs() < 0.01));

        // Circles for the cut on the cut layer, large diameters on their own.
        let (dxf, text) = export(&source, &FlatOptions::default()).unwrap();
        let on = |dxf: &str, layer: &str| dxf.matches(&format!("0\nCIRCLE\n8\n{layer}\n")).count();
        assert_eq!(on(&dxf, "COUNTERSINK_FRONT"), 2);
        assert_eq!(on(&dxf, "COUNTERSINK_BACK"), 1);
        assert_eq!(dxf.matches("0\nCIRCLE").count(), 6);
        assert_eq!(
            text.matches("  front  (0.00, 0.00, 1.00) ").count(),
            2,
            "{text}"
        );
        assert_eq!(
            text.matches("  back   (0.00, 0.00, -1.00) ").count(),
            1,
            "{text}"
        );
        assert!(text.contains("0.70 deep") && text.contains("diameter 4.30"));

        // Drawn from below, front and back change places. The faces don't.
        let below = FlatOptions {
            from: Some("-z".into()),
            ..Default::default()
        };
        let (dxf, text) = export(&source, &below).unwrap();
        assert_eq!(on(&dxf, "COUNTERSINK_FRONT"), 1);
        assert_eq!(on(&dxf, "COUNTERSINK_BACK"), 2);
        assert_eq!(
            text.matches("  back   (0.00, 0.00, 1.00) ").count(),
            2,
            "{text}"
        );
    }

    #[test]
    fn a_hole_countersunk_from_both_sides_is_listed_twice() {
        let source =
            with_sinks("[union [hole 30.0 20.0] [union [top 30.0 20.0] [under 30.0 20.0]]]");
        let (dxf, text) = export(&source, &FlatOptions::default()).unwrap();
        let rows = text.lines().filter(|l| l.starts_with("1     "));
        let rows: Vec<_> = rows.filter(|l| l.contains("90.0")).collect();
        assert_eq!(rows.len(), 2, "{text}");
        assert!(rows[0].contains("front") && rows[1].contains("back"));
        assert!(dxf.contains("COUNTERSINK_FRONT") && dxf.contains("COUNTERSINK_BACK"));
    }

    #[test]
    fn a_countersink_in_a_flange_is_found_through_the_bend() {
        let source = r#"[let l [extrude 0 0 50 [sketch 0 0 0 1 0 0 0 1 0
              #[[line 0 0 100 0] [arc 100 0 120 20 100 20 true] [line 120 20 120 100]
                [line 120 100 112 100] [line 112 100 112 20] [arc 112 20 100 8 100 20 false]
                [line 100 8 0 8] [line 0 8 0 0]]]]]
            [let along [fn [x o] [translate x 60.0 25.0 [rotate 0.0 -90.0 0.0 o]]]]
            [root [difference [union [along 125.0 [cylinder 2.0 20.0]] [along 121.0 [cone 6.0 2.0 4.0]]] l]
              "steel"]"#;
        let out = only(source, Some(0.42));
        let [c] = &out.countersinks[..] else {
            panic!("{:?}", out.countersinks)
        };
        close("face", c.sink.normal.x, 1.0, 1e-9);
        close("large diameter", c.sink.width, 10.0, 0.02);
        close("through", c.sink.hole, 4.0, 0.01);
        assert_eq!((out.bends.len(), out.facts.holes.len()), (1, 1));
    }

    #[test]
    fn what_only_looks_like_a_countersink_is_refused() {
        for (what, cuts) in [
            ("a flat-bottomed bore", "[union [hole 30.0 20.0] [translate 30.0 20.0 3.0 [cylinder 4.0 5.0]]]"),
            ("a hole beside the cone's middle", "[union [hole 30.3 20.0] [top 30.0 20.0]]"),
            ("a cone without a hole", "[top 30.0 20.0]"),
            ("a hole that stops short", "[union [translate 30.0 20.0 1.0 [cylinder 2.15 9.0]] [top 30.0 20.0]]"),
            ("a steep taper", "[union [hole 30.0 20.0] [translate 30.0 20.0 2.0 [cone 2.15 3.5 5.0]]]"),
            ("a square hole", "[union [translate 27.0 17.0 -1.0 [cube 6.0 6.0 9.0]] [translate 30.0 20.0 2.15 [cone 2.15 7.0 4.85]]]"),
            ("one cut by the edge", "[union [hole 3.2 20.0] [top 3.2 20.0]]"),
            ("a hole with a step", "[union [union [hole 30.0 20.0] [top 30.0 20.0]] [translate 30.0 20.0 -3.0 [cylinder 3.0 5.0]]]"),
        ] {
            let why = export(&with_sinks(cuts), &FlatOptions::default()).unwrap_err();
            let why = why.to_string();
            assert!(why.contains("or other sloped cut(s)"), "{what}: {why}");
        }
    }

    #[test]
    fn a_web_thinner_than_the_plate_is_not_its_thickness() {
        let source = r#"[let slot [fn [y] [translate 20.0 y -1.0 [cube 80.0 6.0 10.0]]]]
            [root [difference [union [slot 7.0] [slot 47.0]] [cube 120.0 60.0 8.0]] "7075-T6"]"#;
        let (dxf, text) = export(source, &FlatOptions::default()).unwrap();
        assert!(text.contains("thickness    8.000"), "{text}");
        assert_eq!(dxf.matches("LWPOLYLINE").count(), 3);
    }

    #[test]
    fn a_plate_as_narrow_as_it_is_thick_is_still_a_plate() {
        // A curved strip 5 wide in 4.85 sheet, standing upright.
        let source = r#"[let at [fn [r a] #[[* r [cos [* a 0.017453292519943295]]] [* r [sin [* a 0.017453292519943295]]]]]]
            [let outer [map [fn [k] [at 27.4 [* k 5.0]]] [range 0 19]]]
            [let inner [map [fn [k] [at 22.4 [- 90.0 [* k 5.0]]]] [range 0 19]]]
            [root [extrude 0.0 4.85 0.0 [sketch 0.0 26.15 0.0 1.0 0.0 0.0 0.0 0.0 1.0
              #[[polygon [flatten [flatten #[outer inner]]]]]]] "3003-O"]"#;
        let (_, text) = export(source, &FlatOptions::default()).unwrap();
        for part in [
            "thickness    4.850",
            "flat size    27.40 x 27.40",
            "facing (0.00, 1.00, 0.00)",
        ] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        let cube = r#"[root [cube 30.0 30.0 30.0] "3003-O"]"#;
        assert!(export(cube, &FlatOptions::default()).is_err());
    }
}
