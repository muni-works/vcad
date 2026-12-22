//! `--set NAME=VALUE` on `.loon` inputs (lymb rose#37 L6b): one scene file
//! plus overrides replaces a file per pose, and an override that applies to
//! nothing is an error, never a silent no-op.

use std::path::Path;
use std::process::{Command, Output};

/// A pivoting arm whose pre-pose is a top-level binding, posed by baking the
/// angle into the joint's parent anchor rotation — the same shape as lymb's
/// `[t2-assembly J2 …]` scenes.
const ARM: &str = r#"
[let SWING 0.0]
[let WALL_Y 30.0]
[assembly
  #[[part "base" [cube 100.0 100.0 10.0] "steel"]
    [part "wall" [translate -20.0 WALL_Y 20.0 [cube 80.0 10.0 30.0]] "steel"]
    [part "arm"  [rotate 0.0 0.0 SWING [cube 50.0 10.0 10.0]] "aluminum"]]
  #[[instance "base_i" "base" -50.0 -50.0 0.0]
    [instance "wall_i" "wall" 0.0 0.0 0.0]
    [instance "arm_i"  "arm"  0.0 0.0 0.0]]
  #[[fixed-joint "fix_wall" "base_i" 50.0 50.0 0.0 "wall_i" 0.0 0.0 0.0]
    [revolute-joint "swing" 0.0 0.0 1.0 -90.0 90.0 "base_i" 50.0 55.0 30.0 "arm_i" 0.0 0.0 0.0]]
  "base_i"]
"#;

fn vcad(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vcad"))
        .args(args)
        .env("VCAD_CACHE", "0")
        .output()
        .expect("vcad runs")
}

fn write_arm(dir: &Path) -> String {
    let p = dir.join("arm.loon");
    std::fs::write(&p, ARM).unwrap();
    p.to_str().unwrap().to_string()
}

/// The evaluated document `export` writes, as JSON (no timing fields, so
/// two evaluations of the same scene compare equal).
fn exported(dir: &Path, arm: &str, set: &[&str]) -> serde_json::Value {
    let out_path = dir.join("out.vcad");
    let mut args = vec!["export", arm, out_path.to_str().unwrap()];
    for s in set {
        args.extend(["--set", s]);
    }
    let out = vcad(&args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&std::fs::read_to_string(&out_path).unwrap()).unwrap()
}

#[test]
fn set_changes_the_evaluated_scene() {
    let dir = tempfile::tempdir().unwrap();
    let arm = write_arm(dir.path());
    let base = exported(dir.path(), &arm, &[]);
    let moved = exported(dir.path(), &arm, &["WALL_Y=-40.0"]);
    assert_ne!(base, moved, "--set must change the evaluated document");
    // A later --set of the same name wins; setting back to the file's own
    // value reproduces the unset evaluation exactly.
    let back = exported(dir.path(), &arm, &["WALL_Y=-40.0", "WALL_Y=30.0"]);
    assert_eq!(base, back);
    // eval-json takes --set too.
    let out = vcad(&["eval-json", &arm, "--set", "SWING=45.0"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn set_drives_check_joint_range() {
    let dir = tempfile::tempdir().unwrap();
    let arm = write_arm(dir.path());
    // Wall on +Y: the positive swing collides (exit 1).
    let hit = vcad(&["check-joint-range", &arm, "--json"]);
    assert_eq!(hit.status.code(), Some(1));
    // Move the wall out of reach with --set: both sides free (exit 0).
    let free = vcad(&["check-joint-range", &arm, "--json", "--set", "WALL_Y=200.0"]);
    assert!(
        free.status.success(),
        "{}",
        String::from_utf8_lossy(&free.stderr)
    );
}

#[test]
fn unknown_name_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let arm = write_arm(dir.path());
    let out = vcad(&["info", &arm, "--set", "NOPE=1.0"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("NOPE") && err.contains("SWING"), "{err}");
}

#[test]
fn set_on_a_non_loon_input_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let arm = write_arm(dir.path());
    let doc = dir.path().join("arm.vcad");
    let doc = doc.to_str().unwrap();
    assert!(vcad(&["export", &arm, doc]).status.success());
    let out = vcad(&["info", doc, "--set", "SWING=1.0"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains(".loon inputs only"));
}
