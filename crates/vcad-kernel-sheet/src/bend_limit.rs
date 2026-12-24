//! The smallest inside radius a sheet can usually be bent to, by alloy, temper
//! and thickness.
//!
//! The aluminium figures are United Aluminum's "Recommended minimum bend radii
//! for 90-degree cold forming of sheet"
//! (<https://unitedaluminum.com/?p=859>). The table
//! ends at 1/8 in. Thicker sheet needs more, so the last figure is a lower
//! bound there and [`BendLimit::beyond_table`] says so.

/// Thicknesses of the table's columns (mm): 1/64, 1/32, 1/16 and 1/8 in.
const COLUMNS: [f64; 4] = [25.4 / 64.0, 25.4 / 32.0, 25.4 / 16.0, 25.4 / 8.0];

/// Radius over thickness in each column.
const ALUMINIUM: [(&str, &str, [f64; 4]); 11] = [
    ("1100", "O", [0.0, 0.0, 0.0, 0.0]),
    ("1100", "H14", [0.0, 0.0, 0.0, 1.0]),
    ("3003", "O", [0.0, 0.0, 0.0, 0.0]),
    ("3003", "H14", [0.0, 0.0, 0.0, 1.0]),
    ("5052", "O", [0.0, 0.0, 0.0, 0.5]),
    ("5052", "H32", [0.0, 0.0, 1.0, 1.5]),
    ("5052", "H34", [0.0, 1.0, 1.5, 2.0]),
    ("6061", "O", [0.0, 0.0, 0.0, 1.0]),
    ("6061", "T4", [0.0, 0.0, 1.0, 1.5]),
    ("6061", "T6", [1.0, 1.0, 1.5, 2.5]),
    ("7075", "T6", [3.0, 4.0, 5.0, 6.0]),
];

/// What is known about bending a material.
#[derive(Debug, Clone, PartialEq)]
pub struct BendLimit {
    /// Alloy and temper the figure is for.
    pub material: String,
    /// Smallest usual inside radius (mm).
    pub radius: f64,
    /// Where the figure comes from.
    pub source: &'static str,
    /// The part didn't name an alloy or temper, so this one was assumed.
    pub assumed: bool,
    /// The sheet is thicker than the table goes: the real limit is higher.
    pub beyond_table: bool,
}

/// The usual minimum for `material`, or `None` for a material without figures.
///
/// A name counts as an alloy with its temper (`7075-T6`, `al_5052_h32`), as an
/// alloy alone, or as one of vcad's own names (`al-soft`, `steel-mild`). What
/// it leaves open is taken as the temper sheet is usually sold in.
pub fn bend_limit(material: &str, thickness: f64) -> Option<BendLimit> {
    let name = material.to_ascii_uppercase();
    let words: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);

    let alloy = ["1100", "3003", "5052", "6061", "7075"]
        .into_iter()
        .find(|&a| words.iter().any(|w| w.trim_start_matches("AL") == a));
    let aluminium = ["AL", "ALUMINUM", "ALUMINIUM", "ALUM"].into_iter().any(has);
    let (alloy, usual) = match alloy {
        Some(a @ ("6061" | "7075")) => (Some(a), "T6"),
        Some("5052") => (Some("5052"), "H32"),
        Some(a) => (Some(a), "H14"),
        None if aluminium && has("SOFT") => (Some("5052"), "H32"),
        None if aluminium => (Some("6061"), "T6"),
        None => (None, ""),
    };
    if let Some(alloy) = alloy {
        // T651 and T6511 are T6, stretched.
        let given = words.iter().skip_while(|w| !w.ends_with(alloy)).nth(1);
        let given = given.map(|w| if w.starts_with("T6") { "T6" } else { w });
        let rows = || ALUMINIUM.iter().filter(|r| r.0 == alloy);
        let known = given.and_then(|g| rows().find(|r| r.1 == g));
        let (_, temper, ratios) = known.or_else(|| rows().find(|r| r.1 == usual))?;
        let last = COLUMNS.len() - 1;
        let column = COLUMNS
            .iter()
            .position(|&c| thickness <= c + 0.05)
            .unwrap_or(last);
        return Some(BendLimit {
            material: format!("{alloy}-{temper}"),
            radius: ratios[column] * thickness,
            source: "United Aluminum's table for 90° cold bends",
            assumed: known.is_none(),
            beyond_table: thickness > COLUMNS[last] + 0.05,
        });
    }
    let m = crate::materials::lookup(material)?;
    let steel = m.name == "steel-mild" || m.name == "ss-304";
    steel.then_some(BendLimit {
        radius: m.min_r_over_t * thickness,
        material: m.display_name,
        source: "vcad's own figure, 0.5 x thickness",
        assumed: false,
        beyond_table: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_by_alloy_temper_and_thickness() {
        let is = |name: &str, t: f64| {
            let l = bend_limit(name, t).unwrap();
            let r = (l.radius / t * 1000.0).round() / 1000.0;
            (l.material, r, l.assumed, l.beyond_table)
        };
        let row = |m: &str, r: f64, a: bool, b: bool| (m.to_string(), r, a, b);
        assert_eq!(is("6061-T6", 3.0), row("6061-T6", 2.5, false, false));
        assert_eq!(is("6061-T651", 1.6), row("6061-T6", 1.5, false, false));
        assert_eq!(is("7075-T6", 3.18), row("7075-T6", 6.0, false, false));
        assert_eq!(is("al_7075_t6", 6.35), row("7075-T6", 6.0, false, true));
        assert_eq!(is("AL6061-T4", 2.0), row("6061-T4", 1.5, false, false));
        assert_eq!(is("5052-H32", 4.0), row("5052-H32", 1.5, false, true));
        // What a name leaves open is said to be assumed.
        assert_eq!(is("aluminum_6061", 3.0), row("6061-T6", 2.5, true, false));
        assert_eq!(is("7075", 1.0), row("7075-T6", 5.0, true, false));
        assert_eq!(is("al-soft", 2.0), row("5052-H32", 1.5, true, false));
        assert_eq!(is("al-hard", 2.0), row("6061-T6", 2.5, true, false));
        assert_eq!(is("aluminum", 2.0), row("6061-T6", 2.5, true, false));
        assert_eq!(is("6061-T5", 2.0), row("6061-T6", 2.5, true, false));
        assert_eq!(bend_limit("steel", 8.0).unwrap().radius, 4.0);
        assert_eq!(bend_limit("ss-304", 2.0).unwrap().radius, 1.0);
        for unknown in ["", "titanium", "pla", "brass"] {
            assert_eq!(bend_limit(unknown, 2.0), None, "{unknown}");
        }
    }
}
