//! What a KiCad footprint loses on the way in is said to whoever runs the CLI.

use std::process::Command;

#[test]
fn an_offset_pad_is_named_in_the_output() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Test.pretty");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(
        lib.join("Two.kicad_mod"),
        "(footprint \"Two\" (layer \"F.Cu\")\n\
         (pad \"1\" thru_hole rect (at -2 0) (size 3 2) (drill 1 (offset 0.5 0)) (layers \"*.Cu\"))\n\
         (pad \"2\" thru_hole circle (at 2 0) (size 2 2) (drill 1) (layers \"*.Cu\")))\n",
    )
    .unwrap();
    let source = dir.path().join("b.loon");
    std::fs::write(
        &source,
        "[EcadComponent \"R1\" \"1k\" \"Test:Two\" 10 10 0]\n\
         [EcadConn \"A\" \"R1.1\"]\n[EcadConn \"B\" \"R1.2\"]\n\
         [EcadBoard 0 0 30 20 0 1.6 2]\n[EcadPlace \"R1\" 10 10 0]\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_vcad"))
        .arg("export")
        .arg(&source)
        .arg(dir.path().join("b.kicad_pcb"))
        .env("VCAD_KICAD_FOOTPRINTS", dir.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
    let warnings: Vec<&str> = said.lines().filter(|l| l.contains("wrong place")).collect();
    assert_eq!(warnings.len(), 1, "{said}");
    assert!(warnings[0].contains("Two pad \"1\"") && warnings[0].contains("0.5 mm, 0 mm"));
}
