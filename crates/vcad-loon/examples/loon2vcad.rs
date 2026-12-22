//! Evaluate a `.loon` source file to a `.vcad` document on stdout.
//!
//! Usage: `cargo run -p vcad-loon --example loon2vcad -- input.loon > out.vcad`
//!
//! `vcad-render` and the `vcad` CLI both read `.loon` directly, so this is for
//! the cases that want the IR itself: diffing, piping into other tools, CI.
//! Errors go to stderr with a nonzero exit so it composes in a pipeline.
//! Object keys are written sorted: the document holds `HashMap`s whose
//! iteration order changes from run to run, and a diff of two outputs must
//! only show real changes.
//!
//! Note the API pair: [`vcad_loon::eval_vcad`] returns a serde-serializable
//! `Document` (what you want here), while `eval_vcad_to_value` returns a raw
//! loon `Value`, which is *not* `Serialize`.

use std::path::PathBuf;

fn main() {
    let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: loon2vcad <input.loon>");
        std::process::exit(2);
    };
    let doc = vcad_loon::eval_vcad_file(&path).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });
    let value = serde_json::to_value(&doc).map(sorted_keys);
    match value.and_then(|v| serde_json::to_string_pretty(&v)) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("serialize {}: {e}", path.display());
            std::process::exit(1);
        }
    }
}

/// `v` with every object's keys in sorted order, recursively. Built by
/// re-inserting in key order, so it holds whether or not serde_json's
/// `preserve_order` feature is on somewhere in the build.
fn sorted_keys(v: serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            serde_json::Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, sorted_keys(v)))
                    .collect(),
            )
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(sorted_keys).collect())
        }
        other => other,
    }
}
