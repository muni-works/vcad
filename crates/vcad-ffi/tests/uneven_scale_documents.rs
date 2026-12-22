//! Old documents that scale round shapes unevenly, through the C ABI the Mac
//! app uses: they open, stay editable, name the parts that can't be built,
//! save unchanged, and once the scale is even the part is there and right.
//!
//! Two of the web example fixtures are such documents. The open, edit, undo,
//! save and reopen steps are the ones of `WebRoundTripTests.swift`, for every
//! fixture.

use std::ffi::{CStr, CString};
use std::path::Path;

use serde_json::{json, Value};
use vcad_ffi::engine::{
    vcad_engine_apply, vcad_engine_free, vcad_engine_load_ir, vcad_engine_new, vcad_engine_state,
    vcad_engine_string_free, VcadEngine,
};
use vcad_ffi::session::{
    vcad_eval_session_free, vcad_eval_session_new, vcad_scene_from_json_session,
};
use vcad_ffi::{vcad_last_error, vcad_scene_free, vcad_scene_part_count, vcad_scene_part_mesh};

fn fixtures() -> Vec<(String, Value)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apple/VcadApp/Tests/Fixtures/web-examples");
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "vcad"))
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            (name, serde_json::from_str(&text).unwrap())
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(out.len(), 11);
    out
}

/// The document engine as the app holds it.
struct Editor(*mut VcadEngine);

impl Editor {
    /// Open the way `openInEngine` does, with its conditions for an editable
    /// document: accepted, no warnings, nothing lost.
    fn open(doc: &Value) -> Editor {
        let engine = vcad_engine_new(1);
        let text = CString::new(doc.to_string()).unwrap();
        let state = result(vcad_engine_load_ir(engine, text.as_ptr()));
        assert_eq!(state["warnings"], json!([]));
        for key in ["roots", "instances", "joints"] {
            let count = |d: &Value| d[key].as_array().map_or(0, Vec::len);
            assert_eq!(count(&state["document"]), count(doc), "{key}");
        }
        Editor(engine)
    }
    fn document(&self) -> Value {
        result(vcad_engine_state(self.0))["document"].clone()
    }
    fn apply(&self, command: Value) {
        let text = CString::new(command.to_string()).unwrap();
        result(vcad_engine_apply(self.0, text.as_ptr()));
    }
    fn part_id(&self, part: usize) -> String {
        let doc = self.document();
        let root = doc["roots"][part]["root"].to_string();
        doc["partIds"][&root].as_str().unwrap().to_string()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        vcad_engine_free(self.0);
    }
}

fn result(envelope: *mut std::ffi::c_char) -> Value {
    assert!(!envelope.is_null(), "{}", last_error());
    let v: Value = serde_json::from_slice(unsafe { CStr::from_ptr(envelope) }.to_bytes()).unwrap();
    vcad_engine_string_free(envelope);
    assert_eq!(v["ok"], true, "{v}");
    v["result"].clone()
}

fn last_error() -> String {
    let mut len = 0;
    let p = vcad_last_error(&mut len);
    if p.is_null() {
        return String::new();
    }
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p, len) }).into_owned()
}

/// Each part's mesh volume (0 for a part without a mesh), and the message the
/// app shows.
fn draw(doc: &Value) -> (Vec<f64>, String) {
    let session = vcad_eval_session_new();
    let text = doc.to_string();
    let scene =
        vcad_scene_from_json_session(session, text.as_ptr(), text.len(), std::ptr::null(), 0);
    let message = last_error();
    assert!(!scene.is_null(), "{message}");
    let volumes = (0..vcad_scene_part_count(scene))
        .map(|i| {
            let m = vcad_scene_part_mesh(scene, i);
            if m.indices_len == 0 {
                return 0.0;
            }
            let (v, t) = unsafe {
                (
                    std::slice::from_raw_parts(m.vertices, m.vertices_len),
                    std::slice::from_raw_parts(m.indices, m.indices_len),
                )
            };
            let p = |i: u32| [0, 1, 2].map(|k| f64::from(v[i as usize * 3 + k]));
            t.as_chunks::<3>()
                .0
                .iter()
                .map(|&[a, b, c]| {
                    let (a, b, c) = (p(a), p(b), p(c));
                    (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                        + a[2] * (b[0] * c[1] - b[1] * c[0]))
                        / 6.0
                })
                .sum()
        })
        .collect();
    vcad_scene_free(scene);
    vcad_eval_session_free(session);
    (volumes, message)
}

/// `WebRoundTripTests.canonical`: node ids replaced by their subtrees, names
/// and identity transforms dropped, defs and instances matched by name.
fn canonical(doc: &Value) -> Vec<String> {
    fn tree(doc: &Value, id: &Value) -> Value {
        let op = &doc["nodes"][&id.to_string()]["op"];
        let Some(fields) = op.as_object() else {
            return Value::Null;
        };
        let all = |k: &str, want: f64| {
            ["x", "y", "z"]
                .iter()
                .all(|a| op[k][a].as_f64() == Some(want))
        };
        let inert = match op["type"].as_str() {
            Some("Translate") => all("offset", 0.0),
            Some("Rotate") => all("angles", 0.0),
            Some("Scale") => all("factor", 1.0),
            _ => false,
        };
        if inert {
            return tree(doc, &op["child"]);
        }
        let mut out = serde_json::Map::new();
        for (k, v) in fields {
            let v = match k.as_str() {
                "closed" if v == false => continue,
                "child" | "left" | "right" | "sketch" | "input" | "parent" if v.is_number() => {
                    tree(doc, v)
                }
                "profiles" | "children" | "sketches" if v.is_array() => v
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| {
                        if i.is_number() {
                            tree(doc, i)
                        } else {
                            i.clone()
                        }
                    })
                    .collect(),
                _ => floats(v),
            };
            out.insert(k.clone(), v);
        }
        Value::Object(out)
    }
    /// 1 and 1.0 are the same number to Swift's JSON reader.
    fn floats(v: &Value) -> Value {
        match v {
            Value::Number(n) => json!(n.as_f64()),
            Value::Array(a) => a.iter().map(floats).collect(),
            Value::Object(o) => {
                Value::Object(o.iter().map(|(k, v)| (k.clone(), floats(v))).collect())
            }
            _ => v.clone(),
        }
    }
    let instances = doc["instances"].as_array().cloned().unwrap_or_default();
    if instances.is_empty() {
        return doc["roots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let visible = r.get("visible").cloned().unwrap_or(json!(true));
                json!([tree(doc, &r["root"]), r["material"], visible]).to_string()
            })
            .collect();
    }
    let defs = doc["partDefs"].as_object().unwrap();
    let inst_name = |id: &Value| {
        let i = instances.iter().find(|i| &i["id"] == id);
        i.map_or(json!("?"), |i| i["name"].clone())
    };
    let mut out: Vec<String> = defs
        .values()
        .map(|d| json!([d["name"], d["defaultMaterial"], tree(doc, &d["root"])]).to_string())
        .collect();
    out.extend(instances.iter().map(|i| {
        let def = &defs[i["partDefId"].as_str().unwrap()]["name"];
        json!([i["name"], def, floats(&i["transform"])]).to_string()
    }));
    for j in doc["joints"].as_array().into_iter().flatten() {
        let ends = [&j["parentInstanceId"], &j["childInstanceId"]].map(inst_name);
        let anchors = [&j["parentAnchor"], &j["childAnchor"]].map(floats);
        out.push(
            json!([
                j["name"],
                floats(&j["kind"]),
                j["state"].as_f64(),
                ends,
                anchors
            ])
            .to_string(),
        );
    }
    out.push(inst_name(&doc["groundInstanceId"]).to_string());
    out.sort();
    out
}

#[test]
fn open_edit_save_reopen_is_identical() {
    for (name, original) in fixtures() {
        let want = canonical(&original);
        // The robot arm is instances only: no root part to give a material.
        let has_part = original["roots"][0].is_object();
        assert_eq!(has_part, name != "robot-arm", "{name}");
        let brass = |e: &Editor| {
            e.apply(json!({"type": "set_material", "id": e.part_id(0), "material": "brass"}))
        };
        let e = Editor::open(&original);
        assert_eq!(canonical(&e.document()), want, "{name}: open changed it");
        if has_part {
            brass(&e);
            e.apply(json!({"type": "undo"}));
        }
        let saved = e.document();
        assert_eq!(canonical(&saved), want, "{name}: save changed it");

        let again = Editor::open(&saved);
        assert_eq!(canonical(&again.document()), want, "{name}: reopen differs");
        if !has_part {
            continue;
        }
        brass(&again);
        let kept = again.document();
        assert_eq!(kept["roots"][0]["material"], "brass", "{name}: edit lost");
    }
}

#[test]
fn unevenly_scaled_parts_are_named_and_can_be_corrected() {
    let ball = |r: f64| 4.0 / 3.0 * std::f64::consts::PI * r.powi(3);
    let foot = std::f64::consts::PI * 16.0 * 3.0;
    let ring = std::f64::consts::PI * (22.0_f64.powi(2) - 19.0_f64.powi(2)) * 2.0;
    // (part index, name in the message, volume at an even scale of 1)
    type Bad<'a> = (usize, &'a str, f64);
    let mascot: &[Bad] = &[
        (1, "Body", ball(10.0)),
        (2, "Left Eye", ball(4.5)),
        (3, "Right Eye", ball(4.5)),
        (6, "Left Cheek", ball(1.8)),
        (7, "Right Cheek", ball(1.8)),
        (12, "Left Foot", foot),
        (13, "Right Foot", foot),
    ];
    let container: &[Bad] = &[(4, "Rim", ring)];
    for (name, original) in fixtures() {
        let bad = match name.as_str() {
            "mascot" => mascot,
            "container" => container,
            _ => continue,
        };
        let e = Editor::open(&original);
        let (parts, message) = draw(&e.document());
        for (i, v) in parts.iter().enumerate() {
            let missing = bad.iter().any(|b| b.0 == i);
            assert_eq!(*v == 0.0, missing, "{name}: part {i} has volume {v}");
        }
        for (_, part, _) in bad {
            assert!(
                message.contains(&format!("'{part}' can't be scaled like this")),
                "{name}: {part} not named in: {message}"
            );
        }

        for (i, ..) in bad {
            e.apply(json!({"type": "set_scale", "id": e.part_id(*i), "factor": [1.0, 1.0, 1.0]}));
        }
        let (fixed, message) = draw(&e.document());
        assert_eq!(message, "", "{name}");
        for (i, v) in fixed.iter().enumerate() {
            let want = bad.iter().find(|b| b.0 == i).map_or(parts[i], |b| b.2);
            assert!(
                (v - want).abs() < 0.03 * want,
                "{name}: part {i}: {v} != {want}"
            );
        }
    }
}
