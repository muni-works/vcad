//! Per-part evaluation accounting: what every authored part became.
//!
//! The renderer used to drop a part that failed to evaluate (or whose part
//! definition was missing) without a word — a 122-part assembly rendered as
//! "evaluated 108 part(s)" and nothing said which 14 were missing. Every
//! evaluation now keeps a [`PartLog`] per authored part, the render paths
//! print the dropped ones to stderr ([`warn_dropped`]), and [`eval_report`]
//! turns the log into the machine-readable report behind
//! `vcad-render --eval-json`: evaluate, never render.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde::Serialize;

/// Where a part came from in the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartKind {
    /// A visible scene root (`[root ...]`).
    Root,
    /// An assembly instance (`[instance ...]` of a `[part ...]`).
    Instance,
}

/// One authored part's evaluation outcome, before any geometry stats.
#[derive(Debug, Clone)]
pub struct PartLog {
    pub(crate) kind: PartKind,
    /// Root node id (scene roots) or instance id.
    pub(crate) id: String,
    pub(crate) name: String,
    /// `None` when the part produced geometry; otherwise why it did not.
    pub(crate) failure: Option<String>,
    /// Wall time of this part's evaluation, when timed. A part definition
    /// shared by several instances is charged to the first one only.
    pub(crate) eval_ms: Option<f64>,
    /// The part built, but the kernel knows its geometry is wrong (a cut
    /// that was skipped or provably missed, meshes concatenated instead of
    /// combined). Empty for a clean part and for a failed one.
    pub(crate) warnings: Vec<String>,
    /// `failure` is set because the part evaluated cleanly to nothing, not
    /// because its evaluation failed.
    pub(crate) empty: bool,
}

impl PartLog {
    pub(crate) fn ok(kind: PartKind, id: String, name: String, eval_ms: Option<f64>) -> Self {
        PartLog {
            kind,
            id,
            name,
            failure: None,
            eval_ms,
            warnings: Vec::new(),
            empty: false,
        }
    }

    pub(crate) fn failed(kind: PartKind, id: String, name: String, why: String) -> Self {
        PartLog {
            kind,
            id,
            name,
            failure: Some(why),
            eval_ms: None,
            warnings: Vec::new(),
            empty: false,
        }
    }

    /// A part that evaluated without error to no geometry.
    pub(crate) fn empty(kind: PartKind, id: String, name: String, why: String) -> Self {
        PartLog {
            empty: true,
            ..Self::failed(kind, id, name, why)
        }
    }

    pub(crate) fn with_warnings(mut self, warnings: Vec<String>) -> Self {
        self.warnings = warnings;
        self
    }
}

/// The wrong-geometry losses recorded in a solid's construction history,
/// one line each. A solid served from the mesh cache carries no history, so
/// such solids must never be cached (see `vcad_eval`'s root store and
/// `place_parts_cached`).
pub(crate) fn wrong_geometry(solid: &vcad_kernel::Solid) -> Vec<String> {
    solid
        .wrong_geometry_events()
        .map(|e| format!("geometry is known to be wrong: {e}"))
        .collect()
}

/// Monotonic stamp, or `None` when untimed (and always on wasm32, where
/// `Instant::now` panics).
pub(crate) fn now(timed: bool) -> Option<std::time::Instant> {
    #[cfg(not(target_arch = "wasm32"))]
    if timed {
        return Some(std::time::Instant::now());
    }
    let _ = timed;
    None
}

pub(crate) fn elapsed_ms(t0: Option<std::time::Instant>) -> Option<f64> {
    t0.map(|t| t.elapsed().as_secs_f64() * 1e3)
}

/// Per-root wall times, recovered from the evaluator's `on_root` callback:
/// roots evaluate in order, so the gap between consecutive landings is what
/// each one cost.
pub(crate) struct Stamps {
    start: Option<std::time::Instant>,
    landed: Rc<RefCell<Vec<std::time::Instant>>>,
}

impl Stamps {
    pub(crate) fn new(timed: bool) -> Self {
        Stamps {
            start: now(timed),
            landed: Rc::default(),
        }
    }

    pub(crate) fn on_root(&self) -> Option<vcad_eval::OnRoot> {
        self.start?;
        let landed = Rc::clone(&self.landed);
        Some(Box::new(move |_, _, _| {
            landed.borrow_mut().push(std::time::Instant::now());
        }))
    }

    pub(crate) fn deltas_ms(&self) -> Vec<f64> {
        let Some(mut prev) = self.start else {
            return Vec::new();
        };
        self.landed
            .borrow()
            .iter()
            .map(|&t| {
                let d = t.duration_since(prev).as_secs_f64() * 1e3;
                prev = t;
                d
            })
            .collect()
    }
}

/// Log entries for the document's visible scene roots, index-aligned with
/// `scene.parts`. Part-definition prototypes (drawn through their instances
/// instead) are not parts of their own and get no entry.
pub(crate) fn root_log(
    doc: &vcad_ir::Document,
    visible_roots: &[&vcad_ir::SceneEntry],
    proto_roots: &HashSet<vcad_ir::NodeId>,
    scene: &vcad_eval::EvaluatedScene,
    root_ms: &[f64],
) -> Vec<PartLog> {
    // Failures are keyed by the root's index among *all* roots.
    let all_index: HashMap<vcad_ir::NodeId, usize> = doc
        .roots
        .iter()
        .enumerate()
        .map(|(i, r)| (r.root, i))
        .collect();
    let mut log = Vec::new();
    for (i, part) in scene.parts.iter().enumerate() {
        let Some(entry) = visible_roots.get(i) else {
            break;
        };
        if proto_roots.contains(&entry.root) {
            continue;
        }
        let id = entry.root.to_string();
        let name = doc
            .nodes
            .get(&entry.root)
            .and_then(|n| n.name.clone())
            .unwrap_or_else(|| format!("root {id}"));
        let scope = all_index.get(&entry.root).map(|j| format!("root[{j}]"));
        let warnings: Vec<String> = scene
            .warnings
            .iter()
            .filter(|w| Some(&w.scope) == scope.as_ref() || w.node_id == entry.root)
            .map(|w| w.error.clone())
            .collect();
        if let Some(e) = scene
            .empty
            .iter()
            .find(|e| Some(&e.scope) == scope.as_ref())
        {
            let mut part =
                PartLog::empty(PartKind::Root, id, name, e.error.clone()).with_warnings(warnings);
            part.eval_ms = root_ms.get(i).copied();
            log.push(part);
            continue;
        }
        // Same test the render path applies: a B-rep, or a non-empty mesh.
        if part.solid.is_some() || !part.mesh.indices.is_empty() {
            log.push(
                PartLog::ok(PartKind::Root, id, name, root_ms.get(i).copied())
                    .with_warnings(warnings),
            );
            continue;
        }
        let why = scene
            .failures
            .iter()
            .find(|f| Some(&f.scope) == scope.as_ref() || f.node_id == entry.root)
            .map(|f| f.error.clone())
            .unwrap_or_else(|| "produced no geometry".to_string());
        let mut entry = PartLog::failed(PartKind::Root, id, name, why);
        entry.eval_ms = root_ms.get(i).copied();
        log.push(entry);
    }
    log
}

/// The one-line stderr summary of dropped parts, plus one line per part.
/// Silent when nothing was dropped.
pub(crate) fn warn_dropped(log: &[PartLog]) {
    print_empty(
        log.iter()
            .filter(|p| p.empty)
            .map(|p| (&p.name, &p.id, &p.failure, &p.warnings)),
    );
    warn_wrong(log);
    let dropped: Vec<&PartLog> = log
        .iter()
        .filter(|p| p.failure.is_some() && !p.empty)
        .collect();
    if dropped.is_empty() {
        return;
    }
    eprintln!(
        "vcad-render: {} of {} part(s) produced no geometry and are omitted:",
        dropped.len(),
        log.len()
    );
    for p in dropped {
        eprintln!(
            "  - {} ({}): {}",
            p.name,
            p.id,
            p.failure.as_deref().unwrap_or_default()
        );
    }
}

/// The stderr summary of parts that came out empty, and of parts that built
/// but whose geometry the kernel knows is wrong. Silent when there are none.
pub fn warn_wrong_geometry(parts: &[PartReport]) {
    print_empty(
        parts
            .iter()
            .filter(|p| p.empty)
            .map(|p| (&p.name, &p.id, &p.reason, &p.warnings)),
    );
    print_wrong(
        parts
            .iter()
            .filter(|p| !p.empty)
            .map(|p| (&p.name, &p.id, &p.warnings)),
    );
}

fn warn_wrong(log: &[PartLog]) {
    print_wrong(
        log.iter()
            .filter(|p| !p.empty)
            .map(|p| (&p.name, &p.id, &p.warnings)),
    );
}

/// One entry per empty part: its reason, then anything else known about it,
/// so the part is never reported under two headings.
fn print_empty<'a>(
    parts: impl Iterator<Item = (&'a String, &'a String, &'a Option<String>, &'a Vec<String>)>,
) {
    let parts: Vec<_> = parts.collect();
    if parts.is_empty() {
        return;
    }
    eprintln!(
        "vcad-render: {} part(s) came out empty and are omitted:",
        parts.len()
    );
    for (name, id, why, warnings) in parts {
        eprintln!("  - {name} ({id}): {}", why.as_deref().unwrap_or_default());
        for w in warnings {
            eprintln!("    {w}");
        }
    }
}

fn print_wrong<'a>(parts: impl Iterator<Item = (&'a String, &'a String, &'a Vec<String>)>) {
    // An empty difference may be exactly what was written, so it gets its
    // own header rather than "known to be WRONG".
    let is_lint = |w: &String| w.starts_with(vcad_eval::empty_difference::EMPTY_DIFFERENCE);
    let parts: Vec<_> = parts.collect();
    let linted: Vec<_> = parts
        .iter()
        .filter(|(_, _, w)| w.iter().any(is_lint))
        .collect();
    if !linted.is_empty() {
        eprintln!(
            "vcad-render: {} part(s) contain a difference that came out empty:",
            linted.len()
        );
        for (name, id, warnings) in linted {
            for w in warnings.iter().filter(|w| is_lint(w)) {
                eprintln!("  - {name} ({id}): {w}");
            }
        }
    }
    let warned: Vec<_> = parts
        .into_iter()
        .filter(|(_, _, w)| w.iter().any(|w| !is_lint(w)))
        .collect();
    if warned.is_empty() {
        return;
    }
    eprintln!(
        "vcad-render: {} part(s) built with geometry known to be WRONG \
         (drawn as-is; do not trust their shape or volume):",
        warned.len()
    );
    for (name, id, warnings) in warned {
        for w in warnings.iter().filter(|w| !is_lint(w)) {
            eprintln!("  - {name} ({id}): {w}");
        }
    }
}

/// One part's line in [`EvalReport`].
#[derive(Debug, Clone, Serialize)]
pub struct PartReport {
    /// Authored name (node name / instance name), else the id.
    pub name: String,
    /// Root node id or instance id.
    pub id: String,
    /// Scene root or assembly instance.
    pub kind: PartKind,
    /// True when the part produced geometry that a render would draw.
    pub ok: bool,
    /// Why the part produced nothing (only when `ok` is false).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The part built (`ok` stays true: there is geometry to draw), but the
    /// kernel knows that geometry is wrong — a cut that was skipped or
    /// provably missed, meshes concatenated instead of combined. `bbox` and
    /// `volume` describe the wrong solid; do not treat them as verified.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The part evaluated without error, to nothing: `ok` is false, `reason`
    /// says which inputs had geometry, and `volume` is 0. Absent when false,
    /// so `ok: false` without it is an evaluation failure.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
    /// World-space axis-aligned bounds `[[min], [max]]` in mm, as posed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[[f64; 3]; 2]>,
    /// Enclosed volume in mm³ (signed-tetrahedron sum of the tessellation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    /// Triangle count of the tessellation the renderer would draw.
    pub triangles: usize,
    /// Wall-clock evaluation time. For instances sharing one part
    /// definition, only the first instance carries the cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_ms: Option<f64>,
}

/// Machine-readable outcome of evaluating a document without rendering it.
#[derive(Debug, Clone, Serialize)]
pub struct EvalReport {
    /// Authored parts (visible roots + assembly instances).
    pub parts_total: usize,
    /// Parts that produced geometry.
    pub parts_ok: usize,
    /// Parts that produced nothing (see each part's `reason`).
    pub parts_failed: usize,
    /// Parts that built, but with geometry the kernel knows is wrong (see
    /// each part's `warnings`). Counted in `parts_ok` too.
    pub parts_warned: usize,
    /// Whole-document evaluation wall time.
    pub eval_ms: f64,
    /// One entry per authored part, in document order (roots, then instances).
    pub parts: Vec<PartReport>,
}

/// Evaluate a `.vcad` document and report on every part — name, ok/failed
/// with reason, posed bbox, volume, triangle count, eval time — without
/// rendering anything.
#[cfg(not(target_arch = "wasm32"))]
pub fn eval_report(raw_vcad: &str) -> Result<EvalReport, String> {
    let t0 = std::time::Instant::now();
    let ev = crate::evaluate_vcad_document_inner(raw_vcad, true, false)?;
    let eval_ms = t0.elapsed().as_secs_f64() * 1e3;

    let world = if ev.parts.is_empty() {
        HashMap::new()
    } else {
        crate::assembly_world_transforms(&ev.doc)?
    };
    let fallbacks: HashMap<&str, Option<vcad_ir::Transform3D>> = ev
        .doc
        .instances
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|i| (i.id.as_str(), i.transform))
        .collect();
    let mut statics = ev.statics.into_iter();
    let mut parts = ev.parts.into_iter();

    let mut out = Vec::with_capacity(ev.log.len());
    for entry in ev.log {
        // An empty part still has its (empty) solid in the lists: take it, so
        // the later entries stay aligned.
        let solid = match (entry.failure.is_some() && !entry.empty, entry.kind) {
            (true, _) => None,
            (false, PartKind::Root) => statics.next().map(|s| s.solid),
            (false, PartKind::Instance) => parts.next().map(|p| {
                let fallback = fallbacks
                    .get(p.instance_id.as_str())
                    .copied()
                    .unwrap_or(None);
                crate::place_part(p, &world, fallback).solid
            }),
        };
        let stats = solid.as_ref().map(mesh_stats);
        out.push(PartReport {
            name: entry.name,
            id: entry.id,
            kind: entry.kind,
            ok: entry.failure.is_none(),
            reason: entry.failure,
            warnings: entry.warnings,
            empty: entry.empty,
            bbox: stats.as_ref().and_then(|s| s.bbox),
            volume: stats.as_ref().map(|s| s.volume),
            triangles: stats.as_ref().map_or(0, |s| s.triangles),
            eval_ms: entry.eval_ms,
        });
    }
    let parts_ok = out.iter().filter(|p| p.ok).count();
    Ok(EvalReport {
        parts_total: out.len(),
        parts_ok,
        parts_failed: out.len() - parts_ok,
        parts_warned: out.iter().filter(|p| !p.warnings.is_empty()).count(),
        eval_ms,
        parts: out,
    })
}

#[cfg(not(target_arch = "wasm32"))]
struct MeshStats {
    bbox: Option<[[f64; 3]; 2]>,
    volume: f64,
    triangles: usize,
}

#[cfg(not(target_arch = "wasm32"))]
fn mesh_stats(solid: &vcad_kernel::Solid) -> MeshStats {
    let mesh = solid.to_mesh(crate::tessellation_segments(None));
    let v = |i: u32| {
        let i = i as usize * 3;
        [
            mesh.vertices[i] as f64,
            mesh.vertices[i + 1] as f64,
            mesh.vertices[i + 2] as f64,
        ]
    };
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in mesh.vertices.as_chunks::<3>().0 {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k] as f64);
            hi[k] = hi[k].max(p[k] as f64);
        }
    }
    let mut six_v = 0.0;
    for t in mesh.indices.as_chunks::<3>().0 {
        let (a, b, c) = (v(t[0]), v(t[1]), v(t[2]));
        six_v += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]);
    }
    MeshStats {
        bbox: lo[0].is_finite().then_some([lo, hi]),
        volume: six_v / 6.0,
        triangles: mesh.indices.len() / 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit cube moved to x = 10..11 and then `[rotate 90 90 0]`.
    /// R = Rx·Ry·Rz turns about Z first (a no-op here), then Y — carrying
    /// +X to −Z — then X, carrying −Z to +Y. So the cube must land at
    /// y = 10..11. The other order (X first) would leave it at z = −11..−10.
    /// This pins the order the docs state for `[rotate rx ry rz]`.
    const ROTATED_CUBE_PLUS_GHOSTS: &str = r#"{
      "version": "0.1",
      "nodes": {
        "1": { "id": 1, "name": "cube", "op": { "type": "Cube", "size": { "x": 1, "y": 1, "z": 1 } } },
        "2": { "id": 2, "op": { "type": "Translate", "child": 1, "offset": { "x": 10, "y": 0, "z": 0 } } },
        "3": { "id": 3, "name": "rotated", "op": { "type": "Rotate", "child": 2, "angles": { "x": 90, "y": 90, "z": 0 } } }
      },
      "materials": {},
      "part_materials": {},
      "roots": [{ "root": 3, "material": "default" }],
      "partDefs": { "p": { "id": "p", "name": "p", "root": 1 } },
      "instances": [
        { "id": "good", "partDefId": "p" },
        { "id": "ghost", "partDefId": "missing" }
      ]
    }"#;

    #[test]
    fn report_lists_every_part_and_pins_rotation_order() {
        let r = eval_report(ROTATED_CUBE_PLUS_GHOSTS).expect("report");
        assert_eq!(r.parts_total, 3, "{r:#?}");
        assert_eq!(r.parts_ok, 2);
        assert_eq!(r.parts_failed, 1);

        let rotated = &r.parts[0];
        assert_eq!(rotated.name, "rotated");
        assert_eq!(rotated.kind, PartKind::Root);
        assert!(rotated.ok);
        assert_eq!(rotated.triangles, 12);
        assert!((rotated.volume.unwrap() - 1.0).abs() < 1e-6);
        assert!(rotated.eval_ms.is_some());
        let [lo, hi] = rotated.bbox.unwrap();
        let near = |a: f64, b: f64| (a - b).abs() < 1e-4;
        assert!(
            near(lo[1], 10.0) && near(hi[1], 11.0),
            "bbox {lo:?}..{hi:?}"
        );

        let ghost = r
            .parts
            .iter()
            .find(|p| p.id == "ghost")
            .expect("ghost listed");
        assert!(!ghost.ok);
        assert!(
            ghost.reason.as_deref().unwrap().contains("missing"),
            "{:?}",
            ghost.reason
        );
        assert_eq!(ghost.triangles, 0);
    }
}
