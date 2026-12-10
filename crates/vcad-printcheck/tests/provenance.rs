//! The report must name the file it read, and must say when it read none.
//!
//! FDM printability is a property of the shipped file. A verdict printed under
//! a model name, in the slot where a path goes, is the mistake this crate
//! exists to prevent: a reader cannot tell whether a file was judged at all.

mod fixtures;

use vcad_printcheck::{check_file, check_mesh, render_text, Mesh, Options, Orientation};

fn opts() -> Options {
    Options {
        pitch: 0.25,
        ..Default::default()
    }
}

fn json(r: &vcad_printcheck::Report) -> serde_json::Value {
    serde_json::to_value(r).expect("a report serialises")
}

#[test]
fn a_file_report_names_the_file() {
    let path = fixtures::good_cube();
    let r = check_file(&path, &opts()).unwrap();
    let shown = path.display().to_string();

    assert_eq!(r.source.file(), Some(shown.as_str()));
    let text = render_text(&r);
    assert!(
        text.starts_with(&format!("printability: {shown}  [")),
        "the first line must name the file read:\n{text}"
    );
    assert!(
        !text.contains("no file was read"),
        "a file was read, so the report must not deny it:\n{text}"
    );

    let j = json(&r);
    assert_eq!(j["source"]["kind"], "file");
    assert_eq!(j["source"]["path"], shown);
}

#[test]
fn a_mesh_report_says_no_file_was_read() {
    let path = fixtures::good_cube();
    let mesh = Mesh::load_stl(&path, Orientation::ZUp).unwrap();
    let r = check_mesh(&mesh, "cube".to_string(), &opts());

    assert_eq!(r.source.file(), None);
    let text = render_text(&r);
    assert!(
        text.contains("cube (in-memory mesh; no file was read)"),
        "a mesh verdict must say it read no file:\n{text}"
    );

    let j = json(&r);
    assert_eq!(j["source"]["kind"], "mesh");
    assert_eq!(j["source"]["label"], "cube");
    assert!(
        j["source"].get("path").is_none(),
        "a mesh report must not carry a path it never opened: {j}"
    );
}

/// Negative control: the label must never sit in the slot a path goes in.
/// This is the line the defect printed before the fix.
#[test]
fn a_mesh_label_is_never_printed_where_a_path_goes() {
    let path = fixtures::good_cube();
    let mesh = Mesh::load_stl(&path, Orientation::ZUp).unwrap();
    let r = check_mesh(&mesh, "cube".to_string(), &opts());
    let text = render_text(&r);
    let first = text.lines().next().unwrap_or_default();
    assert!(
        !first.starts_with("printability: cube  ["),
        "the model name sat in the file slot: {first}"
    );
}
