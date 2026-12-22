//! Work out which commit this build came from.
//!
//! In order: the `.cargo_vcs_info.json` that `cargo publish` puts in a
//! packaged crate, then git, then `unknown`. A missing `.git` (crates.io, a
//! source tarball) is never an error.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What a binary is built from, relative to the repo root. Edits elsewhere
/// (docs, boards, TypeScript) don't make a build dirty.
const INPUTS: [&str; 5] = ["crates", "lib", "Cargo.toml", "Cargo.lock", ".cargo"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let commit = packaged(&manifest)
        .or_else(|| checkout(&manifest))
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=VCAD_BUILD_COMMIT={commit}");
}

/// The commit recorded in a packaged crate.
fn packaged(manifest: &Path) -> Option<String> {
    let info = std::fs::read_to_string(manifest.join(".cargo_vcs_info.json")).ok()?;
    let sha = info.split("\"sha1\"").nth(1)?.split('"').nth(1)?;
    let dirty = info
        .split("\"dirty\"")
        .nth(1)
        .is_some_and(|s| s.trim_start_matches([':', ' ']).starts_with("true"));
    stamp(sha, dirty)
}

/// The commit checked out in this repo.
fn checkout(manifest: &Path) -> Option<String> {
    let root = manifest.parent()?.parent()?;
    // A copy of the source inside some other repo (a vendored crate, a tarball
    // unpacked under one) must not report that repo's commit.
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(top.trim()).canonicalize().ok()? != root.canonicalize().ok()? {
        return None;
    }
    // Rerun when the sources change (the dirty flag) and when HEAD moves
    // without touching them (a commit). The index isn't watched: `git status`
    // rewrites it, which would rebuild for nothing.
    for input in INPUTS {
        if root.join(input).exists() {
            println!("cargo:rerun-if-changed={}", root.join(input).display());
        }
    }
    for f in ["HEAD", "logs/HEAD"] {
        if let Some(p) = git(root, &["rev-parse", "--git-path", f]) {
            let p = root.join(p.trim());
            if p.exists() {
                println!("cargo:rerun-if-changed={}", p.display());
            }
        }
    }
    let sha = git(root, &["rev-parse", "HEAD"])?;
    let mut status = vec!["status", "--porcelain", "--"];
    status.extend(INPUTS);
    // If git can't say, don't claim the tree is clean.
    let dirty = git(root, &status).is_none_or(|s| !s.trim().is_empty());
    stamp(sha.trim(), dirty)
}

fn stamp(sha: &str, dirty: bool) -> Option<String> {
    if sha.len() < 12 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!(
        "{}{}",
        &sha[..12],
        if dirty { "-dirty" } else { "" }
    ))
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
