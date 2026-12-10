//! KiCad parts library for the native app's Place Component (`vcad_footprint_*`,
//! `vcad_symbol_pins`).
//!
//! The footprint index is the file names of every `<Lib>.pretty/<Name>.kicad_mod`
//! under [`footprint_dirs`] (`$VCAD_KICAD_FOOTPRINTS` first, then the standard
//! KiCad install locations), walked once, lazily, and cached for the process.
//! Search ranks over that list and only reads the handful of files it returns
//! (pad count + description), so a keystroke never parses the library.
//!
//! `vcad_footprint_load` hands back the IR `Footprint` — the exact shape a
//! board's `footprints[]` stores — placed at the origin, rotation 0, front side.

use std::collections::HashMap;
use std::ffi::c_char;
use std::path::PathBuf;
use std::ptr;
use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use serde_json::{json, Value};
use vcad_ecad_symbols::kicad_board::{footprint_dirs, load_footprint, place_footprint};
use vcad_ir::ecad::{PcbLayer, SchematicPin};
use vcad_ir::Vec2;

use crate::err;
use crate::json::{borrow_str, guard_ptr, json_out};

const NOT_FOUND: &str = "KiCad libraries not found — install KiCad or set VCAD_KICAD_FOOTPRINTS";
const SYMBOLS_NOT_FOUND: &str =
    "KiCad symbol libraries not found — install KiCad or set VCAD_KICAD_SYMBOLS";

fn run<T: Serialize>(what: &str, f: impl FnOnce() -> Result<T, String>) -> *mut c_char {
    guard_ptr(what, || match f() {
        Ok(v) => json_out(&v),
        Err(e) => {
            err::set_error(format!("{what}: {e}"));
            ptr::null_mut()
        }
    })
}

/// One indexed footprint: its id and the file it lives in.
struct Entry {
    id: String,
    lower: String,
    path: PathBuf,
}

/// Every footprint file under the search dirs. The first directory that
/// provides a `Lib:Name` wins (so `$VCAD_KICAD_FOOTPRINTS` shadows the install).
fn scan(dirs: &[PathBuf]) -> Vec<Entry> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(libs) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut libs: Vec<_> = libs.flatten().map(|e| e.path()).collect();
        libs.sort();
        for lib in libs {
            let Some(lib_name) = lib
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".pretty"))
                .map(str::to_string)
            else {
                continue;
            };
            let Ok(files) = std::fs::read_dir(&lib) else {
                continue;
            };
            for f in files.flatten() {
                let path = f.path();
                let Some(name) = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.strip_suffix(".kicad_mod"))
                else {
                    continue;
                };
                let id = format!("{lib_name}:{name}");
                if seen.insert(id.clone()) {
                    out.push(Entry {
                        lower: id.to_lowercase(),
                        id,
                        path,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn index() -> Result<&'static [Entry], String> {
    static INDEX: OnceLock<Vec<Entry>> = OnceLock::new();
    let idx = INDEX.get_or_init(|| scan(&footprint_dirs()));
    if idx.is_empty() {
        return Err(NOT_FOUND.into());
    }
    Ok(idx)
}

/// Copper pad count and description, read straight from the file text (cheap:
/// no parse). Paste-only apertures carry an empty number and are not counted,
/// matching what [`load`] keeps.
fn summary(path: &PathBuf) -> (usize, Option<String>) {
    type Cache = Mutex<HashMap<PathBuf, (usize, Option<String>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(s) = cache.lock().ok().and_then(|c| c.get(path).cloned()) {
        return s;
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let pads = text
        .match_indices("(pad ")
        .filter(|(i, _)| !text[i + 5..].trim_start().starts_with("\"\""))
        .count();
    let descr = text.find("(descr \"").and_then(|i| {
        let rest = &text[i + 8..];
        rest.find('"').map(|j| rest[..j].to_string())
    });
    let s = (pads, descr);
    if let Ok(mut c) = cache.lock() {
        c.insert(path.clone(), s.clone());
    }
    s
}

/// Rank: every whitespace-separated term must appear (case-insensitive).
/// Exact name > name prefix > substring, then shorter ids first.
fn search(query: &str, limit: usize) -> Result<Value, String> {
    let idx = index()?;
    let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
    let mut hits: Vec<(u32, usize, &Entry)> = idx
        .iter()
        .filter(|e| terms.iter().all(|t| e.lower.contains(t.as_str())))
        .map(|e| {
            let name = e.lower.split_once(':').map_or(e.lower.as_str(), |(_, n)| n);
            let score = match terms.first() {
                None => 3,
                Some(t) if name == t => 0,
                Some(t) if name.starts_with(t.as_str()) => 1,
                Some(_) => 2,
            };
            (score, e.id.len(), e)
        })
        .collect();
    hits.sort_by(|a, b| (a.0, a.1, &a.2.id).cmp(&(b.0, b.1, &b.2.id)));
    let total = hits.len();
    let results: Vec<Value> = hits
        .into_iter()
        .take(limit.max(1))
        .map(|(_, _, e)| {
            let (pads, descr) = summary(&e.path);
            let mut v = json!({ "id": e.id, "pads": pads });
            if let Some(d) = descr {
                v["description"] = d.into();
            }
            v
        })
        .collect();
    Ok(json!({ "results": results, "total": total, "indexed": idx.len() }))
}

/// The IR footprint for `id`, at the origin. Paste-only apertures (no copper
/// layer — e.g. the windowpane stencil openings on a QFN exposed pad) are
/// dropped: they are not connectable pads.
fn load(id: &str) -> Result<vcad_ir::ecad::Footprint, String> {
    index()?;
    let def = load_footprint(id)?;
    let copper = [PcbLayer::FCu, PcbLayer::BCu];
    let value = id.split_once(':').map_or(id, |(_, n)| n);
    let mut fp = place_footprint(&def, id, "REF**", value, Vec2::new(0.0, 0.0), 0.0, &copper);
    fp.pads
        .retain(|p| p.layers.iter().any(|l| copper.contains(l)) || p.drill.is_some());
    Ok(fp)
}

fn symbol_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(d) = std::env::var("VCAD_KICAD_SYMBOLS") {
        dirs.extend(std::env::split_paths(&d));
    }
    for d in [
        "/Applications/KiCad/KiCad.app/Contents/SharedSupport/symbols",
        "/usr/share/kicad/symbols",
        "/usr/local/share/kicad/symbols",
        "C:/Program Files/KiCad/9.0/share/kicad/symbols",
    ] {
        dirs.push(d.into());
    }
    dirs
}

/// Pins of a KiCad library symbol ("Library:Symbol"). Libraries parse once.
fn symbol_pins(lib_id: &str) -> Result<Value, String> {
    type Libs = Mutex<HashMap<String, vcad_ecad_symbols::SymbolLib>>;
    static LIBS: OnceLock<Libs> = OnceLock::new();
    let (lib, sym) = lib_id
        .split_once(':')
        .ok_or_else(|| format!("symbol '{lib_id}' must be Library:Symbol"))?;
    let mut cache = LIBS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|e| e.to_string())?;
    if !cache.contains_key(lib) {
        let dirs = symbol_dirs();
        if !dirs.iter().any(|d| d.is_dir()) {
            return Err(SYMBOLS_NOT_FOUND.into());
        }
        let path = dirs
            .iter()
            .map(|d| d.join(format!("{lib}.kicad_sym")))
            .find(|p| p.exists())
            .ok_or_else(|| format!("symbol library '{lib}' not found"))?;
        let parsed = vcad_ecad_symbols::kicad_sym::parse_symbol_lib_file(&path.to_string_lossy())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        cache.insert(lib.to_string(), parsed);
    }
    let s = cache[lib]
        .get(sym)
        .ok_or_else(|| format!("symbol '{sym}' not in library '{lib}'"))?;
    let pins: Vec<SchematicPin> = s
        .pins
        .iter()
        .map(|p| SchematicPin {
            number: p.number.clone(),
            name: p.name.clone(),
            pin_type: p.pin_type,
            position: Vec2::new(p.position.0, p.position.1),
        })
        .collect();
    Ok(json!({ "id": lib_id, "pins": pins }))
}

/// `char *vcad_footprint_search(const char *query, uint32_t limit)` →
/// `{results: [{id, pads, description?}], total, indexed}`.
#[no_mangle]
pub extern "C" fn vcad_footprint_search(query: *const c_char, limit: u32) -> *mut c_char {
    run("vcad_footprint_search", || {
        let q = borrow_str("query", query).ok_or("bad query")?;
        search(q, limit as usize)
    })
}

/// `char *vcad_footprint_load(const char *id)` → IR `Footprint` JSON at the origin.
#[no_mangle]
pub extern "C" fn vcad_footprint_load(id: *const c_char) -> *mut c_char {
    run("vcad_footprint_load", || {
        let id = borrow_str("id", id).ok_or("bad id")?;
        load(id)
    })
}

/// `char *vcad_symbol_pins(const char *lib_id)` → `{id, pins: [SchematicPin]}`.
#[no_mangle]
pub extern "C" fn vcad_symbol_pins(lib_id: *const c_char) -> *mut c_char {
    run("vcad_symbol_pins", || {
        let id = borrow_str("lib_id", lib_id).ok_or("bad lib_id")?;
        symbol_pins(id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const QFN: &str = "Package_DFN_QFN:QFN-48-1EP_7x7mm_P0.5mm_EP5.6x5.6mm";

    fn have_libs() -> bool {
        let ok = index().is_ok();
        if !ok {
            eprintln!("skipping: {NOT_FOUND}");
        }
        ok
    }

    #[test]
    fn search_finds_qfn48() {
        if !have_libs() {
            return;
        }
        let r = search("QFN-48", 50).unwrap();
        let hit = r["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["id"] == QFN)
            .expect("QFN-48 7x7 in results");
        assert_eq!(hit["pads"], 49);
        assert!(hit["description"].as_str().unwrap().contains("QFN"));
    }

    #[test]
    fn search_terms_and_limit() {
        if !have_libs() {
            return;
        }
        let r = search("qfn 48 7x7", 3).unwrap();
        let rs = r["results"].as_array().unwrap();
        assert!(!rs.is_empty() && rs.len() <= 3);
        for h in rs {
            let id = h["id"].as_str().unwrap().to_lowercase();
            assert!(id.contains("qfn") && id.contains("48") && id.contains("7x7"));
        }
    }

    #[test]
    fn load_qfn48_has_49_numbered_pads() {
        if !have_libs() {
            return;
        }
        let fp = load(QFN).unwrap();
        assert_eq!(fp.pads.len(), 49);
        let mut nums: Vec<u32> = fp.pads.iter().map(|p| p.number.parse().unwrap()).collect();
        nums.sort();
        assert_eq!(nums, (1..=49).collect::<Vec<_>>());
        assert_eq!(fp.footprint_name, QFN);
        assert!(fp
            .graphics
            .iter()
            .any(|g| serde_json::to_string(g).unwrap().contains("CrtYd")));
        let v = serde_json::to_value(&fp).unwrap();
        assert!(v.get("ref").is_some() && v.get("footprintName").is_some());
    }

    #[test]
    fn load_unknown_errors() {
        if !have_libs() {
            return;
        }
        assert!(load("Nope:Nothing").is_err());
    }
}
