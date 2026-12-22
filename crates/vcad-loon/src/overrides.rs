//! Command-line binding overrides: `--set name=value`.
//!
//! A scene that differs from its siblings only in a few top-level values (a
//! pose, a limit set) is one file plus overrides, not one file per variant.
//! An override replaces the value of a top-level `[let name …]` or
//! `[defparam name …]` in the *root* source before it is evaluated, so every
//! later use of the name sees the new value — exactly as if the file had
//! been edited. The value is loon source text (`90.0`, `WIDE_LIM`,
//! `"steel"`, `[+ 1 2]`) and must be one expression.
//!
//! Fail-closed: a name with no top-level binding in the root file is an
//! error, as is a name bound twice (which binding would `--set` mean?).
//! Names bound only inside `[use …]` modules or nested scopes cannot be set.

use crate::{split_top_level, TopForm};

/// Parse one `name=value` spec.
pub fn parse_override(spec: &str) -> Result<(String, String), String> {
    let (name, value) = spec
        .split_once('=')
        .ok_or_else(|| format!("--set '{spec}': expected name=value"))?;
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || value.is_empty() {
        return Err(format!("--set '{spec}': expected name=value"));
    }
    Ok((name.to_string(), value.to_string()))
}

/// The top-level bindings `--set` can override: `(name, value span)` for
/// every `[let name value]` / `[defparam name value …]` in `source`.
fn settable(source: &str) -> Result<Vec<(String, std::ops::Range<usize>)>, String> {
    let forms = split_top_level(source)
        .ok_or("--set: cannot scan this file's top-level forms (unbalanced brackets, or top-level syntax the scanner does not model)")?;
    let mut out = Vec::new();
    for f in forms
        .iter()
        .filter(|f| f.head == "let" || f.head == "defparam")
    {
        // Re-split the form's interior: head, name, value, (defparam opts…).
        let body = (f.start + 1)..(f.end - 1);
        let Some(parts) = split_top_level(&source[body.clone()]) else {
            continue;
        };
        let [_, name, value, rest @ ..] = parts.as_slice() else {
            continue;
        };
        // `[let name value]` only: a destructuring or multi-form let is not
        // a single named value.
        let is_atom = |t: &TopForm| {
            t.head.is_empty() && !source[body.start + t.start..].starts_with(['[', '#', '"'])
        };
        if !is_atom(name) || (f.head == "let" && !rest.is_empty()) {
            continue;
        }
        let name = &source[body.start + name.start..body.start + name.end];
        out.push((
            name.to_string(),
            (body.start + value.start)..(body.start + value.end),
        ));
    }
    Ok(out)
}

/// Apply `overrides` (name, loon value text) to `source`'s top-level
/// bindings. Errors on an unknown or ambiguous name, or a value that is not
/// a single expression.
pub fn apply_overrides(source: &str, overrides: &[(String, String)]) -> Result<String, String> {
    if overrides.is_empty() {
        return Ok(source.to_string());
    }
    let bindings = settable(source)?;
    let mut edits: Vec<(std::ops::Range<usize>, &str)> = Vec::new();
    for (name, value) in overrides {
        match split_top_level(value) {
            Some(v) if v.len() == 1 => {}
            _ => {
                return Err(format!(
                    "--set {name}={value}: the value must be one loon expression"
                ))
            }
        }
        let hits: Vec<_> = bindings.iter().filter(|(n, _)| n == name).collect();
        match hits.as_slice() {
            [(_, span)] => {
                // A later --set of the same name wins.
                edits.retain(|(s, _)| s != span);
                edits.push((span.clone(), value.as_str()));
            }
            [] => {
                let mut known: Vec<&str> = bindings.iter().map(|(n, _)| n.as_str()).collect();
                known.sort_unstable();
                known.dedup();
                return Err(format!(
                    "--set {name}: no top-level [let {name} …] or [defparam {name} …] in this file. Settable: {}",
                    if known.is_empty() { "(none)".to_string() } else { known.join(", ") }
                ));
            }
            _ => {
                return Err(format!(
                    "--set {name}: '{name}' is bound {} times at top level; refusing to guess which one",
                    hits.len()
                ))
            }
        }
    }
    edits.sort_by_key(|(s, _)| std::cmp::Reverse(s.start));
    let mut out = source.to_string();
    for (span, value) in edits {
        out.replace_range(span, value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(src: &str, kv: &[(&str, &str)]) -> Result<String, String> {
        let o: Vec<(String, String)> = kv
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        apply_overrides(src, &o)
    }

    #[test]
    fn replaces_let_and_defparam_values() {
        let src = "; pose\n[let j2 0.0] [let lim A]\n[defparam w 10.0 :min 1.0]\n[f j2 lim w]";
        let out = set(src, &[("j2", "90.0"), ("lim", "B"), ("w", "[* 2 6]")]).unwrap();
        assert_eq!(
            out,
            "; pose\n[let j2 90.0] [let lim B]\n[defparam w [* 2 6] :min 1.0]\n[f j2 lim w]"
        );
    }

    #[test]
    fn unknown_name_is_an_error() {
        let err = set("[let a 1.0]\n[cube a a a]", &[("b", "2.0")]).unwrap_err();
        assert!(
            err.contains("no top-level") && err.contains("Settable: a"),
            "{err}"
        );
    }

    #[test]
    fn ambiguous_and_malformed_are_errors() {
        let err = set("[let a 1.0]\n[let a 2.0]\n[cube a a a]", &[("a", "3.0")]).unwrap_err();
        assert!(err.contains("2 times"), "{err}");
        let err = set("[let a 1.0]\n[cube a a a]", &[("a", "1] [let b 2")]).unwrap_err();
        assert!(err.contains("one loon expression"), "{err}");
    }

    #[test]
    fn nested_and_function_lets_are_not_settable() {
        // `inner` is bound inside a function body, not at top level.
        let src = "[let f [fn [x] [let inner 2.0] [* x inner]]]\n[cube [f 1.0] 1.0 1.0]";
        assert!(set(src, &[("inner", "3.0")]).is_err());
    }

    #[test]
    fn parse_spec() {
        assert_eq!(
            parse_override("j2 = -45.5").unwrap(),
            ("j2".to_string(), "-45.5".to_string())
        );
        assert!(parse_override("j2").is_err());
        assert!(parse_override("=1").is_err());
    }
}
