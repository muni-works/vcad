//! Core document evaluator.
//!
//! Walks the IR DAG and calls vcad-kernel operations to produce meshes.
//! Ported from `packages/engine/src/evaluate.ts`.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use web_time::Instant;

use vcad_ir::ecad::{Footprint, Pad, PadShape, Pcb, PcbLayer, Trace, TraceArc, Via, Zone};
use vcad_ir::{CsgOp, Document, NodeId, PathCurve};
use vcad_kernel::{LossKind, Solid, SolidFidelity};
use vcad_kernel_geom::Line3d;
use vcad_kernel_math::{Transform, Vec3};
use vcad_kernel_sweep::{CylindricalPath, Helix, LoftOptions, SweepOptions};
use vcad_kernel_tessellate::TriangleMesh;
use vcad_kernel_text::{FontRegistry, TextAlignment};

use crate::cache::{root_fingerprint, FingerprintSettings, RootKey};
use crate::convert::{ir_sketch_to_profile, to_point3, to_vec3};
use crate::kinematics::solve_forward_kinematics;
use crate::{
    Clock, EvalError, EvalOptions, EvalTiming, EvaluatedInstance, EvaluatedMesh, EvaluatedPart,
    EvaluatedPartDef, EvaluatedScene, NodeTiming, RootFailure,
};

thread_local! {
    /// When set, foundation-tier sheet-metal ops (rect/polygon base flange + edge
    /// flange) fold to a real BRep solid during `evaluate_document`. OFF by
    /// default: the web/MCP engine REQUIRES sheet-metal roots to evaluate empty
    /// here so its own `evaluateSheetMetalChain` (unfold/DXF/DFM) takes over. Only
    /// the kernel-direct native FFI opts in, via `evaluate_document_with_sheet_metal`.
    static FOLD_SHEET_METAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// Display chord tolerance (mm) for root meshes; 0 = the fixed segment
    /// count. Set only by the native viewport's session, so a large cylinder
    /// isn't drawn as a visible 32-gon; volumes and exports are unaffected.
    static DISPLAY_CHORD_TOL: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

thread_local! {
    /// Preview LOD: root meshes skip the export-grade watertightness repair
    /// (see `Solid::to_preview_mesh`). Set only by a viewport's first pass.
    static DISPLAY_PREVIEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// RAII guard: tessellate root meshes at the preview LOD on this thread for
/// its lifetime (panic-safe — restored on drop).
pub struct DisplayPreviewGuard(bool);
impl DisplayPreviewGuard {
    /// Turn the preview LOD on (or off) until the guard drops.
    pub fn enable(on: bool) -> Self {
        DisplayPreviewGuard(DISPLAY_PREVIEW.with(|t| t.replace(on)))
    }
}
impl Drop for DisplayPreviewGuard {
    fn drop(&mut self) {
        DISPLAY_PREVIEW.with(|t| t.set(self.0));
    }
}

/// RAII guard: tessellate root meshes with a chord tolerance on this thread
/// for its lifetime (panic-safe — restored on drop).
pub struct DisplayChordGuard(f64);
impl DisplayChordGuard {
    /// Enable `tol_mm` (≤ 0 disables) until the guard drops.
    pub fn enable(tol_mm: f64) -> Self {
        DisplayChordGuard(DISPLAY_CHORD_TOL.with(|t| t.replace(tol_mm.max(0.0))))
    }
}
impl Drop for DisplayChordGuard {
    fn drop(&mut self) {
        DISPLAY_CHORD_TOL.with(|t| t.set(self.0));
    }
}

/// RAII guard: turn sheet-metal folding on for the current thread and restore it
/// on drop (panic-safe — the flag never leaks past the call).
struct FoldGuard(bool);
impl FoldGuard {
    fn enable() -> Self {
        FoldGuard(FOLD_SHEET_METAL.with(|f| f.replace(true)))
    }
}
impl Drop for FoldGuard {
    fn drop(&mut self) {
        FOLD_SHEET_METAL.with(|f| f.set(self.0));
    }
}

thread_local! {
    /// Refuse a scale that gives a round face the wrong shape. Off for the
    /// plain functions here, on for everything in [`crate::checked`].
    static REFUSE_UNEVEN_SCALE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// RAII guard behind [`crate::checked`] (panic-safe — restored on drop).
pub(crate) struct RefuseUnevenScaleGuard(bool);
impl RefuseUnevenScaleGuard {
    pub(crate) fn enable() -> Self {
        RefuseUnevenScaleGuard(REFUSE_UNEVEN_SCALE.with(|f| f.replace(true)))
    }
}
impl Drop for RefuseUnevenScaleGuard {
    fn drop(&mut self) {
        REFUSE_UNEVEN_SCALE.with(|f| f.set(self.0));
    }
}

/// Like [`evaluate_document`], but foundation-tier sheet-metal ops fold to real
/// BRep solids (the kernel-direct path used by the native app). The default
/// [`evaluate_document`] leaves them empty so the web/MCP engine's sheet-metal
/// fallback can take over — do NOT use this from the WASM/web path.
pub fn evaluate_document_with_sheet_metal(
    doc: &Document,
    options: &EvalOptions,
) -> Result<EvaluatedScene, EvalError> {
    let _guard = FoldGuard::enable();
    evaluate_document(doc, options)
}

/// Like [`evaluate_root_solids`], but parts drawn as sheet metal are folded to
/// solids too, instead of being left empty.
pub fn evaluate_root_solids_with_sheet_metal(doc: &Document) -> Result<Vec<RootSolid>, EvalError> {
    let _guard = FoldGuard::enable();
    evaluate_root_solids(doc)
}

/// Evaluate a full document into an EvaluatedScene.
///
/// If the document declares `parameters` or `bindings`, the pre-pass
/// [`crate::resolve::resolve_document_cloned`] is invoked to produce a
/// concretized copy before the kernel walk begins.
///
/// Round shapes scaled by different amounts per direction come out wrong
/// here; use [`crate::checked`], which returns an error for them.
pub fn evaluate_document(
    doc: &Document,
    options: &EvalOptions,
) -> Result<EvaluatedScene, EvalError> {
    evaluate_inner(doc, options, None)
}

/// [`evaluate_document`], reusing `cache` across calls: only nodes whose
/// subtree changed since the previous call through the same cache (the
/// edited features and everything downstream of them) are re-evaluated,
/// and unchanged roots skip tessellation. Results equal a cold evaluation.
/// See [`crate::incremental`].
pub fn evaluate_document_incremental(
    doc: &Document,
    options: &EvalOptions,
    cache: &mut crate::incremental::IncrementalCache,
) -> Result<EvaluatedScene, EvalError> {
    evaluate_inner(doc, options, Some(cache))
}

fn evaluate_inner(
    doc: &Document,
    options: &EvalOptions,
    mut inc: Option<&mut crate::incremental::IncrementalCache>,
) -> Result<EvaluatedScene, EvalError> {
    let clock = options.clock.as_deref();
    let t_start = clock.map(|c| c.now_ms());

    // Resolve parameters + bindings into concrete numeric fields. When the
    // doc has no parameters or bindings this is a cheap no-op.
    let resolved_owned;
    let doc: &Document = if doc.parameters.is_empty() && doc.bindings.is_empty() {
        doc
    } else {
        let (d, _env) = crate::resolve::resolve_document_cloned(doc)
            .map_err(|e| EvalError::ResolveBindings(e.to_string()))?;
        resolved_owned = d;
        &resolved_owned
    };

    // Expand `std:` library parts (the TS engine does this before calling
    // into WASM; Rust-side callers — vcad.app, the CLI, vcad-render — rely on
    // this pass). A no-op when the document has no PartInstance nodes.
    let mut failures: Vec<RootFailure> = Vec::new();
    let mut warnings: Vec<RootFailure> = Vec::new();
    let mut empty: Vec<RootFailure> = Vec::new();
    let expanded_owned;
    let doc: &Document = match vcad_parts::expand_part_instances(doc) {
        Some((d, errors)) => {
            failures.extend(errors.into_iter().map(|(node_id, error)| RootFailure {
                scope: format!("partInstance[{node_id}]"),
                node_id,
                error,
            }));
            expanded_owned = d;
            &expanded_owned
        }
        None => doc,
    };

    let mut node_timings: HashMap<String, NodeTiming> = HashMap::new();
    let mut tessellate_ms: f64 = 0.0;
    let mut root_ms: Vec<(String, f64)> = Vec::new();

    // Content-addressed root cache (see `crate::cache`). The fingerprint
    // settings mirror exactly what this function does with a solid below:
    // `to_mesh(32)` after an optional sheet-metal fold.
    let root_cache = options.root_cache.as_deref();
    let segments = match options.mesh_segments {
        0 => crate::DEFAULT_MESH_SEGMENTS,
        n => n,
    };

    // Incremental: subtree fingerprints decide which carried-over solids
    // are still valid (salted with what else changes a result).
    let hashes = inc.as_ref().map(|_| {
        let fold = FOLD_SHEET_METAL.with(|f| f.get());
        let chord = DISPLAY_CHORD_TOL.with(|t| t.get());
        crate::incremental::subtree_hashes(
            &doc.nodes,
            (u64::from(segments)
                | (u64::from(fold) << 32)
                | (u64::from(DISPLAY_PREVIEW.with(|p| p.get())) << 33)
                | (u64::from(REFUSE_UNEVEN_SCALE.with(|r| r.get())) << 34))
                ^ chord.to_bits().rotate_left(17),
        )
    });
    let mut cache: HashMap<NodeId, Option<Solid>> = match (inc.as_deref_mut(), &hashes) {
        (Some(i), Some(h)) => i.take_valid(h),
        _ => HashMap::new(),
    };
    let fp_settings = FingerprintSettings {
        segments,
        fold_sheet_metal: FOLD_SHEET_METAL.with(|f| f.get()),
        chord_tol_mm: DISPLAY_CHORD_TOL.with(|t| t.get()),
        preview: DISPLAY_PREVIEW.with(|p| p.get()),
    };
    let lookup = |root: NodeId| -> (Option<RootKey>, Option<EvaluatedMesh>) {
        let Some(c) = root_cache else {
            return (None, None);
        };
        let key = root_fingerprint(root, &doc.nodes, &fp_settings);
        let hit = key.as_ref().and_then(|k| c.get(k));
        (key, hit)
    };
    let store = |key: &Option<RootKey>, mesh: &EvaluatedMesh| {
        if let (Some(c), Some(k)) = (root_cache, key) {
            // An empty mesh is "no geometry" — which is also what a failed
            // root looks like downstream. Never cache it; re-evaluating an
            // empty root costs nothing and a cached one could mask a fix.
            if !mesh.indices.is_empty() {
                c.put(k, mesh);
            }
        }
    };

    // Look every root and part definition up in the cache once, then
    // evaluate all the misses in parallel before the (order-preserving)
    // serial walk below consumes them. Roots are independent, and on a
    // many-root assembly evaluation was otherwise single-threaded. The
    // incremental path keeps its serial walk: its whole point is reusing
    // solids across edits, which the shared `cache` provides.
    let mut lookups: HashMap<NodeId, (Option<RootKey>, Option<EvaluatedMesh>)> = HashMap::new();
    let mut todo: Vec<NodeId> = Vec::new();
    if inc.is_none() {
        let mut queued: std::collections::HashSet<RootKey> = Default::default();
        let mut want = |id: NodeId, lookups: &mut HashMap<_, _>| {
            if lookups.contains_key(&id) {
                return;
            }
            let key = root_cache.and_then(|_| root_fingerprint(id, &doc.nodes, &fp_settings));
            if let Some(k) = &key {
                // Another node of the same shape is already queued: leave
                // this one to the serial walk, which hits the mesh the first
                // stores — exactly as it would without the pre-pass.
                if queued.contains(k) {
                    return;
                }
            }
            let hit = match (root_cache, &key) {
                (Some(c), Some(k)) => c.get(k),
                _ => None,
            };
            if hit.is_none() {
                todo.push(id);
                if let Some(k) = &key {
                    queued.insert(k.clone());
                }
            }
            lookups.insert(id, (key, hit));
        };
        for entry in doc.roots.iter().filter(|e| e.visible != Some(false)) {
            if find_imported_mesh(entry.root, &doc.nodes).is_some() {
                continue;
            }
            let eval_root = match root_cache {
                Some(_) => peel_rigid_placement(entry.root, &doc.nodes).0,
                None => entry.root,
            };
            want(eval_root, &mut lookups);
        }
        if let (Some(pd_map), Some(inst_list)) = (&doc.part_defs, &doc.instances) {
            if !inst_list.is_empty() {
                for part_def in pd_map.values() {
                    if find_imported_mesh(part_def.root, &doc.nodes).is_none() {
                        want(part_def.root, &mut lookups);
                    }
                }
            }
        }
    }
    if todo.len() <= 1 {
        todo.clear();
    }
    // The misses evaluate on the rayon pool while this thread walks the
    // roots in order, taking each result as it lands — so `on_root` (the
    // progressive viewport) sees part 0 as soon as part 0 is done, not
    // after the whole document is.
    // Visible roots the walk may land out of order (`on_root_ready`): each
    // pre-passed shape → the visible indices that place it.
    let total_visible_roots = doc
        .roots
        .iter()
        .filter(|e| e.visible != Some(false))
        .count();
    let ready = options.on_root_ready.as_ref();
    let mut early_targets: HashMap<NodeId, Vec<(usize, Option<Transform>)>> = HashMap::new();
    if let Some(f) = ready {
        for (vi, entry) in doc
            .roots
            .iter()
            .filter(|e| e.visible != Some(false))
            .enumerate()
        {
            if find_imported_mesh(entry.root, &doc.nodes).is_some() {
                continue;
            }
            let (eval_root, placement) = match root_cache {
                Some(_) => peel_rigid_placement(entry.root, &doc.nodes),
                None => (entry.root, None),
            };
            // A cache hit is final already: hand it over before the walk.
            if let Some((_, Some(hit))) = lookups.get(&eval_root) {
                f(
                    vi,
                    total_visible_roots,
                    &place_mesh(hit.clone(), placement.as_ref()),
                );
            } else if todo.contains(&eval_root) {
                early_targets
                    .entry(eval_root)
                    .or_default()
                    .push((vi, placement));
            }
        }
    }
    let arrived = |id: &NodeId, out: &MeshedRoot| {
        let (Some(f), Some(targets)) = (ready, early_targets.get(id)) else {
            return;
        };
        // Only a mesh the walk will use as-is; failures, empties (which may
        // fall back to a preview mesh) and NaN geometry land in order.
        let Ok(m) = out else { return };
        if m.mesh.indices.is_empty() || !mesh_is_finite(&m.mesh) {
            return;
        }
        for (vi, placement) in targets {
            f(
                *vi,
                total_visible_roots,
                &place_mesh(m.mesh.clone(), placement.as_ref()),
            );
        }
    };
    rayon::in_place_scope(|scope| {
        let mut pre = Prepass::start(scope, &todo, &doc.nodes, segments, clock);
        // Each pre-pass lookup is consumed once. A second root with the same
        // shape looks up again and — exactly as without the pre-pass — hits the
        // mesh the first one just stored.
        let mut lookup = |root: NodeId| lookups.remove(&root).unwrap_or_else(|| lookup(root));

        // Evaluate visible roots
        let mut parts: Vec<EvaluatedPart> = Vec::new();
        let mut solids = Vec::new();
        let mut root_keys: Vec<Option<String>> = Vec::new();
        let total_visible = doc
            .roots
            .iter()
            .filter(|e| e.visible != Some(false))
            .count();
        let landed = |parts: &Vec<EvaluatedPart>,
                      root_keys: &mut Vec<Option<String>>,
                      key: Option<String>| {
            root_keys.push(key);
            if let (Some(f), Some(part)) = (options.on_root.as_ref(), parts.last()) {
                f(parts.len() - 1, total_visible, &part.mesh);
            }
        };

        let mut solid_roots: Vec<NodeId> = Vec::new();
        for (idx, entry) in doc.roots.iter().enumerate() {
            if entry.visible == Some(false) {
                continue;
            }
            // Every visible root pushes exactly one entry onto `solids` below.
            solid_roots.push(entry.root);

            // Check for ImportedMesh chain
            if let Some(imported) = find_imported_mesh(entry.root, &doc.nodes) {
                let mesh = transform_imported_mesh(&imported);
                parts.push(EvaluatedPart {
                    mesh,
                    material: entry.material.clone(),
                    solid: None,
                });
                solids.push(None);
                landed(&parts, &mut root_keys, None);
                continue;
            }

            // With a cache, key a root on its shape and not its placement: a
            // rigid Translate/Rotate chain on top is peeled off, the shape under
            // it is evaluated, meshed and cached in its own frame, and the
            // placement is applied to the mesh. A posed assembly re-rendered
            // in a new pose is then all hits.
            let (eval_root, placement) = match root_cache {
                Some(_) => peel_rigid_placement(entry.root, &doc.nodes),
                None => (entry.root, None),
            };
            let (cache_key, cached) = lookup(eval_root);
            if let Some(mesh) = cached {
                parts.push(EvaluatedPart {
                    mesh: place_mesh(mesh, placement.as_ref()),
                    material: entry.material.clone(),
                    solid: None,
                });
                solids.push(None);
                landed(
                    &parts,
                    &mut root_keys,
                    cache_key
                        .as_ref()
                        .filter(|_| placement.is_none())
                        .map(|k| k.0.clone()),
                );
                continue;
            }

            // Incremental: an unchanged root reuses its solid and its mesh. A
            // peeled root caches its unplaced shape (`eval_root`'s subtree hash
            // excludes the placement), so moving a part only re-places it.
            let root_hash = hashes.as_ref().and_then(|h| h.get(&eval_root).copied());
            if let (Some(i), Some(h)) = (inc.as_deref_mut(), root_hash) {
                if let (Some(Some(solid)), Some(mesh)) =
                    (cache.get(&eval_root).cloned(), i.mesh(eval_root, h))
                {
                    // The cached mesh's face ids name the finished solid's
                    // faces, not the node's. Clash detection gets the node's.
                    let split = solid;
                    let solid = i
                        .root_solid(eval_root, h)
                        .unwrap_or_else(|| finish_root(split.clone()).0);
                    let key = placement
                        .is_none()
                        .then(|| cache_key.as_ref().map(|k| k.0.clone()))
                        .flatten();
                    let place = |s: Solid| match &placement {
                        Some(t) => s.apply_transform(t),
                        None => s,
                    };
                    parts.push(EvaluatedPart {
                        mesh: place_mesh(mesh, placement.as_ref()),
                        material: entry.material.clone(),
                        solid: Some(place(solid)),
                    });
                    solids.push(Some(place(split)));
                    landed(&parts, &mut root_keys, key);
                    continue;
                }
            }

            // Wrap eval + tessellate in catch_unwind so a kernel assertion
            // (e.g. `add_loop` invariant) turns into a per-root failure
            // instead of aborting the whole scene. AssertUnwindSafe is safe
            // here: cache/timings populated for earlier nodes stay valid
            // even if this root's evaluation panics mid-way.
            let eval_outcome = match pre.take(&eval_root, &mut node_timings, &arrived) {
                Some(done) => done,
                None => evaluate_and_mesh(
                    eval_root,
                    &doc.nodes,
                    &mut cache,
                    segments,
                    clock,
                    &mut node_timings,
                ),
            };
            if let Ok(m) = &eval_outcome {
                tessellate_ms += m.mesh_ms;
                if let Some(nt) = node_timings.get_mut(&entry.root.to_string()) {
                    nt.mesh_ms = m.mesh_ms;
                }
                if let Some(nt) = node_timings.get(&eval_root.to_string()) {
                    let name = doc.nodes.get(&entry.root).and_then(|n| n.name.clone());
                    root_ms.push((
                        name.unwrap_or_else(|| format!("root[{idx}]")),
                        nt.eval_ms + m.mesh_ms,
                    ));
                }
            }

            // A full-quality pass that loses a root (a kernel panic, or an
            // empty tessellation) must not blank a part the preview LOD drew:
            // fall back to the cached preview mesh. The failure is still
            // reported. Seen on Voron 2.4 on Apple silicon: one part panicked
            // in the refine and vanished when the refined scene swapped in.
            let preview_fallback = || -> Option<EvaluatedMesh> {
                let c = root_cache?;
                if fp_settings.preview {
                    return None;
                }
                let settings = FingerprintSettings {
                    preview: true,
                    ..fp_settings.clone()
                };
                let key = root_fingerprint(eval_root, &doc.nodes, &settings)?;
                c.get(&key).filter(|m| !m.indices.is_empty())
            };
            // A mesh with non-finite coordinates (e.g. a 1e300 mm sphere
            // overflowing the f32 vertex buffer) is a failure, not a part:
            // never hand a renderer or exporter NaN/inf geometry as success.
            let eval_outcome = match eval_outcome {
                Ok(m) if !mesh_is_finite(&m.mesh) => Err(
                    "geometry has non-finite coordinates (dimensions too large or invalid)"
                        .to_string(),
                ),
                other => other,
            };
            let mut from_preview = false;
            let eval_outcome = match eval_outcome {
                Ok(m) if m.mesh.indices.is_empty() && m.solid.is_some() => match preview_fallback()
                {
                    Some(mesh) => {
                        from_preview = true;
                        Ok(MeshedOk {
                            mesh,
                            solid: None,
                            split: None,
                            mesh_ms: m.mesh_ms,
                            empty: m.empty,
                            lints: m.lints,
                        })
                    }
                    None => Ok(m),
                },
                other => other,
            };
            match eval_outcome {
                Ok(MeshedOk {
                    mesh,
                    solid,
                    split,
                    empty: why_empty,
                    lints,
                    ..
                }) => {
                    // A root the kernel knows is the wrong solid is reported,
                    // and never cached: a cache hit carries no solid, so the
                    // warning would vanish on the next evaluation.
                    let wrong: Vec<String> = solid
                        .as_ref()
                        .map(|s| s.wrong_geometry_events().map(|e| e.to_string()).collect())
                        .unwrap_or_default();
                    // A stand-in preview mesh never goes in under the full key.
                    // Nor does a root with a lint, or an empty one: like a wrong
                    // one, a cache hit re-evaluates nothing, so the warning or the
                    // reason would vanish.
                    let clean = wrong.is_empty() && lints.is_empty() && why_empty.is_none();
                    if !from_preview && clean {
                        store(&cache_key, &mesh);
                    }
                    if !wrong.is_empty() {
                        warnings.push(RootFailure {
                            scope: format!("root[{idx}]"),
                            node_id: entry.root,
                            error: format!("geometry is known to be wrong: {}", wrong.join("; ")),
                        });
                    }
                    empty.extend(why_empty.map(|error| RootFailure {
                        scope: format!("root[{idx}]"),
                        node_id: entry.root,
                        error,
                    }));
                    warnings.extend(lints.into_iter().map(|error| RootFailure {
                        scope: format!("root[{idx}]"),
                        node_id: entry.root,
                        error,
                    }));
                    if let (Some(s), Some(i), Some(h)) = (&solid, inc.as_deref_mut(), root_hash) {
                        i.put_mesh(eval_root, h, &mesh);
                        i.put_root_solid(eval_root, h, s);
                    }
                    // A peeled root's key names the unplaced shape, which a mesh
                    // bundle cannot stand in for: report none.
                    let key =
                        (!mesh.indices.is_empty() && placement.is_none() && !from_preview && clean)
                            .then(|| cache_key.as_ref().map(|k| k.0.clone()))
                            .flatten();
                    let mesh = place_mesh(mesh, placement.as_ref());
                    let place = |s: Option<Solid>| match (&placement, s) {
                        (Some(t), Some(s)) => Some(s.apply_transform(t)),
                        (_, s) => s,
                    };
                    let solid = place(solid);
                    // Clash detection intersects roots: it gets the split
                    // solid wherever merging changed anything.
                    let for_clash = match split {
                        Some(s) => place(Some(s)),
                        None => solid.clone(),
                    };
                    parts.push(EvaluatedPart {
                        mesh,
                        material: entry.material.clone(),
                        solid,
                    });
                    solids.push(for_clash);
                    landed(&parts, &mut root_keys, key);
                }
                Err(error) => {
                    failures.push(RootFailure {
                        scope: format!("root[{idx}]"),
                        node_id: entry.root,
                        error,
                    });
                    let mesh = preview_fallback()
                        .map(|m| place_mesh(m, placement.as_ref()))
                        .unwrap_or_else(EvaluatedMesh::empty);
                    parts.push(EvaluatedPart {
                        mesh,
                        material: entry.material.clone(),
                        solid: None,
                    });
                    solids.push(None);
                    landed(&parts, &mut root_keys, None);
                }
            }
        }

        // Assembly mode
        let mut part_defs = None;
        let mut instances = None;
        let t_assembly = clock.map(|c| c.now_ms());

        if let (Some(pd_map), Some(inst_list)) = (&doc.part_defs, &doc.instances) {
            if !pd_map.is_empty() && !inst_list.is_empty() {
                let world_transforms = solve_forward_kinematics(doc);

                let mut eval_part_defs = Vec::new();
                let mut part_def_meshes: HashMap<String, EvaluatedMesh> = HashMap::new();

                for (id, part_def) in pd_map {
                    // ImportedMesh (e.g. browser-loaded STL/DAE for a URDF link)
                    // bypasses the CSG evaluator: the kernel can't turn a
                    // triangle soup back into a BRep solid, so we apply the
                    // accumulated transform chain to the raw vertex data and
                    // hand the result to the renderer directly. URDFs use this
                    // path for every link whose <visual> is a <mesh>.
                    if let Some(imported) = find_imported_mesh(part_def.root, &doc.nodes) {
                        let mesh = transform_imported_mesh(&imported);
                        part_def_meshes.insert(id.clone(), mesh.clone());
                        eval_part_defs.push(EvaluatedPartDef {
                            id: id.clone(),
                            mesh,
                            solid: None,
                        });
                        continue;
                    }

                    let (cache_key, cached) = lookup(part_def.root);
                    if let Some(mesh) = cached {
                        part_def_meshes.insert(id.clone(), mesh.clone());
                        eval_part_defs.push(EvaluatedPartDef {
                            id: id.clone(),
                            mesh,
                            solid: None,
                        });
                        continue;
                    }

                    // Incremental: an unchanged part def reuses its mesh.
                    let def_hash = hashes.as_ref().and_then(|h| h.get(&part_def.root).copied());
                    if let (Some(i), Some(h)) = (inc.as_deref_mut(), def_hash) {
                        if matches!(cache.get(&part_def.root), Some(Some(_))) {
                            if let Some(mesh) = i.mesh(part_def.root, h) {
                                part_def_meshes.insert(id.clone(), mesh.clone());
                                eval_part_defs.push(EvaluatedPartDef {
                                    id: id.clone(),
                                    mesh,
                                    solid: None,
                                });
                                continue;
                            }
                        }
                    }

                    let outcome = match pre.take(&part_def.root, &mut node_timings, &|_, _| {}) {
                        Some(done) => done,
                        None => evaluate_and_mesh(
                            part_def.root,
                            &doc.nodes,
                            &mut cache,
                            segments,
                            clock,
                            &mut node_timings,
                        ),
                    };
                    let (mesh, solid) = match outcome {
                        Ok(MeshedOk {
                            mesh: m,
                            solid,
                            mesh_ms,
                            empty: why_empty,
                            lints,
                            ..
                        }) => {
                            tessellate_ms += mesh_ms;
                            if let Some(nt) = node_timings.get(&part_def.root.to_string()) {
                                root_ms.push((format!("partDef {id}"), nt.eval_ms + mesh_ms));
                            }
                            // Same rule as roots: a known-wrong definition is
                            // reported and never cached (a hit has no solid).
                            let wrong: Vec<String> = solid
                                .as_ref()
                                .map(|s| s.wrong_geometry_events().map(|e| e.to_string()).collect())
                                .unwrap_or_default();
                            if wrong.is_empty() && lints.is_empty() && why_empty.is_none() {
                                store(&cache_key, &m);
                            }
                            warnings.extend(lints.into_iter().map(|error| RootFailure {
                                scope: format!("partDef[{id:?}]"),
                                node_id: part_def.root,
                                error,
                            }));
                            if !wrong.is_empty() {
                                warnings.push(RootFailure {
                                    scope: format!("partDef[{id:?}]"),
                                    node_id: part_def.root,
                                    error: format!(
                                        "geometry is known to be wrong: {}",
                                        wrong.join("; ")
                                    ),
                                });
                            }
                            empty.extend(why_empty.map(|error| RootFailure {
                                scope: format!("partDef[{id:?}]"),
                                node_id: part_def.root,
                                error,
                            }));
                            if let (Some(i), Some(h)) = (inc.as_deref_mut(), def_hash) {
                                if matches!(cache.get(&part_def.root), Some(Some(_))) {
                                    i.put_mesh(part_def.root, h, &m);
                                }
                            }
                            (m, solid)
                        }
                        Err(error) => {
                            failures.push(RootFailure {
                                scope: format!("partDef[{id:?}]"),
                                node_id: part_def.root,
                                error,
                            });
                            (EvaluatedMesh::empty(), None)
                        }
                    };
                    part_def_meshes.insert(id.clone(), mesh.clone());
                    eval_part_defs.push(EvaluatedPartDef {
                        id: id.clone(),
                        mesh,
                        solid,
                    });
                }

                let mut eval_instances = Vec::new();
                for inst in inst_list {
                    let mesh = match part_def_meshes.get(&inst.part_def_id) {
                        Some(m) => m.clone(),
                        None => continue,
                    };

                    let world_transform =
                        world_transforms.get(&inst.id).cloned().or(inst.transform);

                    let part_def = pd_map.get(&inst.part_def_id);
                    let material = inst
                        .material
                        .clone()
                        .or_else(|| part_def.and_then(|pd| pd.default_material.clone()))
                        .unwrap_or_else(|| "default".to_string());

                    eval_instances.push(EvaluatedInstance {
                        instance_id: inst.id.clone(),
                        part_def_id: inst.part_def_id.clone(),
                        name: inst.name.clone(),
                        mesh,
                        material,
                        transform: world_transform,
                    });
                }

                part_defs = Some(eval_part_defs);
                instances = Some(eval_instances);
            }
        }

        let assembly_ms = match (t_assembly, clock) {
            (Some(t0), Some(c)) => c.now_ms() - t0,
            _ => 0.0,
        };

        // Clash detection. Broadphase first: blind pairwise `intersection`
        // across all roots is O(n²) BRep booleans, which is fatal for
        // many-root scenes (an imported chip die has ~90k roots). Compute
        // each solid's AABB once, sort by min-x, and sweep — only pairs whose
        // boxes overlap reach the kernel. AABB-disjoint pairs intersect to
        // empty anyway, so skipping them is behavior-preserving.
        let mut clashes = Vec::new();
        let t_clash = clock.map(|c| c.now_ms());
        // Incremental: a pair whose two roots are unchanged (fingerprints cover
        // placement) reuses last evaluation's intersection.
        let mut clash_prev = inc.as_deref_mut().map(|i| i.take_clashes());
        let mut clash_next: HashMap<(u64, u64), Option<EvaluatedMesh>> = HashMap::new();
        let pair_key = |i: usize, j: usize| -> Option<(u64, u64)> {
            let h = hashes.as_ref()?;
            Some((*h.get(solid_roots.get(i)?)?, *h.get(solid_roots.get(j)?)?))
        };
        if !options.skip_clash_detection && solids.len() >= 2 {
            let boxes: Vec<Option<([f64; 3], [f64; 3])>> = solids
                .iter()
                .map(|s| s.as_ref().map(|s| s.bounding_box()))
                .collect();
            let mut order: Vec<usize> = (0..solids.len()).filter(|&i| boxes[i].is_some()).collect();
            order.sort_by(|&a, &b| {
                let ax = boxes[a].as_ref().unwrap().0[0];
                let bx = boxes[b].as_ref().unwrap().0[0];
                ax.partial_cmp(&bx).unwrap_or(std::cmp::Ordering::Equal)
            });
            for (k, &i) in order.iter().enumerate() {
                let (min_i, max_i) = boxes[i].as_ref().unwrap();
                for &j in &order[k + 1..] {
                    let (min_j, max_j) = boxes[j].as_ref().unwrap();
                    if min_j[0] > max_i[0] {
                        break; // sorted by min-x: no later j can overlap i
                    }
                    if min_j[1] > max_i[1]
                        || max_j[1] < min_i[1]
                        || min_j[2] > max_i[2]
                        || max_j[2] < min_i[2]
                    {
                        continue;
                    }
                    if let (Some(a), Some(b)) = (&solids[i], &solids[j]) {
                        let key = pair_key(i, j);
                        let reused = match (&mut clash_prev, key) {
                            (Some(prev), Some(k)) => prev.remove(&k),
                            _ => None,
                        };
                        let clash = reused.unwrap_or_else(|| {
                            let intersection = a.intersection(b);
                            if intersection.is_empty() {
                                return None;
                            }
                            let tri = intersection.to_mesh(16);
                            (!tri.vertices.is_empty()).then(|| tri_to_evaluated(&tri))
                        });
                        if let Some(m) = &clash {
                            clashes.push(m.clone());
                        }
                        if let Some(k) = key {
                            clash_next.insert(k, clash);
                        }
                    }
                }
            }
        }
        if let Some(i) = inc.as_deref_mut() {
            i.put_clashes(clash_next);
        }
        let clash_ms = match (t_clash, clock) {
            (Some(t0), Some(c)) => c.now_ms() - t0,
            _ => 0.0,
        };

        if let (Some(i), Some(h)) = (inc, &hashes) {
            i.put_back(cache, h);
        }

        let timing = t_start.map(|t0| EvalTiming {
            total_ms: clock.unwrap().now_ms() - t0,
            parse_ms: None,
            serialize_ms: None,
            tessellate_ms,
            clash_ms,
            assembly_ms,
            nodes: node_timings,
            roots: root_ms,
        });

        Ok(EvaluatedScene {
            parts,
            part_defs,
            instances,
            clashes,
            failures,
            warnings,
            empty,
            timing,
            root_keys,
        })
    })
}

/// A named scene-root solid, for BRep-preserving exports (STEP).
#[derive(Debug, Clone)]
pub struct RootSolid {
    /// The root node id.
    pub node_id: NodeId,
    /// The root node's name, if it has one.
    pub name: Option<String>,
    /// The evaluated kernel solid (BRep preserved where the ops allow it).
    /// `None` when the root produced no kernel solid at all (e.g. an
    /// `ImportedMesh` chain) — callers exporting exact geometry should
    /// refuse these by name rather than silently dropping the part.
    pub solid: Option<Solid>,
    /// Why `solid` holds no geometry, when it is an empty solid (see
    /// [`crate::empty_root`]). It must not be written as a part.
    pub empty: Option<String>,
}

/// Evaluate every visible scene root to a kernel [`Solid`], preserving the
/// BRep representation where the operation chain allows it (primitives,
/// booleans, transforms, fillets, sweeps, ...).
///
/// Unlike [`evaluate_document`] this never tessellates, so the result is
/// suitable for exact exports such as STEP. Roots that evaluate to no
/// geometry (e.g. `ImportedMesh` chains) are skipped.
///
/// Round shapes scaled by different amounts per direction come out wrong
/// here; use [`crate::checked`], which returns an error for them.
pub fn evaluate_root_solids(doc: &Document) -> Result<Vec<RootSolid>, EvalError> {
    // Resolve parameters + bindings, mirroring evaluate_document.
    let resolved_owned;
    let doc: &Document = if doc.parameters.is_empty() && doc.bindings.is_empty() {
        doc
    } else {
        let (d, _env) = crate::resolve::resolve_document_cloned(doc)
            .map_err(|e| EvalError::ResolveBindings(e.to_string()))?;
        resolved_owned = d;
        &resolved_owned
    };

    let mut cache: HashMap<NodeId, Option<Solid>> = HashMap::new();
    let mut out = Vec::new();
    for entry in &doc.roots {
        if entry.visible == Some(false) {
            continue;
        }
        let solid = evaluate_node(entry.root, &doc.nodes, &mut cache)?.map(|s| finish_root(s).0);
        let name = doc.nodes.get(&entry.root).and_then(|n| n.name.clone());
        let empty = solid
            .as_ref()
            .filter(|s| crate::empty_root::has_no_geometry(s))
            .map(|_| crate::empty_root::empty_reason(entry.root, &doc.nodes, &cache));
        out.push(RootSolid {
            node_id: entry.root,
            name,
            solid,
            empty,
        });
    }
    Ok(out)
}

/// Recursively evaluate a node, with caching.
pub fn evaluate_node(
    node_id: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
) -> Result<Option<Solid>, EvalError> {
    if let Some(cached) = cache.get(&node_id) {
        return Ok(cached.clone());
    }

    let node = nodes.get(&node_id).ok_or(EvalError::MissingNode(node_id))?;

    let mut result = evaluate_op(&node.op, nodes, cache)?;
    scope_primitive_names(node_id, &node.op, &mut result);
    attribute_losses(node_id, &mut result)?;
    cache.insert(node_id, result.clone());
    Ok(result)
}

/// The solid that leaves evaluation for a root: the node's solid with the
/// coplanar fragments its booleans left merged back into single faces
/// ([`Solid::merge_coplanar_faces`]).
///
/// At the root's exit and nowhere earlier. The node cache keeps the split
/// solid, so every boolean — including one in another root that uses this
/// node as an operand — consumes faces in the shapes the splitters produce.
/// Both earlier placements were measured and broke something: merging after
/// every kernel boolean left the open-fusor chamber with 8 non-manifold
/// edges, and merging each boolean node's result made the shell-ring
/// document's later mesh-fallback union non-manifold (3146 edges). What is
/// merged here is only ever meshed, picked and exported.
/// `VCAD_NO_FACE_MERGE=1` turns it off.
///
/// Returns the finished solid and, when merging changed it, the split solid
/// it came from — which is what anything that runs a further boolean on a
/// root (clash detection) must use.
fn finish_root(solid: Solid) -> (Solid, Option<Solid>) {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *OFF.get_or_init(|| std::env::var_os("VCAD_NO_FACE_MERGE").is_some()) {
        return (solid, None);
    }
    match solid.try_merge_coplanar_faces() {
        Some(merged) => (merged, Some(solid)),
        None => (solid, None),
    }
}

/// A root (or part definition) evaluated and tessellated.
#[derive(Clone)]
struct MeshedOk {
    mesh: EvaluatedMesh,
    solid: Option<Solid>,
    /// The solid before [`finish_root`] merged it, when that changed it.
    split: Option<Solid>,
    /// Tessellation wall time, when a clock is set.
    mesh_ms: f64,
    /// Why there is a solid but no mesh ([`crate::empty_root`]).
    empty: Option<String>,
    /// [`crate::empty_difference`] warnings for the root's subtree.
    lints: Vec<String>,
}

/// [`MeshedOk`], or the failure text a [`RootFailure`] carries (an
/// evaluation error, or a kernel panic caught at the root).
type MeshedRoot = Result<MeshedOk, String>;

/// Evaluate `root` and tessellate its solid at `segments`, turning an error
/// or a kernel panic into the root's failure text. A panic leaves `cache`
/// and `timings` holding whatever earlier nodes populated, which stays valid
/// (hence `AssertUnwindSafe`).
fn evaluate_and_mesh(
    root: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
    segments: u32,
    clock: Option<&dyn Clock>,
    timings: &mut HashMap<String, NodeTiming>,
) -> MeshedRoot {
    let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<MeshedOk, EvalError> {
        #[cfg(feature = "panic-injection")]
        if nodes.get(&root).and_then(|n| n.name.as_deref()) == Some(crate::PANIC_INJECTION_NODE) {
            panic!("injected by the panic-injection test hook");
        }
        let evaluated = evaluate_node_timed(root, nodes, cache, clock, timings)?;
        let lints = crate::empty_difference::empty_difference_lints(root, nodes, cache);
        match evaluated {
            Some(s) => {
                // The merge is timed with the tessellation it gates.
                let t_mesh = clock.map(|c| c.now_ms());
                let (s, split) = finish_root(s);
                let chord = DISPLAY_CHORD_TOL.with(|t| t.get());
                let sides = s.mesh_segments(segments);
                let tri = if DISPLAY_PREVIEW.with(|p| p.get()) {
                    s.to_preview_mesh(segments, chord)
                } else if chord > 0.0 {
                    s.to_mesh_with_chord(sides, chord)
                } else {
                    s.to_mesh(sides)
                };
                let mesh_ms = match (t_mesh, clock) {
                    (Some(t0), Some(c)) => c.now_ms() - t0,
                    _ => 0.0,
                };
                let empty = tri
                    .indices
                    .is_empty()
                    .then(|| crate::empty_root::empty_reason(root, nodes, cache));
                Ok(MeshedOk {
                    mesh: tri_to_evaluated_render(tri),
                    solid: Some(s),
                    split,
                    mesh_ms,
                    empty,
                    lints,
                })
            }
            None => Ok(MeshedOk {
                mesh: EvaluatedMesh::empty(),
                solid: None,
                split: None,
                mesh_ms: 0.0,
                empty: None,
                lints,
            }),
        }
    }));
    match outcome {
        Ok(Ok(m)) => Ok(m),
        Ok(Err(err)) => Err(err.to_string()),
        Err(panic_payload) => Err(format!("kernel panic: {}", panic_message(&panic_payload))),
    }
}

/// One pre-pass result: the root, its outcome, and the node timings its
/// evaluation recorded.
type PrepassItem = (NodeId, MeshedRoot, HashMap<String, NodeTiming>);

/// [`evaluate_and_mesh`] for a batch of roots on the rayon pool, consumed
/// in order as results land.
///
/// Workers pull roots in document order from a shared counter, so results
/// arrive roughly in the order the walk asks for them and the progressive
/// viewport fills front to back. Each worker keeps its own node cache: a
/// subtree shared between two roots is evaluated by both — cheap next to
/// serialising every root, and it keeps the tasks independent. The
/// sheet-metal fold flag and the display chord tolerance are thread-local,
/// so they are carried into each worker explicitly.
struct Prepass {
    rx: Option<std::sync::mpsc::Receiver<PrepassItem>>,
    pending: std::collections::HashSet<NodeId>,
    done: HashMap<NodeId, MeshedRoot>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Prepass {
    fn start<'s>(
        scope: &rayon::Scope<'s>,
        roots: &'s [NodeId],
        nodes: &'s HashMap<NodeId, vcad_ir::Node>,
        segments: u32,
        clock: Option<&'s dyn Clock>,
    ) -> Self {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        let cancel = Arc::new(AtomicBool::new(false));
        // wasm32 has no rayon worker threads: a spawned job only runs when the
        // scope unwinds, so blocking on its result below would wait forever
        // (every document evaluation in the WASM kernel hung). Evaluate the
        // roots inline there, as before the pre-pass.
        if roots.is_empty() || cfg!(target_arch = "wasm32") {
            return Self {
                rx: None,
                pending: Default::default(),
                done: HashMap::new(),
                cancel,
            };
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let next = Arc::new(AtomicUsize::new(0));
        let fold = FOLD_SHEET_METAL.with(|f| f.get());
        let chord = DISPLAY_CHORD_TOL.with(|t| t.get());
        let preview = DISPLAY_PREVIEW.with(|t| t.get());
        let refuse = REFUSE_UNEVEN_SCALE.with(|t| t.get());
        let workers = rayon::current_num_threads().clamp(1, roots.len());
        for _ in 0..workers {
            let (tx, next, cancel) = (tx.clone(), next.clone(), cancel.clone());
            scope.spawn(move |_| {
                let prev_fold = FOLD_SHEET_METAL.with(|f| f.replace(fold));
                let prev_chord = DISPLAY_CHORD_TOL.with(|t| t.replace(chord));
                let prev_preview = DISPLAY_PREVIEW.with(|t| t.replace(preview));
                let prev_refuse = REFUSE_UNEVEN_SCALE.with(|t| t.replace(refuse));
                while !cancel.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&root) = roots.get(i) else { break };
                    let mut cache = HashMap::new();
                    let mut local = HashMap::new();
                    let out =
                        evaluate_and_mesh(root, nodes, &mut cache, segments, clock, &mut local);
                    if tx.send((root, out, local)).is_err() {
                        break;
                    }
                }
                FOLD_SHEET_METAL.with(|f| f.set(prev_fold));
                DISPLAY_CHORD_TOL.with(|t| t.set(prev_chord));
                DISPLAY_PREVIEW.with(|t| t.set(prev_preview));
                REFUSE_UNEVEN_SCALE.with(|t| t.set(prev_refuse));
            });
        }
        Self {
            rx: Some(rx),
            pending: roots.iter().copied().collect(),
            done: HashMap::new(),
            cancel,
        }
    }

    /// The pre-pass outcome for `root`, waiting for it if it is still being
    /// evaluated; `None` when the pre-pass never had it. Each root is handed
    /// out once. Other roots that finish while it waits go to `arrived`
    /// (the out-of-order progressive hook) as they come in.
    fn take(
        &mut self,
        root: &NodeId,
        timings: &mut HashMap<String, NodeTiming>,
        arrived: &dyn Fn(&NodeId, &MeshedRoot),
    ) -> Option<MeshedRoot> {
        if let Some(r) = self.done.remove(root) {
            return Some(r);
        }
        if !self.pending.contains(root) {
            return None;
        }
        let rx = self.rx.as_ref()?;
        while let Ok((id, out, local)) = rx.recv() {
            self.pending.remove(&id);
            timings.extend(local);
            if id == *root {
                return Some(out);
            }
            arrived(&id, &out);
            self.done.insert(id, out);
        }
        // Every worker stopped without sending this root (a worker thread
        // died): the caller evaluates it inline.
        self.pending.remove(root);
        None
    }
}

impl Drop for Prepass {
    fn drop(&mut self) {
        // An early return (error) must not leave the pool grinding through
        // roots nobody will read.
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Recursively evaluate a node with timing instrumentation.
fn evaluate_node_timed(
    node_id: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
    clock: Option<&dyn Clock>,
    timings: &mut HashMap<String, NodeTiming>,
) -> Result<Option<Solid>, EvalError> {
    if let Some(cached) = cache.get(&node_id) {
        return Ok(cached.clone());
    }

    let node = nodes.get(&node_id).ok_or(EvalError::MissingNode(node_id))?;

    let t0 = clock.map(|c| c.now_ms());
    let mut result = evaluate_op_timed(&node.op, nodes, cache, clock, timings)?;
    scope_primitive_names(node_id, &node.op, &mut result);
    attribute_losses(node_id, &mut result)?;
    if let Some(t0) = t0 {
        let eval_ms = clock.unwrap().now_ms() - t0;
        timings.insert(
            node_id.to_string(),
            NodeTiming {
                op: op_name(&node.op),
                eval_ms,
                mesh_ms: 0.0, // filled in by caller during tessellation
            },
        );
    }

    cache.insert(node_id, result.clone());
    Ok(result)
}

/// Lift a kernel blend result into the evaluator's error channel.
///
/// The kernel used to hand back the *unmodified* solid when a fillet,
/// chamfer, blend, or shell couldn't be applied — a wrong answer with no
/// signal attached. Surfacing it as an `EvalError` means a document with
/// an inapplicable radius fails loudly instead of quietly exporting
/// square edges.
fn blend_result(
    r: Option<Result<Solid, vcad_kernel::BlendError>>,
    op: &'static str,
    child: NodeId,
) -> Result<Option<Solid>, EvalError> {
    match r {
        None => Ok(None),
        Some(Ok(s)) => Ok(Some(s)),
        Some(Err(e)) => Err(EvalError::Blend {
            op,
            child,
            message: e.to_string(),
        }),
    }
}

fn evaluate_op(
    op: &CsgOp,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
) -> Result<Option<Solid>, EvalError> {
    evaluate_op_timed(op, nodes, cache, None, &mut HashMap::new())
}

fn evaluate_op_timed(
    op: &CsgOp,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
    clock: Option<&dyn Clock>,
    timings: &mut HashMap<String, NodeTiming>,
) -> Result<Option<Solid>, EvalError> {
    // Helper to evaluate child nodes with timing
    let mut eval_child = |id: NodeId,
                          cache: &mut HashMap<NodeId, Option<Solid>>|
     -> Result<Option<Solid>, EvalError> {
        evaluate_node_timed(id, nodes, cache, clock, timings)
    };

    match op {
        CsgOp::Cube { size } => Ok(Some(Solid::cube(size.x, size.y, size.z))),

        CsgOp::Cylinder {
            radius,
            height,
            segments,
        } => Ok(Some(Solid::cylinder(*radius, *height, *segments))),

        CsgOp::Sphere { radius, segments } => Ok(Some(Solid::sphere(*radius, *segments))),

        CsgOp::Cone {
            radius_bottom,
            radius_top,
            height,
            segments,
        } => Ok(Some(Solid::cone(
            *radius_bottom,
            *radius_top,
            *height,
            *segments,
        ))),

        CsgOp::Torus {
            major_radius,
            minor_radius,
            segments,
        } => Ok(Some(Solid::torus(*major_radius, *minor_radius, *segments))),

        CsgOp::Wedge { size } => Ok(Some(Solid::wedge(size.x, size.y, size.z))),

        CsgOp::Prism {
            sides,
            radius,
            height,
        } => Ok(Some(Solid::prism(*sides, *radius, *height))),

        CsgOp::SpurGear { .. } => spur_gear_solid(op).map(Some),

        CsgOp::Empty => Ok(Some(Solid::empty())),

        CsgOp::Union { left, right } => {
            // A left-leaning chain `((a ∪ b) ∪ c) ∪ … ∪ n` — what every
            // `[pipe … [union x] [union y] …]` compiles to — is kept in
            // its authored order while that stays analytic, and reassociated
            // only when it does not. See `union_solids` for why.
            let operand_ids = collect_union_chain(*left, *right, nodes);
            if operand_ids.len() > 2 {
                // 1. As authored. If every union stays analytic this IS the
                //    result, bit for bit what the chain always produced.
                let mut authored = Vec::with_capacity(operand_ids.len());
                let mut joins = Vec::with_capacity(operand_ids.len());
                for (id, join) in operand_ids.iter().zip(union_chain_joins(*left, nodes)) {
                    if let Some(s) = eval_child(*id, cache)? {
                        authored.push(s);
                        joins.push(join);
                    }
                }
                if authored.len() < 2 {
                    return Ok(authored.pop());
                }
                let failed_at = match union_fold_analytic(&authored) {
                    Ok(clean) => return Ok(Some(clean)),
                    Err(i) => i,
                };
                // 2. The authored order went non-analytic at `failed_at`, and
                //    every union after it would be a mesh boolean. If that
                //    tail is long, search for an association that stays
                //    clean: same-rotation operands fused in their own frame,
                //    then smallest-first pairing. A short tail is left alone —
                //    there is little to save, and the mesh path's result for
                //    such documents is calibrated (`tests/shell_ring_manifold.rs`).
                let tail = authored.len().saturating_sub(failed_at);
                if tail > UNION_SEARCH_MIN_TAIL && std::env::var_os("VCAD_NO_UNION_TREE").is_none()
                {
                    let mut grouped = Vec::with_capacity(operand_ids.len());
                    for group in group_by_rotation(&operand_ids, nodes) {
                        match group {
                            UnionOperand::Single(id) => {
                                if let Some(s) = eval_child(id, cache)? {
                                    grouped.push(s);
                                }
                            }
                            // R(a) ∪ R(b) = R(a ∪ b): fuse the group in its own
                            // unrotated frame, then rotate once.
                            UnionOperand::Rotated { angles, children } => {
                                let mut inner = Vec::with_capacity(children.len());
                                for c in &children {
                                    if let Some(s) = eval_child(*c, cache)? {
                                        inner.push(s);
                                    }
                                }
                                let fused = match inner.len() {
                                    0 => None,
                                    1 => inner.pop(),
                                    _ => Some(union_group(inner)),
                                };
                                if let Some(f) = fused {
                                    grouped.push(f.apply_transform(&rotation_transform(&angles)));
                                }
                            }
                        }
                    }
                    if let Some(found) = union_tree(&grouped, batch_budget()) {
                        return Ok(Some(found));
                    }
                }
                // 3. Nothing clean exists within budget: the authored fold, to
                //    completion, exactly as before.
                return Ok(Some(union_chain(authored, &joins)));
            }
            let l = eval_child(*left, cache)?;
            let r = eval_child(*right, cache)?;
            match (l, r) {
                (Some(l), Some(r)) => Ok(Some(l.union(&r))),
                (Some(l), None) => Ok(Some(l)),
                (None, Some(r)) => Ok(Some(r)),
                (None, None) => Ok(None),
            }
        }

        CsgOp::Difference { left, right } => {
            // A left-leaning chain `((base - t1) - t2) - ... - tn` whose
            // tools do not touch each other is cut in ONE difference against
            // their union rather than n chained ones. See
            // `collect_difference_chain` for why that is worth the trouble.
            let (base_id, tool_ids) = collect_difference_chain(*left, *right, nodes);
            if tool_ids.len() > 1 {
                let base = eval_child(base_id, cache)?;
                let mut tools = Vec::with_capacity(tool_ids.len());
                let mut ids = Vec::with_capacity(tool_ids.len());
                for id in tool_ids {
                    if let Some(t) = eval_child(id, cache)? {
                        tools.push(t);
                        ids.push(id);
                    }
                }
                if let Some(base) = base {
                    if tools.is_empty() {
                        return Ok(Some(base));
                    }
                    let pieces = tool_pieces(&base, &tools, &ids, nodes, cache, &mut eval_child)?;
                    let cut = cut_chain(base.clone(), &tools)?;
                    return Ok(Some(cut_by_pieces(&base, pieces, &tools, cut)));
                }
                return Ok(None);
            }
            let l = eval_child(*left, cache)?;
            let r = eval_child(*right, cache)?;
            match (l, r) {
                (Some(l), Some(r)) => {
                    let tools = std::slice::from_ref(&r);
                    let pieces = tool_pieces(&l, tools, &[*right], nodes, cache, &mut eval_child)?;
                    Ok(Some(cut_by_pieces(&l, pieces, tools, l.difference(&r))))
                }
                (Some(l), None) => Ok(Some(l)),
                _ => Ok(None),
            }
        }

        CsgOp::Intersection { left, right } => {
            let l = eval_child(*left, cache)?;
            let r = eval_child(*right, cache)?;
            match (l, r) {
                (Some(l), Some(r)) => Ok(Some(l.intersection(&r))),
                _ => Ok(None),
            }
        }

        CsgOp::Translate { .. } | CsgOp::Rotate { .. } | CsgOp::Scale { .. } => {
            // Fuse chains of Translate/Rotate/Scale into a single transform
            // to avoid cloning the BRep once per transform node.
            let (composed, inner_child) = collect_transform_chain(op, nodes);
            let c = eval_child(inner_child, cache)?;
            if let (true, Some(s)) = (REFUSE_UNEVEN_SCALE.with(|r| r.get()), &c) {
                if let Some(why) = s.uneven_scale(&composed) {
                    return Err(EvalError::UnevenScale {
                        part: chain_name(op, nodes),
                        why,
                    });
                }
            }
            Ok(c.map(|s| s.apply_transform(&composed)))
        }

        CsgOp::Mirror {
            child,
            plane_origin,
            plane_normal,
        } => {
            let c = eval_child(*child, cache)?;
            Ok(c.map(|s| {
                s.mirror(
                    [plane_origin.x, plane_origin.y, plane_origin.z],
                    [plane_normal.x, plane_normal.y, plane_normal.z],
                )
            }))
        }

        CsgOp::LinearPattern {
            child,
            direction,
            count,
            spacing,
        } => {
            check_pattern_count(*count)?;
            let c = eval_child(*child, cache)?;
            Ok(c.map(|s| s.linear_pattern(to_vec3(direction), *count, *spacing)))
        }

        CsgOp::CircularPattern {
            child,
            axis_origin,
            axis_dir,
            count,
            angle_deg,
        } => {
            check_pattern_count(*count)?;
            let c = eval_child(*child, cache)?;
            Ok(c.map(|s| {
                s.circular_pattern(
                    to_point3(axis_origin),
                    to_vec3(axis_dir),
                    *count,
                    *angle_deg,
                )
            }))
        }

        CsgOp::SweepRotate {
            child,
            axis_origin,
            axis_dir,
            angle_lo_deg,
            angle_hi_deg,
            step_deg,
            clearance,
        } => {
            let c = eval_child(*child, cache)?;
            Ok(c.map(|s| {
                s.sweep_rotate(
                    to_point3(axis_origin),
                    to_vec3(axis_dir),
                    *angle_lo_deg,
                    *angle_hi_deg,
                    *step_deg,
                    clearance.unwrap_or(0.0).max(0.0),
                )
            }))
        }

        CsgOp::Shell {
            child,
            thickness,
            open_faces,
        } => {
            let c = eval_child(*child, cache)?;
            let refs = crate::convert::to_face_refs(open_faces);
            blend_result(
                c.map(|s| s.shell_open_refs(*thickness, &refs)),
                "shell",
                *child,
            )
        }

        CsgOp::Fillet { child, radius } => {
            let c = eval_child(*child, cache)?;
            blend_result(c.map(|s| s.fillet(*radius)), "fillet", *child)
        }

        CsgOp::Chamfer { child, distance } => {
            let c = eval_child(*child, cache)?;
            blend_result(c.map(|s| s.chamfer(*distance)), "chamfer", *child)
        }

        CsgOp::EdgeBlend {
            child,
            edges,
            profile,
        } => {
            let c = eval_child(*child, cache)?;
            if let vcad_ir::EdgeQuery::Named {
                face_a,
                face_b,
                hint,
            } = edges
            {
                let keys = kernel_blend_keys(profile);
                return match c {
                    Some(s) => s
                        .edge_blend_named_hinted(face_a, face_b, kernel_edge_hint(hint), &keys)
                        .map(Some)
                        .map_err(|e| EvalError::NamedEdge {
                            face_a: face_a.clone(),
                            face_b: face_b.clone(),
                            message: e.to_string(),
                        }),
                    None => Ok(None),
                };
            }
            let (query, keys) = kernel_blend_args(edges, profile);
            blend_result(c.map(|s| s.edge_blend(&query, &keys)), "edge blend", *child)
        }

        CsgOp::Sketch2D { .. } | CsgOp::SketchOnFace { .. } => {
            // Sketch nodes don't produce geometry directly.
            // They are consumed by Extrude/Revolve/Sweep/Loft.
            Ok(None)
        }

        CsgOp::Text2D { .. } => {
            // Text nodes don't produce geometry directly.
            // They are consumed by Extrude.
            Ok(None)
        }

        CsgOp::Extrude {
            sketch,
            direction,
            twist_angle,
            scale_end,
        } => {
            let sketch_node = attached_sketch(*sketch, nodes, cache, &mut eval_child)?;

            let dir = to_vec3(direction);

            // Handle Text2D extrusion
            if let CsgOp::Text2D {
                origin,
                x_dir,
                y_dir,
                text,
                font,
                height,
                letter_spacing,
                line_spacing,
                alignment,
            } = &sketch_node.op
            {
                return evaluate_text_extrude(
                    origin,
                    x_dir,
                    y_dir,
                    text,
                    font,
                    *height,
                    letter_spacing.unwrap_or(1.0),
                    line_spacing.unwrap_or(1.0),
                    *alignment,
                    dir,
                );
            }

            // Handle Sketch2D
            let (s_origin, s_x_dir, s_y_dir, segments, holes) = extract_sketch(&sketch_node.op)?;
            let profile = ir_sketch_to_profile(s_origin, s_x_dir, s_y_dir, segments)
                .map_err(EvalError::Sketch)?;

            let has_twist = twist_angle.is_some_and(|t| t.abs() > 1e-12);
            let has_scale = scale_end.is_some_and(|s| (s - 1.0).abs() > 1e-12);

            let solid = if !holes.is_empty() {
                if has_twist || has_scale {
                    return Err(EvalError::Sketch(
                        vcad_kernel_sketch::SketchError::HolesUnsupported(
                            "extrude with twist or taper",
                        ),
                    ));
                }
                let hole_loops = crate::convert::ir_holes_to_segments(holes);
                Solid::extrude_with_holes(profile, &hole_loops, dir).map_err(EvalError::Sketch)?
            } else if has_twist || has_scale {
                Solid::extrude_with_options(
                    profile,
                    dir,
                    twist_angle.unwrap_or(0.0),
                    scale_end.unwrap_or(1.0),
                )
                .map_err(EvalError::Sketch)?
            } else {
                Solid::extrude(profile, dir).map_err(EvalError::Sketch)?
            };

            Ok(Some(solid))
        }

        CsgOp::Revolve {
            sketch,
            axis_origin,
            axis_dir,
            angle_deg,
        } => {
            let sketch_node = attached_sketch(*sketch, nodes, cache, &mut eval_child)?;

            let (s_origin, s_x_dir, s_y_dir, segments, holes) = extract_sketch(&sketch_node.op)?;
            reject_holes(holes, "revolve")?;
            let profile = ir_sketch_to_profile(s_origin, s_x_dir, s_y_dir, segments)
                .map_err(EvalError::Sketch)?;

            let solid = Solid::revolve(
                profile,
                to_point3(axis_origin),
                to_vec3(axis_dir),
                *angle_deg,
            )
            .map_err(EvalError::Sketch)?;

            Ok(Some(solid))
        }

        CsgOp::Sweep {
            sketch,
            path,
            twist_angle,
            scale_start,
            scale_end,
            orientation,
            path_segments,
            arc_segments,
        } => {
            let sketch_node = attached_sketch(*sketch, nodes, cache, &mut eval_child)?;

            let (s_origin, s_x_dir, s_y_dir, segments, holes) = extract_sketch(&sketch_node.op)?;
            reject_holes(holes, "sweep")?;
            let profile = ir_sketch_to_profile(s_origin, s_x_dir, s_y_dir, segments)
                .map_err(EvalError::Sketch)?;

            let options = SweepOptions {
                twist_angle: twist_angle.unwrap_or(0.0),
                scale_start: scale_start.unwrap_or(1.0),
                scale_end: scale_end.unwrap_or(1.0),
                orientation_angle: orientation.unwrap_or(0.0),
                path_segments: path_segments.unwrap_or(0),
                arc_segments: arc_segments.unwrap_or(8),
            };

            let solid = match path {
                PathCurve::Line { start, end } => {
                    let line = Line3d::from_points(to_point3(start), to_point3(end));
                    Solid::sweep(profile, &line, options).map_err(EvalError::Sweep)?
                }
                PathCurve::Helix {
                    radius,
                    pitch,
                    height,
                    turns,
                } => {
                    let helix = Helix::new(*radius, *pitch, *height, *turns);
                    Solid::sweep(profile, &helix, options).map_err(EvalError::Sweep)?
                }
                PathCurve::Cylindrical {
                    radius,
                    knots,
                    seg_deg,
                } => {
                    let mut cyl = CylindricalPath::from_knots(
                        *radius,
                        knots.iter().map(|k| (k.x, k.y)).collect(),
                    );
                    if let Some(step) = seg_deg {
                        cyl = cyl.with_seg_deg(*step);
                    }
                    Solid::sweep_cylindrical(profile, &cyl, options).map_err(EvalError::Sweep)?
                }
            };

            Ok(Some(solid))
        }

        CsgOp::Hull { children, points } => {
            let mut solids = Vec::with_capacity(children.len());
            for id in children {
                if let Some(s) = eval_child(*id, cache)? {
                    solids.push(s);
                }
            }
            let refs: Vec<&Solid> = solids.iter().collect();
            Ok(Solid::hull(&refs, points))
        }

        CsgOp::Loft { sketches, closed } => {
            let mut profiles = Vec::with_capacity(sketches.len());
            for sketch_id in sketches {
                let sketch_node = attached_sketch(*sketch_id, nodes, cache, &mut eval_child)?;
                let (s_origin, s_x_dir, s_y_dir, segments, holes) =
                    extract_sketch(&sketch_node.op)?;
                reject_holes(holes, "loft")?;
                let profile = ir_sketch_to_profile(s_origin, s_x_dir, s_y_dir, segments)
                    .map_err(EvalError::Sketch)?;
                profiles.push(profile);
            }

            let options = LoftOptions {
                closed: closed.unwrap_or(false),
                ..Default::default()
            };

            let solid = Solid::loft(&profiles, options).map_err(EvalError::Loft)?;

            Ok(Some(solid))
        }

        // A triangle soup is a legitimate `Solid` — `SolidRepr::Mesh` — and
        // transforms, bounding boxes, tessellation, shell and (degraded)
        // booleans all handle it. Both mesh ops therefore evaluate to a real
        // solid rather than to `None`.
        //
        // Returning `None` here used to be the single root cause of a whole
        // family of "the mesh silently isn't there" bugs. `None` means "this
        // subtree contributes no geometry", so it propagates: a mesh under a
        // `Translate` — which is what a URDF `<visual>` with an `origin`
        // offset imports as — made the *entire part* evaluate to nothing.
        // Downstream that surfaced as an empty render, a volume of zero, a
        // boolean that quietly dropped its mesh operand, and (in physics) a
        // hard "no resolvable geometry" failure for any link without an
        // authored `<inertial>`. Every consumer had to special-case a bare
        // mesh node at the root of a part to see anything at all.
        CsgOp::ImportedMesh {
            positions,
            indices,
            normals,
            ..
        } => {
            let n_verts = positions.len() / 3;
            Ok(Some(Solid::from_mesh(TriangleMesh {
                vertices: positions.iter().map(|v| *v as f32).collect(),
                indices: indices.clone(),
                normals: normals
                    .as_ref()
                    .map(|n| n.iter().map(|v| *v as f32).collect())
                    .unwrap_or_else(|| vec![0.0; n_verts * 3]),
                face_kinds: Vec::new(),
                face_ids: Vec::new(),
            })))
        }

        // A `StepImport` keeps the document small and the geometry B-rep:
        // analytic faces survive into booleans, fillets, and STEP export,
        // which a baked `ImportedMesh` cannot do.
        //
        // Resolution order is registry-then-filesystem. The registry is what
        // makes this node work on wasm (MCP, browser), where there is no
        // filesystem at all; natively it also lets a caller hand over bytes it
        // already has. Failure is an error — see `EvalError::StepImport`.
        CsgOp::StepImport { path, solid_index } => {
            let index = solid_index.unwrap_or(0) as usize;
            let step_err = |message: String| crate::EvalError::StepImport {
                path: path.clone(),
                message,
            };

            let registered = crate::step_sources::solids(path).map_err(step_err)?;

            let solid = match registered {
                Some(solids) => solids.get(index).cloned().ok_or_else(|| {
                    step_err(format!(
                        "solid index {} out of range — the file has {} solid(s)",
                        index,
                        solids.len()
                    ))
                })?,
                None => {
                    #[cfg(target_arch = "wasm32")]
                    {
                        return Err(step_err(
                            "no filesystem on this platform and no contents registered for \
                             this path — register the STEP bytes before evaluating"
                                .to_string(),
                        ));
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let solids =
                            crate::step_sources::solids_from_file(path).map_err(step_err)?;
                        let count = solids.len();
                        solids.get(index).cloned().ok_or_else(|| {
                            step_err(format!(
                                "solid index {} out of range — the file has {} solid(s)",
                                index, count
                            ))
                        })?
                    }
                }
            };

            Ok(Some(solid))
        }

        // On wasm there is no filesystem to open the STL from; the browser
        // flow rewrites these nodes to `ImportedMesh` before evaluation, so
        // this arm is unreachable there and stays a no-geometry result.
        #[cfg(target_arch = "wasm32")]
        CsgOp::MeshImport { .. } => Ok(None),

        #[cfg(not(target_arch = "wasm32"))]
        CsgOp::MeshImport {
            path,
            scale: urdf_scale,
        } => {
            // A missing or unparseable file stays `None` (logged by the
            // loader) rather than erroring the document — one bad mesh
            // reference should not take the whole assembly down.
            let Some((positions, indices, normals)) = load_mesh_import(path, urdf_scale.as_ref())
            else {
                return Ok(None);
            };
            let n_verts = positions.len() / 3;
            Ok(Some(Solid::from_mesh(TriangleMesh {
                vertices: positions.iter().map(|v| *v as f32).collect(),
                indices,
                normals: normals
                    .map(|n| n.iter().map(|v| *v as f32).collect())
                    .unwrap_or_else(|| vec![0.0; n_verts * 3]),
                face_kinds: Vec::new(),
                face_ids: Vec::new(),
            })))
        }

        CsgOp::PcbBoard { board } => {
            // Extrude the board outline into a 3D solid.
            let verts = &board.outline.vertices;
            if verts.len() < 3 {
                return Ok(None);
            }

            // Build a Sketch2D profile from the outline vertices (XY plane).
            let mut segments = Vec::with_capacity(verts.len());
            for i in 0..verts.len() {
                let next = (i + 1) % verts.len();
                segments.push(vcad_ir::SketchSegment2D::Line {
                    start: verts[i],
                    end: verts[next],
                });
            }

            let origin = vcad_ir::Vec3::new(0.0, 0.0, 0.0);
            let x_dir = vcad_ir::Vec3::new(1.0, 0.0, 0.0);
            let y_dir = vcad_ir::Vec3::new(0.0, 1.0, 0.0);

            let profile = ir_sketch_to_profile(&origin, &x_dir, &y_dir, &segments)
                .map_err(EvalError::Sketch)?;

            let dir = Vec3::new(0.0, 0.0, board.outline.thickness);
            // Cutouts are walls of the extrusion, not booleans: differencing them
            // one at a time left stray triangles inside the holes (24 open edges
            // from the second cutout on stator-v3).
            let cutout_profiles: Vec<_> = board
                .outline
                .cutouts
                .iter()
                .filter(|c| c.len() >= 3)
                .filter_map(|cutout| {
                    let segs: Vec<_> = (0..cutout.len())
                        .map(|i| vcad_ir::SketchSegment2D::Line {
                            start: cutout[i],
                            end: cutout[(i + 1) % cutout.len()],
                        })
                        .collect();
                    ir_sketch_to_profile(&origin, &x_dir, &y_dir, &segs).ok()
                })
                .collect();
            let holes: Vec<_> = cutout_profiles.iter().map(|p| p.segments.clone()).collect();
            let mut board_solid = match Solid::extrude_with_holes(profile.clone(), &holes, dir) {
                Ok(solid) => solid,
                // Outside its preconditions (holes that touch), cut them instead.
                Err(_) => {
                    let mut solid = Solid::extrude(profile, dir).map_err(EvalError::Sketch)?;
                    let overshoot = Vec3::new(0.0, 0.0, -board.outline.thickness * 0.05);
                    let cut_dir = Vec3::new(0.0, 0.0, board.outline.thickness * 1.1);
                    for cut in cutout_profiles {
                        if let Ok(cutter) = Solid::extrude(cut, cut_dir) {
                            let cutter = cutter.apply_transform(&Transform::translation(
                                overshoot.x,
                                overshoot.y,
                                overshoot.z,
                            ));
                            solid = solid.difference(&cutter);
                        }
                    }
                    solid
                }
            };

            // Add component bounding boxes estimated from footprint pad extents
            for fp in &board.footprints {
                let Some((min_x, min_y, max_x, max_y)) = footprint_component_world_bbox(fp) else {
                    continue;
                };
                let w = max_x - min_x;
                let h = max_y - min_y;
                let comp_h = 1.0; // component height estimate (mm)
                let cx = (min_x + max_x) / 2.0;
                let cy = (min_y + max_y) / 2.0;

                let comp_box = Solid::cube(w, h, comp_h);
                let z_off = if fp.front {
                    board.outline.thickness
                } else {
                    -comp_h
                };
                let placed = comp_box.apply_transform(&Transform::translation(cx, cy, z_off));
                board_solid = board_solid.union(&placed);
            }

            // Generate copper feature meshes
            let mut copper_meshes: Vec<RawMesh> = Vec::new();
            for trace in &board.traces {
                let m = trace_to_mesh(trace, board);
                if !m.0.is_empty() {
                    copper_meshes.push(m);
                }
            }
            for arc in &board.trace_arcs {
                let m = trace_arc_to_mesh(arc, board);
                if !m.0.is_empty() {
                    copper_meshes.push(m);
                }
            }
            for via in &board.vias {
                copper_meshes.push(via_to_mesh(via, board, 16, 0.0));
            }
            for fp in &board.footprints {
                for pad in &fp.pads {
                    let m = pad_to_mesh(pad, fp, board);
                    if !m.0.is_empty() {
                        copper_meshes.push(m);
                    }
                }
            }
            for zone in &board.zones {
                let m = zone_to_mesh(zone, board);
                if !m.0.is_empty() {
                    copper_meshes.push(m);
                }
            }

            // Merge copper into the board solid's mesh
            if !copper_meshes.is_empty() {
                let (copper_positions, copper_indices) = merge_copper_meshes(&copper_meshes);
                let board_mesh = board_solid.to_mesh(32);

                // Combine board mesh + copper mesh
                let mut all_verts = board_mesh.vertices.clone();
                let mut all_indices = board_mesh.indices.clone();
                let vert_offset = (all_verts.len() / 3) as u32;

                all_verts.extend_from_slice(&copper_positions);
                for idx in &copper_indices {
                    all_indices.push(idx + vert_offset);
                }

                let merged = TriangleMesh {
                    vertices: all_verts,
                    indices: all_indices,
                    normals: vec![],
                    face_kinds: vec![],
                    face_ids: vec![],
                };
                board_solid = Solid::from_mesh(merged);
            }

            // Center the board on z=0 so its top surface lands at +thickness/2,
            // where PcbScene draws the copper (layerZ = thickness/2 + …) and
            // where the legacy PcbBoardMesh sat. The outline is extruded from
            // z=0, so shift the whole board (slab + components + copper) down by
            // thickness/2.
            let board_solid = board_solid.apply_transform(&Transform::translation(
                0.0,
                0.0,
                -board.outline.thickness / 2.0,
            ));

            Ok(Some(board_solid))
        }

        CsgOp::EmbroideryPattern { .. } => {
            // Embroidery is 2D — no 3D solid.
            Ok(None)
        }

        CsgOp::PartInstance { .. } => {
            // `std:` parts are expanded up front by `evaluate_inner` (and by the
            // TS engine). One that reaches here is a `@user/` part or a caller
            // that bypassed `evaluate_document` — surface nothing rather than
            // crashing so the kernel can still partially evaluate.
            Ok(None)
        }

        // Foundation-tier sheet metal can fold to a real BRep solid — but ONLY on
        // the opt-in kernel-direct path (the native FFI). By DEFAULT we return
        // `Ok(None)`, because the web/MCP engine's contract is that a sheet-metal
        // root evaluates EMPTY here so its `positions.length === 0` fallback routes
        // the chain to the dedicated `evaluateSheetMetalChain` (which does unfold +
        // DXF + DFM). Returning a solid (or an error) here breaks that detection.
        // The opt-in is `evaluate_document_with_sheet_metal` → `FOLD_SHEET_METAL`.
        CsgOp::SheetMetalBaseFlangeRect { .. }
        | CsgOp::SheetMetalBaseFlangePolygon { .. }
        | CsgOp::SheetMetalEdgeFlange { .. }
        | CsgOp::SheetMetalHem { .. }
        | CsgOp::SheetMetalJog { .. }
        | CsgOp::SheetMetalCut { .. }
        | CsgOp::SheetMetalBendRelief { .. }
            if FOLD_SHEET_METAL.with(|f| f.get()) =>
        {
            let model = crate::sheet_chain::sheet_model(op, nodes)?;
            // 8 segments is plenty for a small-radius bend arc, and keeps the
            // fold's booleans cheap enough for interactive re-solve.
            let solid =
                vcad_kernel::folded_sheet_solid(&model, 8).map_err(EvalError::SheetMetal)?;
            Ok(Some(solid))
        }

        // Default path (web/MCP): return empty so the engine's sheet-metal fallback
        // takes over. Never a sub-solid, never an error — preserves the contract.
        CsgOp::SheetMetalBaseFlangeRect { .. }
        | CsgOp::SheetMetalBaseFlangePolygon { .. }
        | CsgOp::SheetMetalEdgeFlange { .. }
        | CsgOp::SheetMetalHem { .. }
        | CsgOp::SheetMetalJog { .. }
        | CsgOp::SheetMetalCut { .. }
        | CsgOp::SheetMetalBendRelief { .. } => Ok(None),
    }
}

/// Split `root` into the shape under its outermost chain of rigid
/// Translate/Rotate nodes and the placement that chain composes to. A root
/// that is not such a chain (or whose chain holds a Scale) comes back whole.
pub(crate) fn peel_rigid_placement(
    root: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
) -> (NodeId, Option<Transform>) {
    let Some(node) = nodes.get(&root) else {
        return (root, None);
    };
    let mut id = root;
    loop {
        match nodes.get(&id).map(|n| &n.op) {
            Some(CsgOp::Translate { child, .. } | CsgOp::Rotate { child, .. }) => id = *child,
            Some(CsgOp::Scale { .. }) => return (root, None),
            _ => break,
        }
    }
    if id == root {
        return (root, None);
    }
    let (t, inner) = collect_transform_chain(&node.op, nodes);
    (inner, Some(t))
}

/// Apply a rigid placement to a mesh in place (positions and normals).
fn check_pattern_count(count: u32) -> Result<(), EvalError> {
    if count > crate::MAX_PATTERN_COUNT {
        return Err(EvalError::InvalidParam(format!(
            "pattern count {count} exceeds the maximum of {}",
            crate::MAX_PATTERN_COUNT
        )));
    }
    Ok(())
}

/// Every vertex coordinate (and normal, if present) is finite.
fn mesh_is_finite(mesh: &EvaluatedMesh) -> bool {
    mesh.positions.iter().all(|v| v.is_finite())
        && mesh
            .normals
            .as_ref()
            .is_none_or(|n| n.iter().all(|v| v.is_finite()))
}

fn place_mesh(mut mesh: EvaluatedMesh, t: Option<&Transform>) -> EvaluatedMesh {
    let Some(t) = t else {
        return mesh;
    };
    for p in mesh.positions.as_chunks_mut::<3>().0 {
        let q = t.apply_point(&vcad_kernel_math::Point3::new(
            p[0] as f64,
            p[1] as f64,
            p[2] as f64,
        ));
        p.copy_from_slice(&[q.x as f32, q.y as f32, q.z as f32]);
    }
    if let Some(normals) = mesh.normals.as_mut() {
        for n in normals.as_chunks_mut::<3>().0 {
            let m = t.apply_vec(&Vec3::new(n[0] as f64, n[1] as f64, n[2] as f64));
            n.copy_from_slice(&[m.x as f32, m.y as f32, m.z as f32]);
        }
    }
    mesh
}

/// Walk a chain of Translate/Rotate/Scale nodes and compose into a single Transform.
/// Returns the composed transform and the innermost non-transform child node ID.
fn collect_transform_chain(
    op: &CsgOp,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
) -> (Transform, NodeId) {
    let mut composed = Transform::identity();
    let mut current_op = op;

    loop {
        match current_op {
            CsgOp::Translate { child, offset } => {
                composed = composed.then(&Transform::translation(offset.x, offset.y, offset.z));
                match nodes.get(child) {
                    Some(node) if is_transform_op(&node.op) => current_op = &node.op,
                    _ => return (composed, *child),
                }
            }
            CsgOp::Rotate { child, angles } => {
                let rx = Transform::rotation_x(angles.x.to_radians());
                let ry = Transform::rotation_y(angles.y.to_radians());
                let rz = Transform::rotation_z(angles.z.to_radians());
                composed = composed.then(&rx.then(&ry).then(&rz));
                match nodes.get(child) {
                    Some(node) if is_transform_op(&node.op) => current_op = &node.op,
                    _ => return (composed, *child),
                }
            }
            CsgOp::Scale { child, factor } => {
                composed = composed.then(&Transform::scale(factor.x, factor.y, factor.z));
                match nodes.get(child) {
                    Some(node) if is_transform_op(&node.op) => current_op = &node.op,
                    _ => return (composed, *child),
                }
            }
            _ => unreachable!("collect_transform_chain called with non-transform op"),
        }
    }
}

/// What to call the part a transform chain scales: the nearest name at or
/// below `op`, else the node under the chain.
fn chain_name(op: &CsgOp, nodes: &HashMap<NodeId, vcad_ir::Node>) -> String {
    let mut op = op;
    loop {
        let (CsgOp::Translate { child, .. }
        | CsgOp::Rotate { child, .. }
        | CsgOp::Scale { child, .. }) = op
        else {
            return "part".to_string();
        };
        match nodes.get(child) {
            Some(n) if n.name.is_some() => {
                return format!("'{}'", n.name.as_deref().unwrap_or_default())
            }
            Some(n) if is_transform_op(&n.op) => op = &n.op,
            Some(n) => return format!("node {child} ({})", op_name(&n.op)),
            None => return format!("node {child}"),
        }
    }
}

fn is_transform_op(op: &CsgOp) -> bool {
    matches!(
        op,
        CsgOp::Translate { .. } | CsgOp::Rotate { .. } | CsgOp::Scale { .. }
    )
}

/// Error out when a sketch with interior holes reaches an operation that
/// doesn't support them (only extrude does today).
fn reject_holes(
    holes: &[Vec<vcad_ir::SketchSegment2D>],
    op_name: &'static str,
) -> Result<(), EvalError> {
    if holes.is_empty() {
        Ok(())
    } else {
        Err(EvalError::Sketch(
            vcad_kernel_sketch::SketchError::HolesUnsupported(op_name),
        ))
    }
}

/// Borrowed fields of a `Sketch2D`: origin, x-dir, y-dir, outer segments,
/// and interior hole loops (empty when absent).
type SketchFields<'a> = (
    &'a vcad_ir::Vec3,
    &'a vcad_ir::Vec3,
    &'a vcad_ir::Vec3,
    &'a [vcad_ir::SketchSegment2D],
    &'a [Vec<vcad_ir::SketchSegment2D>],
);

/// Extract sketch fields from a CsgOp, returning error if not a Sketch2D.
/// The sketch node a consumer (extrude, revolve, sweep, loft) should read.
///
/// A plain [`CsgOp::Sketch2D`] is returned as is. A
/// [`CsgOp::SketchOnFace`] is resolved: its target is evaluated, the face
/// reference resolved against that solid (fail-closed), and the sketch
/// re-framed onto the face's plane — origin projected onto the plane,
/// `x_dir` projected into it, `y_dir = normal × x_dir` — so the profile keeps
/// its in-plane placement and follows the face along its normal.
fn attached_sketch<'a>(
    id: NodeId,
    nodes: &'a HashMap<NodeId, vcad_ir::Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
    eval_child: &mut impl FnMut(
        NodeId,
        &mut HashMap<NodeId, Option<Solid>>,
    ) -> Result<Option<Solid>, EvalError>,
) -> Result<std::borrow::Cow<'a, vcad_ir::Node>, EvalError> {
    use std::borrow::Cow;
    let node = nodes.get(&id).ok_or(EvalError::MissingNode(id))?;
    let CsgOp::SketchOnFace {
        sketch,
        target,
        face,
    } = &node.op
    else {
        return Ok(Cow::Borrowed(node));
    };
    let base = nodes.get(sketch).ok_or(EvalError::MissingNode(*sketch))?;
    let CsgOp::Sketch2D {
        origin,
        x_dir,
        segments,
        holes,
        ..
    } = &base.op
    else {
        return Err(EvalError::InvalidSketchRef);
    };
    let solid = eval_child(*target, cache)?
        .ok_or_else(|| EvalError::SketchFace(format!("target node {target} has no solid")))?;
    let r = crate::convert::to_face_refs(std::slice::from_ref(face))
        .pop()
        .expect("one ref in, one out");
    let fid = solid
        .resolve_face(r.name.as_deref(), r.point, r.normal)
        .map_err(|e| EvalError::SketchFace(e.to_string()))?;
    let (p, n) = solid
        .face_plane(fid)
        .ok_or_else(|| EvalError::SketchFace("the face is not planar".into()))?;
    let o = to_vec3(origin);
    let pv = Vec3::new(p.x, p.y, p.z);
    let o2 = o - n * (o - pv).dot(n);
    let x = to_vec3(x_dir);
    let mut x2 = x - n * x.dot(n);
    if x2.norm() < 1e-9 {
        // The stored x axis is along the new normal: pick any in-plane axis.
        let seed = if n.x.abs() < 0.9 {
            Vec3::new(1.0, 0.0, 0.0)
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        x2 = seed - n * seed.dot(n);
    }
    x2 = x2 * (1.0 / x2.norm());
    let y2 = n.cross(x2);
    let v = |a: Vec3| vcad_ir::Vec3 {
        x: a.x,
        y: a.y,
        z: a.z,
    };
    Ok(Cow::Owned(vcad_ir::Node {
        id,
        name: node.name.clone(),
        op: CsgOp::Sketch2D {
            origin: v(o2),
            x_dir: v(x2),
            y_dir: v(y2),
            segments: segments.clone(),
            holes: holes.clone(),
        },
    }))
}

fn extract_sketch(op: &CsgOp) -> Result<SketchFields<'_>, EvalError> {
    match op {
        CsgOp::Sketch2D {
            origin,
            x_dir,
            y_dir,
            segments,
            holes,
        } => Ok((
            origin,
            x_dir,
            y_dir,
            segments,
            holes.as_deref().unwrap_or(&[]),
        )),
        _ => Err(EvalError::InvalidSketchRef),
    }
}

/// Evaluate text extrusion (Text2D + Extrude).
#[allow(clippy::too_many_arguments)]
fn evaluate_text_extrude(
    origin: &vcad_ir::Vec3,
    x_dir: &vcad_ir::Vec3,
    y_dir: &vcad_ir::Vec3,
    text: &str,
    font: &str,
    height: f64,
    letter_spacing: f64,
    line_spacing: f64,
    alignment: vcad_ir::TextAlignment,
    direction: Vec3,
) -> Result<Option<Solid>, EvalError> {
    let align = match alignment {
        vcad_ir::TextAlignment::Left => TextAlignment::Left,
        vcad_ir::TextAlignment::Center => TextAlignment::Center,
        vcad_ir::TextAlignment::Right => TextAlignment::Right,
    };

    let font_ref = match font {
        "sans-serif" | "" => FontRegistry::try_builtin_sans().ok_or_else(|| {
            EvalError::UnknownFont("sans-serif (this build has no built-in font)".to_string())
        })?,
        other => return Err(EvalError::UnknownFont(other.to_string())),
    };

    let profiles = vcad_kernel_text::text_to_profiles(
        text,
        font_ref,
        height,
        letter_spacing,
        line_spacing,
        align,
    );

    if profiles.is_empty() {
        return Ok(Some(Solid::empty()));
    }

    let origin_pt = to_point3(origin);
    let x_vec = to_vec3(x_dir);
    let y_vec = to_vec3(y_dir);

    // Determine holes by geometric containment
    let n = profiles.len();
    let mut is_hole = vec![false; n];
    for i in 0..n {
        for j in 0..n {
            if i != j && profiles[i].is_contained_in(&profiles[j]) {
                is_hole[i] = true;
                break;
            }
        }
    }

    // Extrude outer profiles, merge meshes
    let mut all_vertices: Vec<f32> = Vec::new();
    let mut all_normals: Vec<f32> = Vec::new();
    let mut all_indices: Vec<u32> = Vec::new();

    for (i, profile) in profiles.iter().enumerate() {
        if is_hole[i] {
            continue;
        }
        let world_profile = profile.transform(origin_pt, x_vec, y_vec);
        if let Ok(solid) = Solid::extrude(world_profile, direction) {
            let mesh = solid.to_mesh(32);
            let offset = (all_vertices.len() / 3) as u32;
            all_vertices.extend_from_slice(&mesh.vertices);
            all_normals.extend_from_slice(&mesh.normals);
            for idx in &mesh.indices {
                all_indices.push(idx + offset);
            }
        }
    }

    let mut result = if !all_vertices.is_empty() {
        let merged = TriangleMesh {
            vertices: all_vertices,
            indices: all_indices,
            normals: all_normals,
            face_kinds: Vec::new(),
            face_ids: Vec::new(),
        };
        Some(Solid::from_mesh(merged))
    } else {
        None
    };

    // Subtract holes
    if let Some(solid) = result.take() {
        let mut current = solid;
        let hole_dir = direction * 1.1;
        let hole_offset = direction * -0.05;

        for (i, profile) in profiles.iter().enumerate() {
            if !is_hole[i] {
                continue;
            }
            let offset_origin = origin_pt + hole_offset;
            let world_profile = profile.transform(offset_origin, x_vec, y_vec);
            if let Ok(hole_solid) = Solid::extrude(world_profile, hole_dir) {
                current = current.difference(&hole_solid);
            }
        }
        result = Some(current);
    }

    Ok(result)
}

/// Data for an imported mesh chain: mesh data + accumulated transform.
struct ImportedMeshData {
    positions: Vec<f64>,
    indices: Vec<u32>,
    normals: Option<Vec<f64>>,
    /// Every Translate/Rotate/Scale above the mesh, composed outer ∘ inner
    /// (the outermost op acts last), exactly as a BRep solid under the same
    /// chain is placed.
    transform: Transform,
}

/// Walk the node chain looking for an ImportedMesh, composing transforms.
///
/// Each op met while descending is appended on the right
/// (`composed = composed · op`), so the result is `outer · … · inner` and the
/// innermost op acts on the mesh first. Nested ops of the same kind compose
/// rather than overwrite, and mixed kinds keep their authored order.
fn find_imported_mesh(
    root_id: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
) -> Option<ImportedMeshData> {
    let mut transform = Transform::identity();

    let mut current = root_id;
    loop {
        let node = nodes.get(&current)?;
        match &node.op {
            CsgOp::ImportedMesh {
                positions,
                indices,
                normals,
                ..
            } => {
                return Some(ImportedMeshData {
                    positions: positions.clone(),
                    indices: indices.clone(),
                    normals: normals.clone(),
                    transform,
                });
            }
            // Native only: a CLI-imported URDF references its STLs by
            // absolute path (`MeshImport`). Load from disk here so render /
            // export / info see real geometry; on wasm the browser flow has
            // already rewritten these nodes to `ImportedMesh`, so this arm
            // never fires there.
            #[cfg(not(target_arch = "wasm32"))]
            CsgOp::MeshImport {
                path,
                scale: urdf_scale,
            } => {
                let (positions, indices, normals) = load_mesh_import(path, urdf_scale.as_ref())?;
                return Some(ImportedMeshData {
                    positions,
                    indices,
                    normals,
                    transform,
                });
            }
            CsgOp::Translate { child, offset } => {
                transform = transform.then(&Transform::translation(offset.x, offset.y, offset.z));
                current = *child;
            }
            CsgOp::Rotate { child, angles } => {
                transform = transform.then(&rotation_transform(angles));
                current = *child;
            }
            CsgOp::Scale { child, factor } => {
                transform = transform.then(&Transform::scale(factor.x, factor.y, factor.z));
                current = *child;
            }
            _ => return None,
        }
    }
}

/// Raw mesh buffers loaded from a `MeshImport` STL: positions, indices,
/// optional per-vertex normals.
#[cfg(not(target_arch = "wasm32"))]
type LoadedMeshBuffers = (Vec<f64>, Vec<u32>, Option<Vec<f64>>);

/// Load an STL referenced by a `MeshImport` node, converting URDF metres to
/// millimetres and applying the URDF `<mesh scale>`. Returns `None` (logged
/// to stderr) when the file is missing or unparseable so callers fall back
/// to the no-geometry path rather than erroring the whole document.
#[cfg(not(target_arch = "wasm32"))]
fn load_mesh_import(path: &str, urdf_scale: Option<&vcad_ir::Vec3>) -> Option<LoadedMeshBuffers> {
    let file = std::fs::File::open(path)
        .map_err(|e| eprintln!("MeshImport: cannot open {path}: {e}"))
        .ok()?;
    let mut reader = std::io::BufReader::new(file);
    let stl = stl_io::read_stl(&mut reader)
        .map_err(|e| eprintln!("MeshImport: cannot parse {path}: {e}"))
        .ok()?;

    let m_to_mm = 1000.0_f64;
    let sx = urdf_scale.map(|s| s.x).unwrap_or(1.0) * m_to_mm;
    let sy = urdf_scale.map(|s| s.y).unwrap_or(1.0) * m_to_mm;
    let sz = urdf_scale.map(|s| s.z).unwrap_or(1.0) * m_to_mm;

    let mut positions = Vec::with_capacity(stl.vertices.len() * 3);
    for v in &stl.vertices {
        positions.push(v[0] as f64 * sx);
        positions.push(v[1] as f64 * sy);
        positions.push(v[2] as f64 * sz);
    }

    if let Some(w) = mesh_import_scale_warning(path, &stl.vertices, [sx, sy, sz]) {
        eprintln!("{w}");
    }

    let n_verts = stl.vertices.len();
    let mut indices = Vec::with_capacity(stl.faces.len() * 3);
    let mut normals = vec![0.0_f64; n_verts * 3];
    for tri in &stl.faces {
        let [a, b, c] = tri.vertices;
        // A malformed STL can reference vertices past the vertex table;
        // drop such faces instead of panicking on the index below.
        if a >= n_verts || b >= n_verts || c >= n_verts {
            continue;
        }
        indices.extend([a as u32, b as u32, c as u32]);
        // Spread the face normal onto each vertex it touches; later faces
        // overwrite earlier for shared vertices — flat-ish shading, same
        // trade-off as the physics STL loader.
        for &vi in &tri.vertices {
            normals[vi * 3] = tri.normal[0] as f64 * sx.signum();
            normals[vi * 3 + 1] = tri.normal[1] as f64 * sy.signum();
            normals[vi * 3 + 2] = tri.normal[2] as f64 * sz.signum();
        }
    }
    if sx * sy * sz < 0.0 {
        crate::placement::turn_triangles_over(&mut indices);
    }

    Some((positions, indices, Some(normals)))
}

/// Largest extent (mm) an imported mesh may have before we suspect a unit
/// mix-up — a 10 m part is almost always a millimetre STL read as metres.
#[cfg(not(target_arch = "wasm32"))]
const MESH_IMPORT_MAX_MM: f64 = 10_000.0;
/// Smallest plausible extent (mm) — under 1 mm is usually metres read as mm.
#[cfg(not(target_arch = "wasm32"))]
const MESH_IMPORT_MIN_MM: f64 = 1.0;

/// A loud warning when an imported STL's scaled bounding box is implausibly
/// large or small. STL has no unit field and `MeshImport` assumes metres,
/// so a millimetre STL silently lands 1000x too big — this is the only
/// signal a reader gets. `None` when the size looks sane (or the mesh is
/// empty).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn mesh_import_scale_warning(
    path: &str,
    vertices: &[stl_io::Vector<f32>],
    scale: [f64; 3],
) -> Option<String> {
    let first = vertices.first()?;
    let mut lo = [first[0] as f64, first[1] as f64, first[2] as f64];
    let mut hi = lo;
    for v in vertices {
        for k in 0..3 {
            lo[k] = lo[k].min(v[k] as f64);
            hi[k] = hi[k].max(v[k] as f64);
        }
    }
    let raw = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let scaled = [
        raw[0] * scale[0].abs(),
        raw[1] * scale[1].abs(),
        raw[2] * scale[2].abs(),
    ];
    let max = scaled.iter().cloned().fold(0.0_f64, f64::max);
    let hint = if max > MESH_IMPORT_MAX_MM {
        "over 10 m — is this STL in millimetres? use [import-mesh \"...\" :units \"mm\"]"
    } else if max < MESH_IMPORT_MIN_MM {
        "under 1 mm — is this STL in metres being scaled down twice? check :units"
    } else {
        return None;
    };
    Some(format!(
        "WARNING MeshImport {path}: imported size {:.1} x {:.1} x {:.1} mm is {hint} \
         (raw STL bbox {:.4} x {:.4} x {:.4}, applied scale {} {} {}; STL coords are read as \
         metres and x1000 unless :units says otherwise)",
        scaled[0], scaled[1], scaled[2], raw[0], raw[1], raw[2], scale[0], scale[1], scale[2]
    ))
}

/// Apply the composed transform to imported mesh positions and normals.
///
/// Each `Rotate` in the chain is the same `R = Rx·Ry·Rz` (Z acts first) a
/// BRep solid under that `Rotate` gets ([`rotation_transform`]): a
/// `CsgOp::Rotate` means one thing whatever sits under it. This is NOT the
/// instance `Transform3D` convention (Rz·Ry·Rx, `kinematics::euler_to_matrix`).
///
/// Normals go through the inverse transpose and are renormalised, so a
/// non-uniform `Scale` anywhere in the chain keeps them perpendicular.
fn transform_imported_mesh(data: &ImportedMeshData) -> EvaluatedMesh {
    let t = &data.transform;
    let mut positions = vec![0.0f32; data.positions.len()];
    for (src, dst) in data
        .positions
        .as_chunks::<3>()
        .0
        .iter()
        .zip(positions.as_chunks_mut::<3>().0)
    {
        let q = t.apply_point(&vcad_kernel_math::Point3::new(src[0], src[1], src[2]));
        dst.copy_from_slice(&[q.x as f32, q.y as f32, q.z as f32]);
    }

    let normals = data.normals.as_ref().map(|norms| {
        let mut out = vec![0.0f32; norms.len()];
        for (src, dst) in norms
            .as_chunks::<3>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<3>().0)
        {
            let mut n = t.apply_normal(&Vec3::new(src[0], src[1], src[2]));
            let len = n.norm();
            if len > 0.0 && len.is_finite() {
                n *= 1.0 / len;
            }
            dst.copy_from_slice(&[n.x as f32, n.y as f32, n.z as f32]);
        }
        out
    });

    let mut indices = data.indices.clone();
    if t.matrix.upper_left_3x3().determinant() < 0.0 {
        crate::placement::turn_triangles_over(&mut indices);
    }

    EvaluatedMesh {
        positions,
        indices,
        normals,
        face_kinds: None,
        face_ids: None,
    }
}

/// Convert IR edge-blend arguments to their kernel equivalents.
fn kernel_blend_args(
    edges: &vcad_ir::EdgeQuery,
    profile: &vcad_ir::BlendProfile,
) -> (
    vcad_kernel::vcad_kernel_fillet::EdgeQuery,
    Vec<vcad_kernel::vcad_kernel_fillet::BlendKey>,
) {
    use vcad_kernel::vcad_kernel_fillet as kf;
    let q = match edges {
        vcad_ir::EdgeQuery::All => kf::EdgeQuery::All,
        vcad_ir::EdgeQuery::Near { point } => kf::EdgeQuery::Near {
            point: vcad_kernel_math::Point3::new(point.x, point.y, point.z),
        },
        vcad_ir::EdgeQuery::Direction { axis, tol_deg } => kf::EdgeQuery::Direction {
            axis: vcad_kernel_math::Vec3::new(axis.x, axis.y, axis.z),
            tol_deg: *tol_deg,
        },
        // Named queries carry no geometry — they resolve against the child
        // solid's name map and never reach this translation (the EdgeBlend
        // arm routes them through `Solid::edge_blend_named`).
        vcad_ir::EdgeQuery::Named { .. } => {
            unreachable!("Named edge queries are handled before kernel_blend_args")
        }
    };
    (q, kernel_blend_keys(profile))
}

/// Translate an IR blend profile into kernel blend keys.
fn kernel_blend_keys(
    profile: &vcad_ir::BlendProfile,
) -> Vec<vcad_kernel::vcad_kernel_fillet::BlendKey> {
    use vcad_kernel::vcad_kernel_fillet as kf;
    let keys = match profile {
        vcad_ir::BlendProfile::Constant { size, shape } => vec![kf::BlendKey {
            t: 0.0,
            section: kf::BlendSection {
                size: *size,
                shape: *shape,
            },
        }],
        vcad_ir::BlendProfile::Keyed { keys } => keys
            .iter()
            .map(|k| kf::BlendKey {
                t: k.t,
                section: kf::BlendSection {
                    size: k.size,
                    shape: k.shape,
                },
            })
            .collect(),
    };
    keys
}

/// After a primitive op evaluates, rewrite its face-name scope to the
/// document node id so names stay unique across the DAG (`cube:top` →
/// `n3:top`) and stable across rebuilds (node ids persist in the .vcad
/// document).
/// Flatten a left-leaning chain of `Difference` nodes into its base and the
/// tools cut from it, innermost first.
///
/// `((base - t1) - t2) - t3` becomes `(base, [t1, t2, t3])`. Only the LEFT
/// spine is followed: a difference whose subtrahend is itself a difference
/// keeps that subtrahend whole, because the tool is then a compound solid
/// rather than another step in the chain.
///
/// # Why
///
/// The boolean pipeline's splitters degrade when a face they have already
/// trimmed is trimmed again. Cutting twenty milled pockets one at a time
/// re-trims the disc's top plane twenty times; measured on the rana-60-cnc
/// rotor, the second cut came out 15 % short of the volume it should have
/// removed, the missed-cut guard correctly condemned it, and the mesh
/// fallback that replaced it made every one of the remaining eighteen cuts
/// inherit triangle soup — 190 468 planar faces in the exported STEP.
///
/// Cutting the same twenty pockets as one difference against their union
/// trims that plane once. The result is a true B-rep: 103 surfaces (102
/// planes and the outer cylinder) instead of 190 468 facets.
///
/// `A - B - C = A - (B ∪ C)` is an unconditional set identity, so the
/// rewrite is always *correct*; whether it is an improvement is decided
/// afterwards, by [`cut_chain`], from the fidelity of what each form
/// actually produced.
fn collect_difference_chain(
    left: NodeId,
    right: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
) -> (NodeId, Vec<NodeId>) {
    let mut tools = vec![right];
    let mut base = left;
    while let Some(node) = nodes.get(&base) {
        match &node.op {
            CsgOp::Difference { left: l, right: r } => {
                tools.push(*r);
                base = *l;
            }
            _ => break,
        }
    }
    tools.reverse();
    (base, tools)
}

/// Cut `tools` out of `base`, batched into one difference when that keeps
/// the result analytic and chained one-at-a-time when it does not.
///
/// # Why not simply decide up front
///
/// The obvious gate is "batch when the tools do not touch", and the obvious
/// cheap test for that is pairwise AABB overlap. It does not work: the shape
/// this rewrite exists for is a ring of milled pockets, and a rectangular
/// pocket rotated about the part axis has an axis-aligned bounding box far
/// larger than itself. Twenty pockets spaced 18° apart on a 50 mm bolt
/// circle are pairwise disjoint as solids and pairwise overlapping as AABBs,
/// so the gate declined every single case it was written for — the exported
/// rotor stayed at five figures of facets with the batching code sitting
/// right there, never once firing.
///
/// A tighter geometric predicate would be its own project, and any predicate
/// still only guesses at what the boolean pipeline will make of the shape.
/// So this does not predict. It builds the batched form, asks the kernel
/// what it got, and keeps it only if the answer is a true B-rep.
///
/// # Cost is bounded, because correctness never depended on it
///
/// `A - B - C = A - (B u C)` holds unconditionally, so the batched form may
/// be abandoned at any point without changing the answer. Batching is purely
/// a performance policy, and this is the policy.
///
/// ## All the tools, or none of them
///
/// The obvious way to bound the cost is to cut the tools in groups — batch
/// twelve at a time rather than forty. Measured, that is the worst of both
/// worlds. The whole saving comes from trimming the base's faces *once*; a
/// chain split into `k` groups trims them `k` times, which is exactly the
/// degradation the batching exists to prevent, and it pays for `k` unions on
/// top. On the rana-60-cnc `can`, thirty tools in one chain:
///
/// | policy | time | `ADVANCED_FACE` |
/// |---|---|---|
/// | no batching (main) | 539 s | 247 002 |
/// | groups of <= 12 tools | > 300 s, killed | — |
/// | one batch of all thirty | 109 s | 379 |
///
/// So there is no tool-count cap and no fused-face cap. Either the whole
/// chain batches or none of it does.
///
/// ## The bound is wall clock, spent where it can be checked
///
/// What is capped is time, by [`BATCH_BUDGET`]. The budget is checked inside
/// [`union_all`]'s reduction — between pairs, where the work is actually
/// divisible — and once more before committing to the final difference.
/// That placement is the point: the union reduction is where an expensive
/// tool set announces itself. The rana-60-cnc `rotor` fuses twenty
/// 100-segment extruded sketches, and it is the *union* of those that
/// explodes, not the difference against it, so the deadline fires during the
/// reduction and the chain is cut as written. The `can`'s thirty cylinders
/// and boxes fuse well inside the budget and keep their win.
///
/// A single `Solid::difference` call cannot be interrupted, so the budget
/// cannot bound one that has already started. It does not need to: on every
/// part measured, a tool set whose union is cheap has a cheap difference
/// too, and one whose union is expensive never reaches the difference.
///
/// ## Fidelity, as before
///
/// A batched result that is not a true B-rep is discarded and the chain cut
/// one tool at a time — the check that was already here, unchanged.
/// Walk a left-leaning union chain `((a ∪ b) ∪ c) ∪ …` down to its operands,
/// in authored order. Only the LEFT operand is followed: the chain a pipe
/// produces nests on the left, and a right operand that is itself a union
/// is a deliberately grouped sub-assembly whose node other roots may share.
fn collect_union_chain(
    left: NodeId,
    right: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
) -> Vec<NodeId> {
    let mut operands = vec![right];
    let mut base = left;
    while let Some(node) = nodes.get(&base) {
        match &node.op {
            CsgOp::Union { left: l, right: r } => {
                operands.push(*r);
                base = *l;
            }
            _ => break,
        }
    }
    operands.push(base);
    operands.reverse();
    operands
}

/// The union node that adds each operand of [`collect_union_chain`], in the
/// same order. `None` for the last one, which the chain's own node adds, and for
/// the first, which nothing is added to.
fn union_chain_joins(left: NodeId, nodes: &HashMap<NodeId, vcad_ir::Node>) -> Vec<Option<NodeId>> {
    let mut joins = vec![None];
    let mut base = left;
    while let Some(CsgOp::Union { left: l, .. }) = nodes.get(&base).map(|n| &n.op) {
        joins.push(Some(base));
        base = *l;
    }
    joins.push(None);
    joins.reverse();
    joins
}

/// One operand of a union chain after rotation hoisting.
enum UnionOperand {
    /// Evaluate this node as authored.
    Single(NodeId),
    /// Several operands that were each wrapped in the SAME `Rotate`: their
    /// unrotated children, to be fused first and rotated once.
    Rotated {
        angles: vcad_ir::Vec3,
        children: Vec<NodeId>,
    },
}

/// Group a union chain's operands by their outermost rotation.
///
/// A generator that places a feature around an axis emits each piece of the
/// feature separately rotated — `[rotate 0 0 30 post]`, `[rotate 0 0 30
/// fillet-block]` — so faces that are exactly coplanar in the feature's own
/// frame reach the boolean as two independently rotated, *almost* coplanar
/// faces. Near-coincident planes are the worst input a boolean can get: the
/// stator that prompted this went from an analytic 3 s solve to a 210 s mesh
/// fallback on the first rotated fillet block. Rotation distributes over
/// union, so fusing same-rotation operands in their shared unrotated frame
/// and rotating the result once is exactly the same solid with the coplanar
/// contacts still exact. `VCAD_NO_UNION_HOIST=1` turns it off (a kernel knob,
/// so it is part of the cache key).
fn group_by_rotation(
    operand_ids: &[NodeId],
    nodes: &HashMap<NodeId, vcad_ir::Node>,
) -> Vec<UnionOperand> {
    if std::env::var_os("VCAD_NO_UNION_HOIST").is_some() {
        return operand_ids
            .iter()
            .map(|id| UnionOperand::Single(*id))
            .collect();
    }
    // (rotation bits) -> index into `out`, first-occurrence order preserved.
    let mut slot: HashMap<(u64, u64, u64), usize> = HashMap::new();
    let mut out: Vec<(Option<vcad_ir::Vec3>, Vec<NodeId>, NodeId)> = Vec::new();
    for id in operand_ids {
        let rotated = match nodes.get(id).map(|n| &n.op) {
            Some(CsgOp::Rotate { child, angles })
                if angles.x != 0.0 || angles.y != 0.0 || angles.z != 0.0 =>
            {
                Some((*child, *angles))
            }
            _ => None,
        };
        match rotated {
            Some((child, angles)) => {
                let key = (angles.x.to_bits(), angles.y.to_bits(), angles.z.to_bits());
                match slot.get(&key) {
                    Some(i) => out[*i].1.push(child),
                    None => {
                        slot.insert(key, out.len());
                        out.push((Some(angles), vec![child], *id));
                    }
                }
            }
            None => out.push((None, Vec::new(), *id)),
        }
    }
    out.into_iter()
        .map(|(angles, children, id)| match angles {
            // A rotation only one operand uses gains nothing from hoisting.
            Some(angles) if children.len() > 1 => UnionOperand::Rotated { angles, children },
            _ => UnionOperand::Single(id),
        })
        .collect()
}

/// The transform a `Rotate { angles }` node applies (degrees, X then Y then Z),
/// matching `collect_transform_chain`.
fn rotation_transform(angles: &vcad_ir::Vec3) -> Transform {
    let rx = Transform::rotation_x(angles.x.to_radians());
    let ry = Transform::rotation_y(angles.y.to_radians());
    let rz = Transform::rotation_z(angles.z.to_radians());
    rx.then(&ry).then(&rz)
}

/// How many operands must remain after the authored fold's first
/// non-analytic union before an alternative association is searched for.
const UNION_SEARCH_MIN_TAIL: usize = 8;

/// Fuse the members of a hoisted rotation group. Only reached once the search
/// has been triggered for the enclosing chain, so it always searches: a group
/// left as soup would disqualify the whole tree.
///
/// # Why the authored order comes first, everywhere
///
/// Reassociating a union is mathematically free and numerically anything
/// but, and **`Analytic` fidelity does not mean the solid is right**. Two
/// documents calibrate this:
///
/// * The rana-60 **stator** — a ring with fillet blocks unioned one at a time,
///   each a cube minus a cylinder tangent to the body's face. The second block
///   of a pair meets a face the first already trimmed along that tangent
///   line, and the union then either collapses to triangle soup or returns a
///   grossly wrong solid that still reports `Analytic`. An earlier revision
///   of this search chased fidelity alone and produced an all-analytic stator
///   in 52 s that was a third of the part's volume. The kernel now bounds
///   every union's volume (`union_volume_out_of_bounds`), so a wrong pair
///   reaches this code as a non-analytic one.
/// * The **shell-ring** tool pipe goes to soup at its third of four operands,
///   and the mesh path's result for it is clean and calibrated; an
///   all-analytic reassociation of the same four operands leaves the
///   downstream difference with non-manifold edges.
///
/// So the authored order is kept whenever it is clean (bit-identical
/// results), and an alternative is searched for only when the authored order
/// has failed AND a long tail of mesh booleans would follow — chained mesh
/// booleans re-split each other's coplanar caps without bound.
fn union_group(operands: Vec<Solid>) -> Solid {
    if let Ok(clean) = union_fold_analytic(&operands) {
        return clean;
    }
    if let Some(found) = union_tree(&operands, batch_budget()) {
        return found;
    }
    union_fold(operands)
}

/// The authored left fold, abandoned at the first union that is not analytic
/// (a failing union is cheap to detect; everything after it is not). `Err`
/// carries the index of the operand at which it failed.
fn union_fold_analytic(operands: &[Solid]) -> Result<Solid, usize> {
    let trace = std::env::var_os("VCAD_UNION_TRACE").is_some();
    let Some((first, rest)) = operands.split_first() else {
        return Err(0);
    };
    if first.fidelity() != SolidFidelity::Analytic {
        if trace {
            eprintln!("[union-fold] operand 0 is already {:?}", first.fidelity());
        }
        return Err(0);
    }
    let mut acc = first.clone();
    for (i, s) in rest.iter().enumerate() {
        if s.fidelity() != SolidFidelity::Analytic {
            if trace {
                eprintln!(
                    "[union-fold] operand {} is already {:?}",
                    i + 1,
                    s.fidelity()
                );
            }
            return Err(i + 1);
        }
        acc = acc.union(s);
        if acc.fidelity() != SolidFidelity::Analytic {
            if trace {
                eprintln!(
                    "[union-fold] union with operand {} of {} -> {:?} ({:?})",
                    i + 1,
                    operands.len(),
                    acc.fidelity(),
                    acc.degradations().last()
                );
            }
            return Err(i + 1);
        }
    }
    Ok(acc)
}

/// The authored left fold, to completion.
fn union_fold(operands: Vec<Solid>) -> Solid {
    let mut it = operands.into_iter();
    let mut acc = it.next().expect("union_fold needs at least one operand");
    for s in it {
        acc = acc.union(&s);
    }
    acc
}

/// [`union_fold`] for a chain as authored: a union that loses the exact form is
/// recorded with its own node, not with the last one of the chain.
fn union_chain(operands: Vec<Solid>, joins: &[Option<NodeId>]) -> Solid {
    let mut it = operands.into_iter().zip(joins);
    let (mut acc, _) = it.next().expect("union_chain needs at least one operand");
    for (s, join) in it {
        acc = acc.union(&s);
        if let Some(join) = join {
            acc.attribute_to(join.to_string());
        }
    }
    acc
}

/// Pairwise halving reduction, smallest operands first, with the budget
/// checked before every union.
///
/// Two things make this more than a plain halving:
///
/// * **Small first.** Operands are ordered by bounding-box volume, so detail
///   pieces fuse with each other before any of them meets the body. That is
///   not just cheaper: `body ∪ (a ∪ b)` stays analytic where `(body ∪ a) ∪ b`
///   collapses when `a` and `b` are fillet blocks whose cut cylinder is
///   tangent to the body's face — the second block then meets a face the first
///   one already trimmed along the same tangent line.
/// * **A bad pair is not the end.** A non-analytic union costs milliseconds to
///   discover, so the pair is left unfused, the level is rotated by one so
///   everything meets a different partner, and the reduction carries on.
/// * **A stall finishes here, not in the authored fold.** When a whole level
///   fuses nothing (or the budget runs out), what is left genuinely needs the
///   mesh boolean — so the few remaining groups are mesh-unioned. Going back
///   to the authored order instead would chain a mesh boolean per operand, and
///   chained mesh booleans re-split each other's coplanar caps without bound
///   (the rana-60 stator reached 16 GB before it was stopped).
fn union_tree(operands: &[Solid], mut budget: BatchBudget) -> Option<Solid> {
    if operands
        .iter()
        .any(|s| s.fidelity() != SolidFidelity::Analytic)
    {
        return None;
    }
    // `VCAD_UNION_TRACE=1`: one stderr line per pairwise union — how long it
    // took, what it touched, and whether it stayed analytic — so a document
    // that falls off the fast path says which contact did it.
    let trace = std::env::var_os("VCAD_UNION_TRACE").is_some();
    let size = |s: &Solid| {
        let (lo, hi) = s.bounding_box();
        (hi[0] - lo[0]).max(0.0) * (hi[1] - lo[1]).max(0.0) * (hi[2] - lo[2]).max(0.0)
    };
    let mut level: Vec<Solid> = operands.to_vec();
    level.sort_by(|a, b| {
        size(a)
            .partial_cmp(&size(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut depth = 0usize;
    while level.len() > 1 {
        depth += 1;
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut fused = 0usize;
        let mut refused = 0usize;
        // The last pair's mesh-boolean result, kept so a stall on the final
        // two groups does not pay for the same (expensive) union twice.
        let mut last_refused: Option<Solid> = None;
        let mut it = level.into_iter();
        while let Some(a) = it.next() {
            let Some(b) = it.next() else {
                next.push(a);
                break;
            };
            if !budget.spend(&a, &b) {
                if trace {
                    eprintln!("[union-tree] budget exhausted at level {depth}");
                }
                next.push(a);
                next.push(b);
                next.extend(it);
                return Some(union_fold(next));
            }
            let t0 = Instant::now();
            let u = a.union(&b);
            let clean = u.fidelity() == SolidFidelity::Analytic;
            if trace {
                let (alo, ahi) = a.bounding_box();
                let (blo, bhi) = b.bounding_box();
                eprintln!(
                    "[union-tree] L{depth} {:?} in {:.0} ms  vol {:.1} ∪ {:.1} = {:.1}  a=[{:.1},{:.1}]..[{:.1},{:.1}] b=[{:.1},{:.1}]..[{:.1},{:.1}]",
                    u.fidelity(),
                    t0.elapsed().as_secs_f64() * 1000.0,
                    a.volume(),
                    b.volume(),
                    u.volume(),
                    alo[0], alo[1], ahi[0], ahi[1], blo[0], blo[1], bhi[0], bhi[1]
                );
            }
            if clean {
                next.push(u);
                fused += 1;
            } else {
                // Leave the pair unfused; both get new partners next level.
                next.push(a);
                next.push(b);
                refused += 1;
                last_refused = Some(u);
            }
        }
        if fused == 0 {
            if trace {
                eprintln!(
                    "[union-tree] stalled at level {depth}: mesh-unioning the last {} groups",
                    next.len()
                );
            }
            return match last_refused {
                Some(u) if next.len() == 2 => Some(u),
                _ => Some(union_fold(next)),
            };
        }
        if refused > 0 {
            next.rotate_left(1);
        }
        level = next;
    }
    level.pop()
}

///
/// One that is a true B-rep but has a wide gap in its surface is discarded
/// as well: a tool that just touches another can make the one-go cut lose a
/// face. If the tools cut one at a time leave such a gap too, there is no
/// result to trust, and the part fails with [`EvalError::OpenCut`].
///
/// Closed tools can fuse into one that isn't. Cut with it, the part usually has
/// a gap as well and is refused later. If it is closed, it can have the wrong
/// shape, and nothing after this would notice. So it has to be the same solid as
/// the part cut tool by tool, or it fails with [`EvalError::Unsettled`].
fn cut_chain(base: Solid, tools: &[Solid]) -> Result<Solid, EvalError> {
    let mut batched_gap = None;

    let mut unconfirmed = None;

    if let Some(merged) = union_all(tools, batch_budget()) {
        if let Some(batched) = base.exact_difference(&merged) {
            // A base that is open itself (an imported surface, say) has
            // its gap from there, not from this cut.
            batched_gap = batched.wide_crack().filter(|_| base.wide_crack().is_none());
            if batched_gap.is_none() {
                let opened_by_joining =
                    || merged.open_edges() > 0 && tools.iter().all(|t| t.open_edges() == 0);
                if !opened_by_joining() || !batched.is_closed() {
                    // Two tools that touch can leave a face of their joint
                    // without a neighbour. One at a time they may cut clean.
                    if loose_edges(&batched) > 0 {
                        let by_tool = tools.iter().fold(base, |acc, t| acc.difference(t));
                        let clean = by_tool.fidelity() == SolidFidelity::Analytic
                            && loose_edges(&by_tool) == 0;
                        return Ok(if clean { by_tool } else { batched });
                    }
                    return Ok(batched);
                }
                unconfirmed = Some(batched);
            }
        }
    }

    let mut acc = base;
    for t in tools {
        acc = acc.difference(t);
    }
    if let Some(batched) = unconfirmed {
        return if batched.same_shape(&acc) {
            Ok(batched)
        } else {
            Err(EvalError::Unsettled)
        };
    }
    // Only a batched cut that had a gap calls for this check: what the plain
    // chain makes of other parts is unchanged.
    if let Some(gap) = batched_gap {
        if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
            eprintln!("vcad boolean: combined cut dropped, {gap:.3} mm gap; cut tool by tool");
        }
        return closed_or_error(acc, gap);
    }
    Ok(acc)
}

/// What the tools that aren't exact are joined from, if joining is all that cost
/// them their exact form: `base - (a ∪ b)` is `(base - a) - b`, whether or
/// not `a` and `b` can be joined. `None` if there is nothing to gain, or such a
/// tool is made of anything but joined and moved exact solids.
fn tool_pieces<F>(
    base: &Solid,
    tools: &[Solid],
    ids: &[NodeId],
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
    eval_child: &mut F,
) -> Result<Option<Vec<Solid>>, EvalError>
where
    F: FnMut(NodeId, &mut HashMap<NodeId, Option<Solid>>) -> Result<Option<Solid>, EvalError>,
{
    let exact = |s: &Solid| s.fidelity() == SolidFidelity::Analytic;
    if !exact(base) || tools.iter().all(exact) {
        return Ok(None);
    }
    let mut pieces = Vec::new();
    // Last in, first out, so that the pieces come in the order they are drawn.
    let mut left: Vec<_> = (ids.iter().zip(tools).rev())
        .filter(|(_, tool)| !exact(tool))
        .map(|(id, _)| (*id, Transform::identity()))
        .collect();
    while let Some((id, moved)) = left.pop() {
        let Some(solid) = eval_child(id, cache)? else {
            continue;
        };
        if exact(&solid) {
            pieces.push(solid.apply_transform(&moved));
            continue;
        }
        match nodes.get(&id).map(|n| &n.op) {
            Some(CsgOp::Union { left: a, right: b }) => {
                left.extend([(*b, moved.clone()), (*a, moved)]);
            }
            Some(op) if is_transform_op(op) => {
                let (own, child) = collect_transform_chain(op, nodes);
                left.push((child, moved.then(&own)));
            }
            _ => return Ok(None),
        }
    }
    Ok(Some(pieces))
}

/// `base` cut with the `pieces` of the tools that aren't exact and with the
/// other tools, if that is exact and the same solid as `cut`, which the tools
/// made as they are.
///
/// Every other tool goes into the first piece it can be joined to exactly. One
/// that shares a wall with a piece would else have to cut along a wall that is
/// already there.
fn cut_by_pieces(base: &Solid, pieces: Option<Vec<Solid>>, tools: &[Solid], cut: Solid) -> Solid {
    let is_exact = |s: &Solid| s.fidelity() == SolidFidelity::Analytic;
    let exact = pieces.and_then(|mut groups| {
        for tool in tools.iter().filter(|t| is_exact(t)) {
            let mut joined = (groups.iter().enumerate()).map(|(i, g)| (i, g.union(tool)));
            match joined.find(|(_, g)| is_exact(g)) {
                Some((i, group)) => groups[i] = group,
                None => groups.push(tool.clone()),
            }
        }
        let mut groups = groups.iter();
        groups.try_fold(base.clone(), |acc, group| acc.exact_difference(group))
    });
    match exact {
        Some(exact)
            if is_exact(&exact) && loose_edges(&exact) == 0 && exact.same_shape_as_mesh(&cut) =>
        {
            exact
        }
        _ => cut,
    }
}

/// Edges of a true B-rep that don't join two faces, by where they end. 0 for
/// a mesh.
fn loose_edges(solid: &Solid) -> usize {
    let Some(brep) = solid.as_brep() else {
        return 0;
    };
    let topo = &brep.topology;
    let end = |v| {
        let p = topo.vertices[v].point;
        [p.x, p.y, p.z].map(|c: f64| (c * 1e5).round() as i64)
    };
    let mut uses: HashMap<_, usize> = HashMap::new();
    for face in topo.faces.values() {
        for &l in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
            for he in topo.loop_half_edges(l) {
                let half = &topo.half_edges[he];
                let Some(next) = half.next else { continue };
                let (a, b) = (end(half.origin), end(topo.half_edges[next].origin));
                *uses.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }
    uses.values().filter(|n| *n % 2 == 1).count()
}

/// The part cut tool by tool, unless it has a wide gap as well, like the
/// `batched_gap` the combined cut had.
fn closed_or_error(by_tool: Solid, batched_gap: f64) -> Result<Solid, EvalError> {
    match by_tool.wide_crack() {
        Some(gap) => Err(EvalError::OpenCut {
            gap: gap.min(batched_gap),
        }),
        None => Ok(by_tool),
    }
}

/// How much work the batched attempt on one chain may cost.
///
/// Counted from the size of the solids, never from a clock: cutting in one go
/// and cutting tool by tool give different meshes, so a time limit made the
/// file depend on how busy the machine was.
///
/// The unit is one half-edge going into a union. Measured over some 370
/// unions, a union takes 20 to 90 µs per unit, so the limit is reached after
/// 12 to 54 s. The chains worth batching stay well below it, the largest one
/// measured at 0.5 million. A runaway chain (twenty extruded sketches that had
/// not fused in 30 minutes) is orders of magnitude past it, so the exact
/// figure is not delicate.
///
/// Override with `VCAD_BATCH_BUDGET` when profiling.
const BATCH_BUDGET: u64 = 600_000;

struct BatchBudget {
    left: u64,
}

fn batch_budget() -> BatchBudget {
    BatchBudget {
        left: std::env::var("VCAD_BATCH_BUDGET")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(BATCH_BUDGET),
    }
}

impl BatchBudget {
    /// Pay for the union of `a` and `b`. `false` if it no longer fits.
    fn spend(&mut self, a: &Solid, b: &Solid) -> bool {
        let size = |s: &Solid| match s.as_brep() {
            Some(brep) => brep.topology.half_edges.len() as u64,
            None => 3 * s.num_triangles() as u64,
        };
        // The part of a solid that lies within the other's box. A union pairs
        // up nothing else.
        let near = |s: &Solid, other: &Solid| match s.as_brep() {
            Some(brep) => {
                let (lo, hi) = other.bounding_box();
                let topo = &brep.topology;
                let within =
                    |p: [f64; 3]| (0..3).all(|k| p[k] >= lo[k] - 0.1 && p[k] <= hi[k] + 0.1);
                topo.half_edges
                    .values()
                    .filter(|he| {
                        let p = topo.vertices[he.origin].point;
                        within([p.x, p.y, p.z])
                    })
                    .count() as u64
            }
            None => size(s),
        };
        // Every solid is walked once, and the pairs between two large ones
        // start to count from a few hundred half-edges on.
        let pairs = near(a, b).saturating_mul(near(b, a));
        let cost = size(a) + size(b) + pairs / 500;
        let fits = cost <= self.left;
        self.left = self.left.saturating_sub(cost);
        fits
    }
}

/// Fuse `tools` into one solid, or `None` if the fusion is not itself a
/// clean B-rep — in which case cutting with it would degrade the result no
/// matter how well the difference behaved.
///
/// # Shape of the reduction
///
/// A left fold, in authored order, with the budget checked immediately
/// before each union. A pairwise halving reduction keeps each union between
/// operands of comparable size and is asymptotically the better shape, but
/// it cannot carry this guard: halving recurses to the leaves first and does
/// its unions on the way back up, so a budget can only be tested on the
/// way down, before any of the expensive merges have started. The fold puts
/// a check in front of every single union, which is what makes the budget
/// actually bound the work.
///
/// That matters more here than the asymptotics do. The fold's quadratic term
/// only bites on tool sets large enough that the budget stops the reduction
/// anyway, and when it does the caller falls back to the plain chain — the
/// same place the halving reduction would have left it, just detected
/// instead of endured.
///
/// Degradation stops the reduction where it happens: once any partial union
/// has left analytic representation, no amount of further unioning brings it
/// back, and the caller is going to discard the result anyway. `budget`
/// stops it for the same reason from the other direction: a reduction that
/// has used up the chain's batching budget has already cost more than the
/// re-trims it was going to save, so it gives up and lets the caller cut the
/// tools one at a time.
fn union_all(tools: &[Solid], mut budget: BatchBudget) -> Option<Solid> {
    let (first, rest) = tools.split_first()?;
    let mut merged = (first.fidelity() == SolidFidelity::Analytic).then(|| first.clone())?;
    for t in rest {
        if !budget.spend(&merged, t) {
            return None;
        }
        merged = merged.union(t);
        if merged.fidelity() != SolidFidelity::Analytic {
            return None;
        }
    }
    Some(merged)
}

/// Stamp the evaluating node's id onto every representation loss this node
/// introduced.
///
/// Losses inherited from operand solids were already attributed when their
/// own node was evaluated, so they keep the id of the node that actually
/// caused them. Without this, a STEP-export warning can only say
/// "`difference` fell back to the mesh boolean" with no way to find which
/// difference in a 30-node pipe it was.
///
/// A cut that is proven missing is no loss to go on with but an error, and so
/// are two different results with nothing to settle between them.
fn attribute_losses(node_id: NodeId, result: &mut Option<Solid>) -> Result<(), EvalError> {
    let Some(solid) = result else { return Ok(()) };
    solid.attribute_to(node_id.to_string());
    for event in solid.wrong_geometry_events() {
        match event.kind {
            LossKind::LostCut => return Err(EvalError::LostCut),
            LossKind::Unsettled => return Err(EvalError::Unsettled),
            _ => {}
        }
    }
    Ok(())
}

/// IR pick-time edge snapshot → the kernel's naming hint.
fn kernel_edge_hint(
    h: &Option<vcad_ir::NamedEdgeHint>,
) -> Option<vcad_kernel::vcad_kernel_naming::EdgeHint> {
    h.as_ref()
        .map(|h| vcad_kernel::vcad_kernel_naming::EdgeHint {
            midpoint: vcad_kernel::vcad_kernel_math::Point3::new(
                h.midpoint.x,
                h.midpoint.y,
                h.midpoint.z,
            ),
            direction: vcad_kernel::vcad_kernel_math::Vec3::new(
                h.direction.x,
                h.direction.y,
                h.direction.z,
            ),
            length: h.length,
        })
}

fn scope_primitive_names(node_id: NodeId, op: &CsgOp, result: &mut Option<Solid>) {
    let is_primitive = matches!(
        op,
        CsgOp::Cube { .. }
            | CsgOp::Cylinder { .. }
            | CsgOp::Sphere { .. }
            | CsgOp::Cone { .. }
            | CsgOp::Torus { .. }
            | CsgOp::Wedge { .. }
            | CsgOp::Prism { .. }
            | CsgOp::SpurGear { .. }
            // Extrudes seed names from their sketch segments (`side.<i>`,
            // `start`, `end`); scope them to the node like a primitive's.
            | CsgOp::Extrude { .. }
    );
    if !is_primitive {
        return;
    }
    if let Some(solid) = result {
        solid.set_name_scope(&format!("n{node_id}"));
    }
}

/// Build the solid for a [`CsgOp::SpurGear`]: the exact involute profile
/// (and bore, as an interior loop) extruded straight up the face width — no
/// boolean pass, the same path a sketch extrude takes. Shared by every
/// evaluator (vcad-eval, vcad-app, the WASM kernel) so a gear is the same
/// solid everywhere.
pub fn spur_gear_solid(op: &CsgOp) -> Result<Solid, EvalError> {
    let CsgOp::SpurGear { face_width, .. } = op else {
        return Err(EvalError::Gear("not a SpurGear node".to_string()));
    };
    let (segments, holes) = vcad_ir::gear::spur_gear_sketch(op).map_err(EvalError::Gear)?;
    let origin = vcad_ir::Vec3::new(0.0, 0.0, 0.0);
    let x_dir = vcad_ir::Vec3::new(1.0, 0.0, 0.0);
    let y_dir = vcad_ir::Vec3::new(0.0, 1.0, 0.0);
    let profile =
        ir_sketch_to_profile(&origin, &x_dir, &y_dir, &segments).map_err(EvalError::Sketch)?;
    let dir = to_vec3(&vcad_ir::Vec3::new(0.0, 0.0, *face_width));
    if holes.is_empty() {
        Solid::extrude(profile, dir).map_err(EvalError::Sketch)
    } else {
        let hole_loops = crate::convert::ir_holes_to_segments(&holes);
        Solid::extrude_with_holes(profile, &hole_loops, dir).map_err(EvalError::Sketch)
    }
}

/// Get a short human-readable name for a CsgOp variant.
pub(crate) fn op_name(op: &CsgOp) -> String {
    match op {
        CsgOp::Cube { .. } => "Cube",
        CsgOp::Cylinder { .. } => "Cylinder",
        CsgOp::Sphere { .. } => "Sphere",
        CsgOp::Cone { .. } => "Cone",
        CsgOp::Torus { .. } => "Torus",
        CsgOp::Wedge { .. } => "Wedge",
        CsgOp::Prism { .. } => "Prism",
        CsgOp::SpurGear { .. } => "SpurGear",
        CsgOp::Mirror { .. } => "Mirror",
        CsgOp::Empty => "Empty",
        CsgOp::Union { .. } => "Union",
        CsgOp::Difference { .. } => "Difference",
        CsgOp::Intersection { .. } => "Intersection",
        CsgOp::Translate { .. } => "Translate",
        CsgOp::Rotate { .. } => "Rotate",
        CsgOp::Scale { .. } => "Scale",
        CsgOp::LinearPattern { .. } => "LinearPattern",
        CsgOp::CircularPattern { .. } => "CircularPattern",
        CsgOp::SweepRotate { .. } => "SweepRotate",
        CsgOp::Shell { .. } => "Shell",
        CsgOp::Fillet { .. } => "Fillet",
        CsgOp::Chamfer { .. } => "Chamfer",
        CsgOp::EdgeBlend { .. } => "EdgeBlend",
        CsgOp::Sketch2D { .. } => "Sketch2D",
        CsgOp::SketchOnFace { .. } => "SketchOnFace",
        CsgOp::Text2D { .. } => "Text2D",
        CsgOp::Extrude { .. } => "Extrude",
        CsgOp::Revolve { .. } => "Revolve",
        CsgOp::Sweep { .. } => "Sweep",
        CsgOp::Loft { .. } => "Loft",
        CsgOp::Hull { .. } => "Hull",
        CsgOp::ImportedMesh { .. } => "ImportedMesh",
        CsgOp::StepImport { .. } => "StepImport",
        CsgOp::MeshImport { .. } => "MeshImport",
        CsgOp::PcbBoard { .. } => "PcbBoard",
        CsgOp::EmbroideryPattern { .. } => "EmbroideryPattern",
        CsgOp::PartInstance { .. } => "PartInstance",
        CsgOp::SheetMetalBaseFlangeRect { .. } => "SheetMetalBaseFlangeRect",
        CsgOp::SheetMetalEdgeFlange { .. } => "SheetMetalEdgeFlange",
        CsgOp::SheetMetalHem { .. } => "SheetMetalHem",
        CsgOp::SheetMetalJog { .. } => "SheetMetalJog",
        CsgOp::SheetMetalBaseFlangePolygon { .. } => "SheetMetalBaseFlangePolygon",
        CsgOp::SheetMetalCut { .. } => "SheetMetalCut",
        CsgOp::SheetMetalBendRelief { .. } => "SheetMetalBendRelief",
    }
    .to_string()
}

/// Estimate the width/height extent of a pad shape.
/// World-space AABB `(min_x, min_y, max_x, max_y)` of a footprint's estimated
/// component box, derived from pad extents in the footprint-local frame and
/// rotated by the footprint rotation. Returns `None` for footprints with no pads.
fn footprint_component_world_bbox(fp: &vcad_ir::ecad::Footprint) -> Option<(f64, f64, f64, f64)> {
    if fp.pads.is_empty() {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for pad in &fp.pads {
        let (pw, ph) = pad_extent(&pad.shape);
        min_x = min_x.min(pad.position.x - pw / 2.0);
        max_x = max_x.max(pad.position.x + pw / 2.0);
        min_y = min_y.min(pad.position.y - ph / 2.0);
        max_y = max_y.max(pad.position.y + ph / 2.0);
    }
    let (sin_r, cos_r) = fp.rotation.to_radians().sin_cos();
    let mut wmin_x = f64::INFINITY;
    let mut wmin_y = f64::INFINITY;
    let mut wmax_x = f64::NEG_INFINITY;
    let mut wmax_y = f64::NEG_INFINITY;
    for (lx, ly) in [
        (min_x, min_y),
        (min_x, max_y),
        (max_x, min_y),
        (max_x, max_y),
    ] {
        let wx = fp.position.x + lx * cos_r - ly * sin_r;
        let wy = fp.position.y + lx * sin_r + ly * cos_r;
        wmin_x = wmin_x.min(wx);
        wmax_x = wmax_x.max(wx);
        wmin_y = wmin_y.min(wy);
        wmax_y = wmax_y.max(wy);
    }
    Some((wmin_x, wmin_y, wmax_x, wmax_y))
}

fn pad_extent(shape: &PadShape) -> (f64, f64) {
    match shape {
        PadShape::Circle { diameter } => (*diameter, *diameter),
        PadShape::Rect { width, height }
        | PadShape::Oval { width, height }
        | PadShape::RoundRect { width, height, .. } => (*width, *height),
        PadShape::Custom { vertices } => {
            if vertices.is_empty() {
                return (0.5, 0.5);
            }
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for v in vertices {
                min_x = min_x.min(v.x);
                max_x = max_x.max(v.x);
                min_y = min_y.min(v.y);
                max_y = max_y.max(v.y);
            }
            (max_x - min_x, max_y - min_y)
        }
    }
}

// ============================================================================
// Copper mesh generation helpers
// ============================================================================

/// A raw triangle mesh: vertices as [x,y,z] and triangle indices as [a,b,c].
pub(crate) type RawMesh = (Vec<[f64; 3]>, Vec<[u32; 3]>);

/// Default copper thickness (mm) if not specified in stackup.
const DEFAULT_COPPER_THICKNESS: f64 = 0.035;

/// Z offset for the top of a copper layer.
pub(crate) fn layer_z_top(pcb: &Pcb, layer: PcbLayer) -> f64 {
    match layer {
        PcbLayer::FCu => pcb.outline.thickness,
        PcbLayer::BCu => 0.0,
        _ => pcb.outline.thickness / 2.0,
    }
}

/// Copper thickness from the stackup, falling back to default.
pub(crate) fn copper_thickness(pcb: &Pcb, layer: PcbLayer) -> f64 {
    pcb.stackup
        .layers
        .iter()
        .find(|l| l.layer == layer)
        .and_then(|l| l.copper_thickness)
        .unwrap_or(DEFAULT_COPPER_THICKNESS)
}

/// Top/bottom Z of the slab copper occupies on `layer`, ordered
/// so `z_hi > z_lo` regardless of which side of the board the layer is on.
fn copper_z_span(pcb: &Pcb, layer: PcbLayer) -> (f64, f64) {
    let z_top = layer_z_top(pcb, layer);
    let ct = copper_thickness(pcb, layer);
    let z_other = if layer == PcbLayer::FCu {
        z_top - ct
    } else {
        z_top + ct
    };
    (z_top.min(z_other), z_top.max(z_other))
}

/// Segment count for a round trace end cap.
const CAP_SEGS: usize = 12;

/// Append an outward-facing cylinder (round trace end cap / joint disc) of
/// radius `r` centered at `(cx, cy)`, spanning `z_lo..z_hi`.
///
/// The fans and the side wall use *separate* vertex sets so smooth-normal
/// recomputation keeps the fans flat (±z) instead of blending them with the
/// wall — a shared ring shades every joint as a bump. The cap also overshoots
/// the slab by a hair so its coplanar fan never z-fights the segment's top.
fn append_endcap(
    verts: &mut Vec<[f64; 3]>,
    tris: &mut Vec<[u32; 3]>,
    cx: f64,
    cy: f64,
    r: f64,
    z_lo: f64,
    z_hi: f64,
) {
    let eps = (z_hi - z_lo) * 0.05;
    let (z_lo, z_hi) = (z_lo - eps, z_hi + eps);
    let n = CAP_SEGS as u32;
    let ring = |verts: &mut Vec<[f64; 3]>, z: f64| {
        let start = verts.len() as u32;
        for i in 0..CAP_SEGS {
            let a = 2.0 * std::f64::consts::PI * i as f64 / CAP_SEGS as f64;
            verts.push([cx + r * a.cos(), cy + r * a.sin(), z]);
        }
        start
    };

    // Top fan (+z).
    let tc = verts.len() as u32;
    verts.push([cx, cy, z_hi]);
    let top = ring(verts, z_hi);
    // Bottom fan (-z).
    let bc = verts.len() as u32;
    verts.push([cx, cy, z_lo]);
    let bot = ring(verts, z_lo);
    // Side wall (its own rings).
    let wt = ring(verts, z_hi);
    let wb = ring(verts, z_lo);

    for i in 0..n {
        let j = (i + 1) % n;
        tris.push([tc, top + i, top + j]);
        tris.push([bc, bot + j, bot + i]);
        tris.push([wt + i, wb + j, wt + j]);
        tris.push([wt + i, wb + i, wb + j]);
    }
}

#[cfg(test)]
mod via_mesh_tests {
    use super::*;

    fn open_edge_count(vertices: &[f32], indices: &[u32]) -> usize {
        // Vertices compared exactly: a T-junction or sliver gap is open here.
        let key = |i: u32| {
            let v = &vertices[i as usize * 3..i as usize * 3 + 3];
            [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
        };
        let mut net = HashMap::<([u32; 3], [u32; 3]), i32>::new();
        for t in indices.as_chunks::<3>().0 {
            for k in 0..3 {
                let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
                if a == b {
                    continue;
                }
                let (lo, hi, d) = if a < b { (a, b, 1) } else { (b, a, -1) };
                *net.entry((lo, hi)).or_default() += d;
            }
        }
        net.values().map(|n| n.unsigned_abs() as usize).sum()
    }

    #[test]
    fn stator_board_slab_with_cutouts_is_closed() {
        let doc: vcad_ir::Document =
            serde_json::from_str(include_str!("../../../examples/pcb-motor/stator-v3.vcad"))
                .unwrap();
        let CsgOp::PcbBoard { board } = &doc.nodes[&1].op else {
            panic!("stator-v3 root is a PcbBoard");
        };
        // Outline and cutouts only: copper is merged as separate open-free shells.
        let mut bare = (**board).clone();
        bare.footprints.clear();
        bare.traces.clear();
        bare.trace_arcs.clear();
        bare.vias.clear();
        bare.zones.clear();
        assert!(bare.outline.cutouts.len() >= 2);
        let mut slab_doc = doc.clone();
        slab_doc.nodes.get_mut(&1).unwrap().op = CsgOp::PcbBoard {
            board: Box::new(bare),
        };
        let scene = evaluate_document(&slab_doc, &EvalOptions::default()).expect("board evaluates");
        let part = &scene.parts[0];
        assert_eq!(open_edge_count(&part.mesh.positions, &part.mesh.indices), 0);
    }

    fn volume((verts, tris): &RawMesh) -> f64 {
        tris.iter()
            .map(|t| {
                let [p, q, r] = t.map(|i| verts[i as usize]);
                (p[0] * (q[1] * r[2] - q[2] * r[1]) - p[1] * (q[0] * r[2] - q[2] * r[0])
                    + p[2] * (q[0] * r[1] - q[1] * r[0]))
                    / 6.0
            })
            .sum()
    }

    fn top_area((verts, tris): &RawMesh) -> f64 {
        tris.iter()
            .map(|t| {
                let [p, q, r] = t.map(|i| verts[i as usize]);
                ((q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])).abs() / 2.0
            })
            .sum::<f64>()
            / 2.0
    }

    fn assert_solid(what: &str, mesh: &RawMesh, area: f64) {
        let positions: Vec<f32> = mesh.0.iter().flatten().map(|v| *v as f32).collect();
        let indices: Vec<u32> = mesh.1.iter().flatten().copied().collect();
        assert_eq!(open_edge_count(&positions, &indices), 0, "{what}: open");
        let expected = area * DEFAULT_COPPER_THICKNESS;
        let v = volume(mesh);
        assert!((v - expected).abs() < 1e-4 * expected, "{what}: {v}");
        let flat = top_area(mesh);
        assert!((flat - area).abs() < 1e-4 * area, "{what}: covers {flat}");
    }

    /// Pours and pads on every copper layer are closed bodies wound outward,
    /// whichever way round the outline is drawn, and fill just the outline.
    #[test]
    fn pours_and_pads_are_closed_and_wound_outward() {
        let doc: vcad_ir::Document =
            serde_json::from_str(include_str!("../../../examples/pcb-motor/stator-v3.vcad"))
                .unwrap();
        let CsgOp::PcbBoard { board } = &doc.nodes[&1].op else {
            panic!("stator-v3 root is a PcbBoard");
        };
        let mut board = (**board).clone();
        board.stackup.layers.clear();
        let shapes: [(&str, &[(f64, f64)], f64); 3] = [
            ("square", &[(0., 0.), (9., 0.), (9., 9.), (0., 9.)], 81.0),
            // With a point in the middle of one side.
            (
                "L",
                &[
                    (8., 0.),
                    (8., 3.),
                    (3., 3.),
                    (3., 8.),
                    (0., 8.),
                    (0., 4.),
                    (0., 0.),
                ],
                39.0,
            ),
            (
                "U",
                &[
                    (0., 0.),
                    (9., 0.),
                    (9., 9.),
                    (6., 9.),
                    (6., 3.),
                    (3., 3.),
                    (3., 9.),
                    (0., 9.),
                ],
                63.0,
            ),
        ];
        for layer in [PcbLayer::FCu, PcbLayer::In1Cu, PcbLayer::BCu] {
            for (name, ring, area) in shapes {
                for reversed in [false, true] {
                    let outline: Vec<_> =
                        ring.iter().map(|&(x, y)| vcad_ir::Vec2 { x, y }).collect();
                    let mut zone: Zone = serde_json::from_value(serde_json::json!({
                        "outline": outline, "net": "GND", "layer": layer, "clearance": 0.2,
                    }))
                    .unwrap();
                    if reversed {
                        zone.outline.reverse();
                    }
                    let what = format!("{name} on {layer:?}, reversed {reversed}");
                    assert_solid(&what, &zone_to_mesh(&zone, &board), area);
                }
            }
            let mut fp = board.footprints.first().cloned().expect("a footprint");
            fp.rotation = 30.0;
            let mut pad = fp.pads[0].clone();
            pad.shape = PadShape::Rect {
                width: 2.0,
                height: 1.0,
            };
            pad.layers = vec![layer];
            assert_solid(
                &format!("pad on {layer:?}"),
                &pad_to_mesh(&pad, &fp, &board),
                2.0,
            );
        }
    }

    #[test]
    fn via_barrels_are_closed_and_wound_outward() {
        let doc: vcad_ir::Document =
            serde_json::from_str(include_str!("../../../examples/pcb-motor/stator-v3.vcad"))
                .unwrap();
        let CsgOp::PcbBoard { board } = &doc.nodes[&1].op else {
            panic!("stator-v3 root is a PcbBoard");
        };
        assert!(!board.vias.is_empty());
        for via in &board.vias {
            let (verts, tris) = via_to_mesh(via, board, 16, 0.0);
            let mut net = HashMap::<(u32, u32), i32>::new();
            let mut volume = 0.0;
            for t in &tris {
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    *net.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
                }
                let [p, q, r] = [
                    verts[t[0] as usize],
                    verts[t[1] as usize],
                    verts[t[2] as usize],
                ];
                volume += (p[0] * (q[1] * r[2] - q[2] * r[1]) - p[1] * (q[0] * r[2] - q[2] * r[0])
                    + p[2] * (q[0] * r[1] - q[1] * r[0]))
                    / 6.0;
            }
            assert!(net.values().all(|n| *n == 0), "via mesh has open edges");
            // A 16-gon annulus: polygon area 8·r²·sin(2π/16), both radii.
            let sector = 8.0 * (std::f64::consts::TAU / 16.0).sin();
            let (ro, ri) = (via.diameter / 2.0, via.drill / 2.0);
            let expected = sector * (ro * ro - ri * ri) * board.outline.thickness;
            assert!(
                (volume - expected).abs() < 1e-9 * expected.max(1.0),
                "volume {volume} vs {expected}"
            );
        }
    }
}

/// Generate a box mesh for a trace segment (oriented ribbon at layer Z) with
/// round end caps, so chained segments (arc approximations, routed polylines)
/// read as continuous copper instead of disjoint tiles with gaps at joints.
/// All faces wind outward. Returns (vertices [x,y,z], triangle indices).
pub(crate) fn trace_to_mesh(trace: &Trace, pcb: &Pcb) -> RawMesh {
    let (z_lo, z_hi) = copper_z_span(pcb, trace.layer);

    let dx = trace.end.x - trace.start.x;
    let dy = trace.end.y - trace.start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-9 {
        return (vec![], vec![]);
    }

    // Perpendicular half-width offset
    let hw = trace.width / 2.0;
    let nx = -dy / len * hw;
    let ny = dx / len * hw;

    let s = trace.start;
    let e = trace.end;

    // Corner positions: 4 top, 4 bottom.
    let c = [
        [s.x + nx, s.y + ny, z_hi], // 0
        [e.x + nx, e.y + ny, z_hi], // 1
        [e.x - nx, e.y - ny, z_hi], // 2
        [s.x - nx, s.y - ny, z_hi], // 3
        [s.x + nx, s.y + ny, z_lo], // 4
        [e.x + nx, e.y + ny, z_lo], // 5
        [e.x - nx, e.y - ny, z_lo], // 6
        [s.x - nx, s.y - ny, z_lo], // 7
    ];

    // Each face gets its own 4 vertices so smooth-normal recomputation keeps
    // faces flat — shared corners average top with walls and shade every
    // segment as a rounded sausage. Quads are outward-wound (a, b, c, d) →
    // (a,b,c) + (a,c,d).
    let quads: [[usize; 4]; 6] = [
        [0, 3, 2, 1], // top (+z)
        [4, 5, 6, 7], // bottom (-z)
        [0, 1, 5, 4], // +normal side
        [3, 7, 6, 2], // -normal side
        [0, 4, 7, 3], // start end
        [1, 2, 6, 5], // end end
    ];
    let mut verts: Vec<[f64; 3]> = Vec::with_capacity(24);
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(12);
    for q in quads {
        let b = verts.len() as u32;
        for &i in &q {
            verts.push(c[i]);
        }
        tris.push([b, b + 1, b + 2]);
        tris.push([b, b + 2, b + 3]);
    }

    append_endcap(&mut verts, &mut tris, s.x, s.y, hw, z_lo, z_hi);
    append_endcap(&mut verts, &mut tris, e.x, e.y, hw, z_lo, z_hi);

    (verts, tris)
}

/// Generate a mesh for an arc trace: a continuous swept ribbon (shared
/// vertex rings between sectors — no gaps or overlapping tiles) with round
/// end caps, matching `trace_to_mesh`'s copper slab Z span.
pub(crate) fn trace_arc_to_mesh(arc: &TraceArc, pcb: &Pcb) -> RawMesh {
    if arc.radius <= 1e-9 || arc.width <= 0.0 {
        return (vec![], vec![]);
    }
    let (z_lo, z_hi) = copper_z_span(pcb, arc.layer);
    let hw = (arc.width / 2.0).min(arc.radius - 1e-9);
    let r_in = arc.radius - hw;
    let r_out = arc.radius + hw;

    // Sample with increasing angle (an arc trace has no direction), so the
    // winding below is uniform.
    let (a0, a1) = if arc.end_angle >= arc.start_angle {
        (arc.start_angle, arc.end_angle)
    } else {
        (arc.end_angle, arc.start_angle)
    };
    let sweep = a1 - a0;
    if sweep < 1e-9 {
        return (vec![], vec![]);
    }
    let segs = ((sweep / 6.0).ceil() as usize).clamp(4, 256);

    let mut verts: Vec<[f64; 3]> = Vec::with_capacity((segs + 1) * 8 + 2 * (CAP_SEGS * 4 + 2));
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(segs * 8);

    // Ring layout per sample i (8 verts): the top face, bottom face, and the
    // two walls each get their own copies of the shared ring positions, so
    // smooth-normal recomputation keeps the top flat instead of blending it
    // with the walls into a rounded tube.
    //   0 outer-top / 1 inner-top      (top face)
    //   2 outer-bot / 3 inner-bot      (bottom face)
    //   4 outer-top / 5 outer-bot      (outer wall)
    //   6 inner-top / 7 inner-bot      (inner wall)
    for i in 0..=segs {
        let a = (a0 + sweep * i as f64 / segs as f64).to_radians();
        let (c, s) = (a.cos(), a.sin());
        let ox = arc.center.x + r_out * c;
        let oy = arc.center.y + r_out * s;
        let ix = arc.center.x + r_in * c;
        let iy = arc.center.y + r_in * s;
        verts.push([ox, oy, z_hi]);
        verts.push([ix, iy, z_hi]);
        verts.push([ox, oy, z_lo]);
        verts.push([ix, iy, z_lo]);
        verts.push([ox, oy, z_hi]);
        verts.push([ox, oy, z_lo]);
        verts.push([ix, iy, z_hi]);
        verts.push([ix, iy, z_lo]);
    }
    for i in 0..segs as u32 {
        let b = i * 8;
        let j = b + 8;
        // Top (+z), bottom (-z).
        tris.push([b, j, j + 1]);
        tris.push([b, j + 1, b + 1]);
        tris.push([b + 2, j + 3, j + 2]);
        tris.push([b + 2, b + 3, j + 3]);
        // Outer wall (radially out), inner wall (radially in).
        tris.push([b + 4, j + 5, j + 4]);
        tris.push([b + 4, b + 5, j + 5]);
        tris.push([b + 6, j + 6, j + 7]);
        tris.push([b + 6, j + 7, b + 7]);
    }

    // Flat end faces close the ribbon (watertight even without the caps).
    // Start face outward = -tangent, end face outward = +tangent. They reuse
    // wall verts — the faces sit under the round caps, so their shading is
    // never visible.
    let last = segs as u32 * 8;
    tris.push([4, 6, 7]);
    tris.push([4, 7, 5]);
    tris.push([last + 4, last + 7, last + 6]);
    tris.push([last + 4, last + 5, last + 7]);

    // Round caps at both arc endpoints (centerline).
    for a in [a0.to_radians(), a1.to_radians()] {
        let cx = arc.center.x + arc.radius * a.cos();
        let cy = arc.center.y + arc.radius * a.sin();
        append_endcap(&mut verts, &mut tris, cx, cy, hw, z_lo, z_hi);
    }

    (verts, tris)
}

/// Generate a cylindrical via mesh (outer cylinder + top/bottom annular
/// rings). `z_over` extends the barrel past both board faces — the layered
/// preview uses it to punch the annular rings through the soldermask shells.
pub(crate) fn via_to_mesh(via: &Via, pcb: &Pcb, n_seg: usize, z_over: f64) -> RawMesh {
    let z_top = pcb.outline.thickness + z_over;
    let z_bot = -z_over;
    let r_outer = via.diameter / 2.0;
    let r_inner = via.drill / 2.0;
    let cx = via.position.x;
    let cy = via.position.y;

    let mut verts = Vec::new();
    let mut tris = Vec::new();

    // Generate circle points
    let angles: Vec<f64> = (0..n_seg)
        .map(|i| 2.0 * std::f64::consts::PI * i as f64 / n_seg as f64)
        .collect();

    // Outer cylinder: top ring (0..n_seg), bottom ring (n_seg..2*n_seg)
    for &a in &angles {
        let x = cx + r_outer * a.cos();
        let y = cy + r_outer * a.sin();
        verts.push([x, y, z_top]);
    }
    for &a in &angles {
        let x = cx + r_outer * a.cos();
        let y = cy + r_outer * a.sin();
        verts.push([x, y, z_bot]);
    }

    // Outer cylinder side faces
    let n = n_seg as u32;
    for i in 0..n {
        let next = (i + 1) % n;
        // top-ring[i], bot-ring[next], top-ring[next] — wound outward, so each
        // rim edge cancels against the annular cap that shares it.
        tris.push([i, n + next, next]);
        tris.push([i, n + i, n + next]);
    }

    // Inner cylinder (drill hole): top ring, bottom ring
    let inner_top_start = verts.len() as u32;
    for &a in &angles {
        let x = cx + r_inner * a.cos();
        let y = cy + r_inner * a.sin();
        verts.push([x, y, z_top]);
    }
    let inner_bot_start = verts.len() as u32;
    for &a in &angles {
        let x = cx + r_inner * a.cos();
        let y = cy + r_inner * a.sin();
        verts.push([x, y, z_bot]);
    }

    // Inner cylinder side faces (reversed winding — faces the drill axis)
    for i in 0..n {
        let next = (i + 1) % n;
        tris.push([
            inner_top_start + i,
            inner_top_start + next,
            inner_bot_start + next,
        ]);
        tris.push([
            inner_top_start + i,
            inner_bot_start + next,
            inner_bot_start + i,
        ]);
    }

    // Top annular ring: connects outer top ring to inner top ring
    for i in 0..n {
        let next = (i + 1) % n;
        tris.push([i, inner_top_start + next, inner_top_start + i]);
        tris.push([i, next, inner_top_start + next]);
    }

    // Bottom annular ring: connects outer bottom ring to inner bottom ring
    for i in 0..n {
        let next = (i + 1) % n;
        tris.push([n + i, inner_bot_start + i, inner_bot_start + next]);
        tris.push([n + i, inner_bot_start + next, n + next]);
    }

    (verts, tris)
}

/// Generate a mesh for a pad on a footprint, positioned in board space.
pub(crate) fn pad_to_mesh(pad: &Pad, fp: &Footprint, pcb: &Pcb) -> RawMesh {
    let (pw, ph) = pad_extent(&pad.shape);
    if pw < 1e-9 || ph < 1e-9 {
        return (vec![], vec![]);
    }

    // Determine which copper layer this pad lives on
    let layer = pad
        .layers
        .iter()
        .find(|l| l.is_copper())
        .copied()
        .unwrap_or(if fp.front {
            PcbLayer::FCu
        } else {
            PcbLayer::BCu
        });

    let (z_bot, z_top) = copper_z_span(pcb, layer);

    // Pad position in board space (footprint position + pad offset)
    let rot_rad = fp.rotation.to_radians();
    let cos_r = rot_rad.cos();
    let sin_r = rot_rad.sin();
    let px = fp.position.x + pad.position.x * cos_r - pad.position.y * sin_r;
    let py = fp.position.y + pad.position.x * sin_r + pad.position.y * cos_r;

    let hw = pw / 2.0;
    let hh = ph / 2.0;

    // Total rotation = footprint rotation + pad rotation
    let pad_rot = (fp.rotation + pad.rotation).to_radians();
    let cp = pad_rot.cos();
    let sp = pad_rot.sin();

    // 4 corners of the pad rectangle, rotated
    let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];

    let mut verts = Vec::with_capacity(8);
    for &(lx, ly) in &corners {
        let rx = lx * cp - ly * sp + px;
        let ry = lx * sp + ly * cp + py;
        verts.push([rx, ry, z_top]);
    }
    for &(lx, ly) in &corners {
        let rx = lx * cp - ly * sp + px;
        let ry = lx * sp + ly * cp + py;
        verts.push([rx, ry, z_bot]);
    }

    let tris = vec![
        [0, 1, 2],
        [0, 2, 3], // top
        [4, 6, 5],
        [4, 7, 6], // bottom
        [0, 5, 1],
        [0, 4, 5], // front
        [2, 7, 3],
        [2, 6, 7], // back
        [0, 3, 7],
        [0, 7, 4], // left
        [1, 5, 6],
        [1, 6, 2], // right
    ];

    (verts, tris)
}

/// Generate a mesh for a copper zone: its outline, either way round, extruded
/// by the copper thickness. All faces wind outward.
pub(crate) fn zone_to_mesh(zone: &Zone, pcb: &Pcb) -> RawMesh {
    if zone.outline.len() < 3 {
        return (vec![], vec![]);
    }
    let (z_bot, z_top) = copper_z_span(pcb, zone.layer);

    let mut ring: Vec<[f64; 2]> = zone.outline.iter().map(|v| [v.x, v.y]).collect();
    let n = ring.len();
    // Twice the signed area of the corner at `b`.
    let turn = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0])
    };
    let area: f64 = (1..n - 1)
        .map(|i| turn(ring[0], ring[i], ring[i + 1]))
        .sum();
    if area < 0.0 {
        ring.reverse();
    }

    // A fan from the first corner only fills a convex outline.
    let concave = (0..n).any(|i| turn(ring[i], ring[(i + 1) % n], ring[(i + 2) % n]) < -1e-9);
    if concave {
        if let Some(mesh) = extrude_ring(&ring, z_bot, z_top) {
            return mesh;
        }
    }

    let nu = n as u32;
    // Top vertices, then bottom vertices.
    let verts = [z_top, z_bot]
        .iter()
        .flat_map(|&z| ring.iter().map(move |p| [p[0], p[1], z]))
        .collect();
    let mut tris = Vec::with_capacity(4 * n);
    for i in 1..nu - 1 {
        tris.push([0, i, i + 1]);
        tris.push([nu, nu + i + 1, nu + i]);
    }
    for i in 0..nu {
        let next = (i + 1) % nu;
        tris.push([i, nu + next, next]);
        tris.push([i, nu + i, nu + next]);
    }

    (verts, tris)
}

/// Extrude a closed ring from `z_lo` to `z_hi`. `None` when the kernel refuses
/// the outline.
fn extrude_ring(ring: &[[f64; 2]], z_lo: f64, z_hi: f64) -> Option<RawMesh> {
    let point = |p: [f64; 2]| vcad_ir::Vec2 { x: p[0], y: p[1] };
    let segments: Vec<_> = (0..ring.len())
        .map(|i| vcad_ir::SketchSegment2D::Line {
            start: point(ring[i]),
            end: point(ring[(i + 1) % ring.len()]),
        })
        .collect();
    let profile = ir_sketch_to_profile(
        &vcad_ir::Vec3::new(0.0, 0.0, z_lo),
        &vcad_ir::Vec3::new(1.0, 0.0, 0.0),
        &vcad_ir::Vec3::new(0.0, 1.0, 0.0),
        &segments,
    )
    .ok()?;
    let mesh = Solid::extrude(profile, Vec3::new(0.0, 0.0, z_hi - z_lo))
        .ok()?
        .to_mesh(32);
    let verts = mesh.vertices.as_chunks::<3>().0;
    let tris = mesh.indices.as_chunks::<3>().0;
    (!tris.is_empty()).then(|| {
        (
            verts.iter().map(|v| v.map(f64::from)).collect(),
            tris.to_vec(),
        )
    })
}

/// Merge multiple meshes into a single flat vertex/index buffer (f32 positions, u32 indices).
fn merge_copper_meshes(meshes: &[RawMesh]) -> (Vec<f32>, Vec<u32>) {
    let total_verts: usize = meshes.iter().map(|(v, _)| v.len()).sum();
    let total_tris: usize = meshes.iter().map(|(_, t)| t.len()).sum();

    let mut positions = Vec::with_capacity(total_verts * 3);
    let mut indices = Vec::with_capacity(total_tris * 3);
    let mut vert_offset: u32 = 0;

    for (verts, tris) in meshes {
        for v in verts {
            positions.push(v[0] as f32);
            positions.push(v[1] as f32);
            positions.push(v[2] as f32);
        }
        for tri in tris {
            indices.push(tri[0] + vert_offset);
            indices.push(tri[1] + vert_offset);
            indices.push(tri[2] + vert_offset);
        }
        vert_offset += verts.len() as u32;
    }

    (positions, indices)
}

/// Best-effort extraction of a human-readable message from a panic payload.
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown kernel panic".to_string()
    }
}

/// Convert kernel TriangleMesh to EvaluatedMesh.
fn tri_to_evaluated(tri: &TriangleMesh) -> EvaluatedMesh {
    EvaluatedMesh {
        positions: tri.vertices.clone(),
        indices: tri.indices.clone(),
        normals: if tri.normals.is_empty() {
            None
        } else {
            Some(tri.normals.clone())
        },
        face_kinds: if tri.face_kinds.len() == tri.indices.len() / 3 {
            Some(tri.face_kinds.clone())
        } else {
            None
        },
        face_ids: if tri.face_ids.len() == tri.indices.len() / 3 {
            Some(tri.face_ids.clone())
        } else {
            None
        },
    }
}

/// Convert kernel TriangleMesh to EvaluatedMesh after running the
/// render-bake pipeline.
///
/// Use this at every call site that produces a mesh for the renderer,
/// STL/GLB export, or the ray tracer so they all receive a single
/// consistent shading pipeline (crease-aware vertex normals today, more
/// render-only transforms in the future) independent of which tessellator
/// produced the mesh. The output is unindexed.
fn tri_to_evaluated_render(mut tri: TriangleMesh) -> EvaluatedMesh {
    vcad_kernel_tessellate::render_bake_default(&mut tri);
    let tri_count = tri.indices.len() / 3;
    EvaluatedMesh {
        positions: tri.vertices,
        indices: tri.indices,
        normals: if tri.normals.is_empty() {
            None
        } else {
            Some(tri.normals)
        },
        face_kinds: if tri.face_kinds.len() == tri_count {
            Some(tri.face_kinds)
        } else {
            None
        },
        // The render bake unindexes (a vertex per triangle corner) but never
        // reorders triangles, so the per-triangle ids stay aligned.
        face_ids: if tri.face_ids.len() == tri_count {
            Some(tri.face_ids)
        } else {
            None
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::ecad::PadType;
    use vcad_ir::Vec2;

    #[test]
    fn batch_budget_counts_size_not_time() {
        let block = Solid::cube(1.0, 1.0, 1.0);
        let mut budget = BatchBudget { left: 100 };
        let mut unions = 0;
        while budget.spend(&block, &block) {
            unions += 1;
            // Slow machine: must not change how many unions fit.
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // A block has 24 half-edges, so a union of two costs 49.
        assert_eq!(unions, 2);
        assert!(!budget.spend(&block, &block), "spent stays spent");
    }

    /// A sound combined cut is kept as it is, not cut again tool by tool.
    #[test]
    fn a_sound_combined_cut_stays() {
        let base = Solid::cube(60.0, 40.0, 10.0);
        let hole = |x: f64| Solid::cylinder(5.0, 14.0, 0).translate(x, 20.0, -2.0);
        // Two holes that overlap, one on its own.
        let tools = [hole(15.0), hole(21.0), hole(45.0)];
        let mesh = |s: &Solid| {
            let m = s.to_mesh(0);
            (m.vertices, m.indices)
        };

        let in_one = base.difference(&union_all(&tools, batch_budget()).unwrap());
        assert_eq!(in_one.fidelity(), SolidFidelity::Analytic);
        assert_eq!(in_one.wide_crack(), None);
        let by_tool = tools.iter().fold(base.clone(), |a, t| a.difference(t));
        assert!(mesh(&in_one) != mesh(&by_tool), "can't tell the two apart");

        let cut = cut_chain(base, &tools).unwrap();
        assert!(mesh(&cut) == mesh(&in_one), "cut again without need");
    }

    /// A gap also in the part cut tool by tool: an error with the narrower
    /// width, not a part.
    #[test]
    fn a_gap_in_both_cuts_is_an_error() {
        let whole = Solid::cube(10.0, 20.0, 30.0);
        assert!(closed_or_error(whole.clone(), 3.0).is_ok());

        let mut brep = whole.brep().unwrap().clone();
        let shell = brep.topology.solids[brep.solid_id].outer_shell;
        brep.topology.shells[shell].faces.remove(0);
        let open = Solid::from_brep(brep);
        let width = open.wide_crack().unwrap();
        assert!(width > 3.0, "{width}");
        for (batched, narrower) in [(3.0, 3.0), (99.0, width)] {
            let Err(e) = closed_or_error(open.clone(), batched) else {
                panic!("an open part was kept");
            };
            assert!(
                matches!(e, EvalError::OpenCut { gap } if gap == narrower),
                "{e}"
            );
            assert!(e.to_string().starts_with("cut failed: "), "{e}");
        }
    }

    fn pad(number: &str, x: f64, y: f64, w: f64, h: f64) -> Pad {
        Pad {
            number: number.to_string(),
            pad_type: PadType::SMD,
            shape: PadShape::Rect {
                width: w,
                height: h,
            },
            position: Vec2 { x, y },
            rotation: 0.0,
            drill: None,
            net: None,
            layers: vec![PcbLayer::FCu],
        }
    }

    fn two_pad_footprint(rotation: f64) -> Footprint {
        Footprint {
            reference: "R1".to_string(),
            value: "10k".to_string(),
            footprint_name: "R_0805".to_string(),
            position: Vec2 { x: 10.0, y: 5.0 },
            rotation,
            front: true,
            pads: vec![pad("1", -1.0, 0.0, 1.0, 1.4), pad("2", 1.0, 0.0, 1.0, 1.4)],
            graphics: Vec::new(),
            model_3d: None,
            properties: Default::default(),
        }
    }

    fn cube_at(id: NodeId, x: f64, nodes: &mut HashMap<NodeId, vcad_ir::Node>) -> NodeId {
        nodes.insert(
            id,
            vcad_ir::Node {
                id,
                name: None,
                op: CsgOp::Cube {
                    size: vcad_ir::Vec3::new(10.0, 10.0, 10.0),
                },
            },
        );
        nodes.insert(
            id + 100,
            vcad_ir::Node {
                id: id + 100,
                name: None,
                op: CsgOp::Translate {
                    child: id,
                    offset: vcad_ir::Vec3::new(x, 0.0, 0.0),
                },
            },
        );
        id + 100
    }

    /// Hull of two separated cubes is the slab spanning them, and it is a
    /// B-rep that a downstream difference actually cuts.
    #[test]
    fn hull_of_solids_and_points() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        let a = cube_at(1, 0.0, &mut nodes);
        let b = cube_at(2, 30.0, &mut nodes);
        let node = |id: NodeId, op: CsgOp| vcad_ir::Node { id, name: None, op };
        nodes.insert(
            10,
            node(
                10,
                CsgOp::Hull {
                    children: vec![a, b],
                    points: Vec::new(),
                },
            ),
        );
        let mut cache = HashMap::new();
        let hull = evaluate_node(10, &nodes, &mut cache).unwrap().unwrap();
        assert!(hull.as_brep().is_some());
        assert!((hull.volume() - 40.0 * 10.0 * 10.0).abs() < 1e-3);

        // Point-cloud form: a tetrahedron (interior point ignored).
        nodes.insert(
            11,
            node(
                11,
                CsgOp::Hull {
                    children: Vec::new(),
                    points: vec![
                        0.0, 0.0, 0.0, 6.0, 0.0, 0.0, 0.0, 6.0, 0.0, 0.0, 0.0, 6.0, 1.0, 1.0, 1.0,
                    ],
                },
            ),
        );
        let tet = evaluate_node(11, &nodes, &mut cache).unwrap().unwrap();
        assert!((tet.volume() - 36.0).abs() < 1e-6);

        // Downstream boolean: cut a 10 mm cube out of the middle of the slab.
        let tool = cube_at(3, 15.0, &mut nodes);
        nodes.insert(
            12,
            node(
                12,
                CsgOp::Difference {
                    left: 10,
                    right: tool,
                },
            ),
        );
        let cut = evaluate_node(12, &nodes, &mut cache).unwrap().unwrap();
        assert!(
            (cut.volume() - 3000.0).abs() < 1.0,
            "difference on a hull should remove the tool, got {}",
            cut.volume()
        );
    }

    /// A left-leaning union chain fuses as a balanced tree with the same
    /// geometry the authored one-at-a-time chain produces.
    #[test]
    fn union_chain_matches_the_folded_chain() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        // Five overlapping cubes along X: ((((a ∪ b) ∪ c) ∪ d) ∪ e).
        let leaves: Vec<NodeId> = (0..5)
            .map(|i| cube_at(i, i as f64 * 7.0, &mut nodes))
            .collect();
        let mut acc = leaves[0];
        for (k, leaf) in leaves.iter().enumerate().skip(1) {
            let id = 500 + k as NodeId;
            nodes.insert(
                id,
                vcad_ir::Node {
                    id,
                    name: None,
                    op: CsgOp::Union {
                        left: acc,
                        right: *leaf,
                    },
                },
            );
            acc = id;
        }
        assert_eq!(collect_union_chain(503, leaves[4], &nodes), leaves);
        let mut cache = HashMap::new();
        let fused = evaluate_node(acc, &nodes, &mut cache).unwrap().unwrap();
        // Same fold by hand.
        let mut manual = Solid::cube(10.0, 10.0, 10.0);
        for i in 1..5 {
            manual =
                manual.union(&Solid::cube(10.0, 10.0, 10.0).translate(i as f64 * 7.0, 0.0, 0.0));
        }
        let expect = 10.0 * 10.0 * (10.0 + 4.0 * 7.0);
        assert!(
            (fused.volume() - expect).abs() < 1e-6 * expect,
            "tree volume {}",
            fused.volume()
        );
        assert!(
            (manual.volume() - expect).abs() < 1e-6 * expect,
            "fold volume {}",
            manual.volume()
        );
        assert_eq!(fused.bounding_box(), manual.bounding_box());
    }

    /// Operands that share a rotation are fused unrotated and rotated once;
    /// the solid is the same one the separately rotated pieces make.
    #[test]
    fn union_chain_hoists_a_shared_rotation() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        let base = cube_at(0, 100.0, &mut nodes); // far away, unrotated
        let a = cube_at(1, 0.0, &mut nodes);
        let b = cube_at(2, 10.0, &mut nodes); // shares a face with `a`
        let rot =
            |id: NodeId, child: NodeId, deg: f64, nodes: &mut HashMap<NodeId, vcad_ir::Node>| {
                nodes.insert(
                    id,
                    vcad_ir::Node {
                        id,
                        name: None,
                        op: CsgOp::Rotate {
                            child,
                            angles: vcad_ir::Vec3::new(0.0, 0.0, deg),
                        },
                    },
                );
                id
            };
        let ra = rot(300, a, 30.0, &mut nodes);
        let rb = rot(301, b, 30.0, &mut nodes);
        let rc = rot(302, base, 75.0, &mut nodes); // a rotation nobody shares
        let groups = group_by_rotation(&[base, ra, rb, rc], &nodes);
        assert_eq!(groups.len(), 3);
        assert!(matches!(&groups[0], UnionOperand::Single(id) if *id == base));
        assert!(
            matches!(&groups[1], UnionOperand::Rotated { children, .. } if children == &vec![a, b])
        );
        assert!(matches!(&groups[2], UnionOperand::Single(id) if *id == rc));

        // ((base ∪ ra) ∪ rb): two face-sharing cubes rotated 30° plus a far cube.
        nodes.insert(
            400,
            vcad_ir::Node {
                id: 400,
                name: None,
                op: CsgOp::Union {
                    left: base,
                    right: ra,
                },
            },
        );
        nodes.insert(
            401,
            vcad_ir::Node {
                id: 401,
                name: None,
                op: CsgOp::Union {
                    left: 400,
                    right: rb,
                },
            },
        );
        let mut cache = HashMap::new();
        let fused = evaluate_node(401, &nodes, &mut cache).unwrap().unwrap();
        let expect = 3.0 * 1000.0;
        assert!(
            (fused.volume() - expect).abs() < 1e-6 * expect,
            "volume {}",
            fused.volume()
        );
        assert_eq!(fused.fidelity(), SolidFidelity::Analytic);
    }

    /// `on_root` fires once per visible root with the landed mesh, and the
    /// scene reports a cache key per part when a cache is configured.
    #[test]
    fn on_root_reports_every_visible_root_in_order() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        let a = cube_at(0, 0.0, &mut nodes);
        let b = cube_at(1, 30.0, &mut nodes);
        let doc = Document {
            roots: vec![
                vcad_ir::SceneEntry {
                    root: a,
                    material: "m".into(),
                    visible: None,
                },
                vcad_ir::SceneEntry {
                    root: b,
                    material: "m".into(),
                    visible: Some(false),
                },
                vcad_ir::SceneEntry {
                    root: a,
                    material: "m".into(),
                    visible: None,
                },
            ],
            nodes,
            ..Default::default()
        };
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = seen.clone();
        let opts = EvalOptions {
            skip_clash_detection: true,
            on_root: Some(Box::new(move |i, total, mesh| {
                sink.borrow_mut().push((i, total, mesh.indices.len()))
            })),
            root_cache: Some(std::rc::Rc::new(crate::cache::MemoryMeshCache::new())),
            ..Default::default()
        };
        let scene = evaluate_document(&doc, &opts).unwrap();
        let seen = seen.borrow();
        assert_eq!(
            seen.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(),
            vec![(0, 2), (1, 2)]
        );
        assert!(seen.iter().all(|s| s.2 > 0));
        assert_eq!(scene.root_keys.len(), 2);
        assert_eq!(
            scene.root_keys[0], scene.root_keys[1],
            "same subgraph, same key"
        );
    }

    /// `on_root_ready` hands over a root's FINAL mesh, at most once per root,
    /// in any order; on a warm cache every root lands through it before the
    /// in-order `on_root` reports the first one.
    #[test]
    fn on_root_ready_lands_final_meshes_out_of_order() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        // Distinct shapes (sizes), each placed: three pre-pass misses.
        let mut roots = Vec::new();
        for (i, size) in [10.0, 14.0, 18.0].into_iter().enumerate() {
            let id = i as NodeId;
            nodes.insert(
                id,
                vcad_ir::Node {
                    id,
                    name: None,
                    op: CsgOp::Cube {
                        size: vcad_ir::Vec3::new(size, size, size),
                    },
                },
            );
            nodes.insert(
                id + 100,
                vcad_ir::Node {
                    id: id + 100,
                    name: None,
                    op: CsgOp::Translate {
                        child: id,
                        offset: vcad_ir::Vec3::new(40.0 * i as f64, 0.0, 0.0),
                    },
                },
            );
            roots.push(vcad_ir::SceneEntry {
                root: id + 100,
                material: "m".into(),
                visible: None,
            });
        }
        let doc = Document {
            roots,
            nodes,
            ..Default::default()
        };
        let cache: std::rc::Rc<dyn crate::cache::RootMeshCache> =
            std::rc::Rc::new(crate::cache::MemoryMeshCache::new());
        type Log = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, usize, Vec<f32>)>>>;
        let run = |log: &Log| {
            let (a, b) = (log.clone(), log.clone());
            let opts = EvalOptions {
                skip_clash_detection: true,
                root_cache: Some(cache.clone()),
                on_root: Some(Box::new(move |i, n, m| {
                    assert_eq!(n, 3);
                    a.borrow_mut().push(("order", i, m.positions.clone()))
                })),
                on_root_ready: Some(Box::new(move |i, n, m| {
                    assert_eq!(n, 3);
                    b.borrow_mut().push(("ready", i, m.positions.clone()))
                })),
                ..Default::default()
            };
            evaluate_document(&doc, &opts).unwrap()
        };
        for warm in [false, true] {
            let log: Log = Default::default();
            let scene = run(&log);
            let log = log.borrow();
            let ready: Vec<_> = log.iter().filter(|e| e.0 == "ready").collect();
            let mut seen = std::collections::HashSet::new();
            for (_, i, positions) in &ready {
                assert!(seen.insert(*i), "root {i} reported ready twice");
                assert_eq!(
                    positions, &scene.parts[*i].mesh.positions,
                    "early mesh != final mesh"
                );
            }
            let order: Vec<usize> = log.iter().filter(|e| e.0 == "order").map(|e| e.1).collect();
            assert_eq!(order, vec![0, 1, 2], "on_root stays in order");
            if warm {
                assert_eq!(ready.len(), 3, "every warm root lands early");
                let first_order = log.iter().position(|e| e.0 == "order").unwrap();
                assert!(log[..first_order].iter().all(|e| e.0 == "ready"));
            }
        }
    }

    /// With a cache, a root under a rigid Translate/Rotate chain is keyed on
    /// the shape beneath it: the same cube placed twice is one miss and one
    /// hit, and each copy still lands where its own placement puts it.
    #[test]
    fn rigid_placement_is_peeled_off_the_cache_key() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        let a = cube_at(0, 0.0, &mut nodes);
        let b = cube_at(1, 30.0, &mut nodes);
        let entry = |root| vcad_ir::SceneEntry {
            root,
            material: "m".into(),
            visible: None,
        };
        let doc = Document {
            roots: vec![entry(a), entry(b)],
            nodes,
            ..Default::default()
        };
        let cache = std::rc::Rc::new(crate::cache::MemoryMeshCache::new());
        let opts = EvalOptions {
            skip_clash_detection: true,
            root_cache: Some(cache.clone()),
            ..Default::default()
        };
        let scene = evaluate_document(&doc, &opts).unwrap();
        let s = cache.stats();
        assert_eq!((s.misses, s.hits), (1, 1), "one shape, two placements");
        let min_x = |m: &EvaluatedMesh| {
            m.positions
                .chunks_exact(3)
                .map(|p| p[0])
                .fold(f32::INFINITY, f32::min)
        };
        assert!(min_x(&scene.parts[0].mesh).abs() < 1e-4);
        assert!((min_x(&scene.parts[1].mesh) - 30.0).abs() < 1e-4);
        // A bundle can't stand in for a placed shape, so neither reports a key.
        assert_eq!(scene.root_keys, vec![None, None]);
    }

    /// End-to-end: an EdgeBlend node evaluates through the IR pipeline
    /// and actually removes material — keyed chamfer→fillet lands between
    /// the pure-chamfer and pure-fillet volumes for the same size.
    #[test]
    fn edge_blend_evaluates_through_ir() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        nodes.insert(
            0,
            vcad_ir::Node {
                id: 0,
                name: None,
                op: CsgOp::Cube {
                    size: vcad_ir::Vec3::new(10.0, 10.0, 10.0),
                },
            },
        );
        nodes.insert(
            1,
            vcad_ir::Node {
                id: 1,
                name: None,
                op: CsgOp::EdgeBlend {
                    child: 0,
                    edges: vcad_ir::EdgeQuery::Near {
                        point: vcad_ir::Vec3::new(0.0, 0.0, 0.0),
                    },
                    profile: vcad_ir::BlendProfile::Keyed {
                        keys: vec![
                            vcad_ir::BlendKey {
                                t: 0.0,
                                size: 2.0,
                                shape: 0.0,
                            },
                            vcad_ir::BlendKey {
                                t: 1.0,
                                size: 2.0,
                                shape: 1.0,
                            },
                        ],
                    },
                },
            },
        );
        let mut cache = HashMap::new();
        let solid = evaluate_node(1, &nodes, &mut cache)
            .expect("eval ok")
            .expect("solid produced");
        let vol = solid.volume();
        let pi = std::f64::consts::PI;
        let (s, l) = (2.0, 10.0);
        let v_chamfer = l * l * l - s * s / 2.0 * l;
        let v_fillet = l * l * l - (1.0 - pi / 4.0) * s * s * l;
        assert!(
            vol > v_chamfer && vol < v_fillet,
            "loft volume {vol} not in ({v_chamfer}, {v_fillet})"
        );
    }

    /// M2 topological-naming regression: a fillet referencing the edge by
    /// persistent face names (`n0:top` / `n0:right`) stays on the intended
    /// edge when the parent box's dimension changes — the classic
    /// FreeCAD-style breakage this scheme exists to prevent.
    #[test]
    fn named_edge_blend_survives_box_resize() {
        let build = |sx: f64| {
            let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
            nodes.insert(
                0,
                vcad_ir::Node {
                    id: 0,
                    name: None,
                    op: CsgOp::Cube {
                        size: vcad_ir::Vec3::new(sx, 10.0, 10.0),
                    },
                },
            );
            nodes.insert(
                1,
                vcad_ir::Node {
                    id: 1,
                    name: None,
                    op: CsgOp::EdgeBlend {
                        child: 0,
                        edges: vcad_ir::EdgeQuery::Named {
                            face_a: "n0:top".to_string(),
                            face_b: "n0:right".to_string(),
                            hint: None,
                        },
                        profile: vcad_ir::BlendProfile::Constant {
                            size: 2.0,
                            shape: 1.0,
                        },
                    },
                },
            );
            let mut cache = HashMap::new();
            evaluate_node(1, &nodes, &mut cache)
                .expect("eval ok")
                .expect("solid produced")
        };

        for sx in [10.0, 14.0] {
            let solid = build(sx);
            // Filleting one edge of an sx×10×10 box with r=2 removes
            // (4 − π)·r²/4 · 10 of material — from the intended edge.
            let expected = sx * 10.0 * 10.0 - (1.0 - std::f64::consts::PI / 4.0) * 4.0 * 10.0;
            let vol = solid.volume();
            assert!(
                (vol - expected).abs() < 0.5,
                "volume {vol} != expected {expected} at sx={sx}"
            );
            // The blend landed on the x = sx / z = 10 edge: no vertex
            // remains on that corner line, the opposite edge stays sharp.
            let brep = solid.as_brep().expect("brep result");
            let on_target = brep
                .topology
                .vertices
                .iter()
                .filter(|(_, v)| (v.point.x - sx).abs() < 1e-9 && (v.point.z - 10.0).abs() < 1e-9)
                .count();
            assert_eq!(on_target, 0, "blend must remove the named edge at sx={sx}");
            let on_opposite = brep
                .topology
                .vertices
                .iter()
                .filter(|(_, v)| v.point.x.abs() < 1e-9 && (v.point.z - 10.0).abs() < 1e-9)
                .count();
            assert!(on_opposite >= 2, "opposite edge must stay sharp at sx={sx}");
        }
    }

    /// Fail-closed at the IR level: a Named reference that cannot resolve
    /// is an EvalError, never a silently rebound blend.
    #[test]
    fn named_edge_blend_fails_closed_on_lost_reference() {
        let mut nodes: HashMap<NodeId, vcad_ir::Node> = HashMap::new();
        nodes.insert(
            0,
            vcad_ir::Node {
                id: 0,
                name: None,
                op: CsgOp::Cube {
                    size: vcad_ir::Vec3::new(10.0, 10.0, 10.0),
                },
            },
        );
        nodes.insert(
            1,
            vcad_ir::Node {
                id: 1,
                name: None,
                op: CsgOp::EdgeBlend {
                    child: 0,
                    edges: vcad_ir::EdgeQuery::Named {
                        face_a: "n0:top".to_string(),
                        face_b: "n0:no_such_face".to_string(),
                        hint: None,
                    },
                    profile: vcad_ir::BlendProfile::Constant {
                        size: 2.0,
                        shape: 1.0,
                    },
                },
            },
        );
        let mut cache = HashMap::new();
        let err = evaluate_node(1, &nodes, &mut cache).expect_err("must fail closed");
        assert!(matches!(err, EvalError::NamedEdge { .. }), "got {err:?}");
    }

    #[test]
    fn component_bbox_unrotated() {
        let (min_x, min_y, max_x, max_y) =
            footprint_component_world_bbox(&two_pad_footprint(0.0)).unwrap();
        assert!((max_x - min_x - 3.0).abs() < 1e-9);
        assert!((max_y - min_y - 1.4).abs() < 1e-9);
        assert!(((min_x + max_x) / 2.0 - 10.0).abs() < 1e-9);
        assert!(((min_y + max_y) / 2.0 - 5.0).abs() < 1e-9);
    }

    #[test]
    fn component_bbox_rotated_90_swaps_extents() {
        let (min_x, min_y, max_x, max_y) =
            footprint_component_world_bbox(&two_pad_footprint(90.0)).unwrap();
        // 90° rotation swaps width/height of the local pad-extent AABB.
        assert!((max_x - min_x - 1.4).abs() < 1e-9);
        assert!((max_y - min_y - 3.0).abs() < 1e-9);
        assert!(((min_x + max_x) / 2.0 - 10.0).abs() < 1e-9);
        assert!(((min_y + max_y) / 2.0 - 5.0).abs() < 1e-9);
    }

    #[test]
    fn component_bbox_no_pads_is_none() {
        let mut fp = two_pad_footprint(0.0);
        fp.pads.clear();
        assert!(footprint_component_world_bbox(&fp).is_none());
    }

    // ── Copper mesh winding (divergence-theorem signed volume) ──
    // A closed mesh wound outward has positive signed volume. The old
    // trace_to_mesh emitted inside-out boxes on FCu, which backface-culled
    // to a broken "dashed" look in the GLB preview.

    fn signed_volume(mesh: &RawMesh) -> f64 {
        let (verts, tris) = mesh;
        tris.iter()
            .map(|t| {
                let a = verts[t[0] as usize];
                let b = verts[t[1] as usize];
                let c = verts[t[2] as usize];
                (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0
            })
            .sum()
    }

    fn bare_pcb() -> Pcb {
        use vcad_ir::ecad::*;
        Pcb {
            outline: BoardOutline {
                vertices: vec![
                    Vec2 { x: 0.0, y: 0.0 },
                    Vec2 { x: 50.0, y: 0.0 },
                    Vec2 { x: 50.0, y: 50.0 },
                    Vec2 { x: 0.0, y: 50.0 },
                ],
                cutouts: vec![],
                thickness: 1.6,
            },
            stackup: LayerStackup { layers: vec![] },
            nets: vec![],
            rules: DesignRules {
                allow_stacked_microvias: false,
                inferred_floors: Vec::new(),
                rule_areas: Vec::new(),
                min_microvia_drill: 0.1,
                min_microvia_diameter: 0.2,
                default_rules: NetClassRules {
                    neck_width: None,
                    neck_length: None,
                    name: "Default".into(),
                    trace_width: 0.25,
                    clearance: 0.2,
                    via_diameter: 0.8,
                    via_drill: 0.4,
                    diff_pair_gap: None,
                    diff_pair_width: None,
                    target_impedance: None,
                    target_diff_impedance: None,
                },
                class_rules: vec![],
                net_class_assignments: Default::default(),
                edge_clearance: 0.5,
                hole_to_hole: 0.5,
                min_annular_ring: 0.15,
                min_drill: 0.2,
            },
            footprints: vec![],
            traces: vec![],
            trace_arcs: vec![],
            vias: vec![],
            zones: vec![],
            keepouts: vec![],
            net_ties: vec![],
        }
    }

    #[test]
    fn trace_mesh_winds_outward_on_both_sides() {
        let pcb = bare_pcb();
        for layer in [PcbLayer::FCu, PcbLayer::BCu] {
            let trace = Trace {
                net: "N1".into(),
                start: Vec2 { x: 5.0, y: 5.0 },
                end: Vec2 { x: 25.0, y: 5.0 },
                width: 0.5,
                layer,
                source: None,
            };
            let mesh = trace_to_mesh(&trace, &pcb);
            let vol = signed_volume(&mesh);
            // Box: 20 × 0.5 × 0.035 = 0.35 mm³ plus two round caps.
            assert!(
                vol > 0.3,
                "{layer:?} trace mesh should wind outward, signed volume {vol}"
            );
        }
    }

    #[test]
    fn trace_arc_mesh_is_continuous_and_outward() {
        let pcb = bare_pcb();
        let arc = TraceArc {
            center: Vec2 { x: 25.0, y: 25.0 },
            radius: 10.0,
            start_angle: 0.0,
            end_angle: 180.0,
            width: 0.5,
            layer: PcbLayer::FCu,
            net: "N1".into(),
        };
        let mesh = trace_arc_to_mesh(&arc, &pcb);
        assert!(!mesh.0.is_empty());
        // Half annulus: π·((10.25)² − (9.75)²)·0.035 ≈ 0.55 mm³ + caps.
        let vol = signed_volume(&mesh);
        assert!(
            (vol - 0.55).abs() < 0.1,
            "arc trace signed volume {vol} should be ≈ swept copper volume"
        );
        // Reversed angle order must yield the same copper, not an
        // inside-out ribbon.
        let rev = TraceArc {
            start_angle: 180.0,
            end_angle: 0.0,
            ..arc
        };
        let vol_rev = signed_volume(&trace_arc_to_mesh(&rev, &pcb));
        assert!((vol - vol_rev).abs() < 1e-9);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn mesh_import_warns_on_implausible_size() {
        // A 485 mm torso STL authored in mm, read as metres: 485 m.
        let torso = [
            stl_io::Vector::new([0.0, 0.0, 0.0]),
            stl_io::Vector::new([200.0, 150.0, 485.0]),
        ];
        let w = mesh_import_scale_warning("torso.stl", &torso, [1000.0; 3])
            .expect("485 m import must warn");
        assert!(w.contains("torso.stl") && w.contains("over 10 m"), "{w}");
        assert!(
            w.contains("raw STL bbox 200.0000 x 150.0000 x 485.0000"),
            "{w}"
        );
        assert!(w.contains("applied scale 1000 1000 1000"), "{w}");

        // Same file with :units "mm" (scale 0.001 x 1000 = 1): silent.
        assert!(mesh_import_scale_warning("torso.stl", &torso, [1.0; 3]).is_none());

        // A metre STL (Unitree link, 0.3 m) at the default: silent.
        let link = [
            stl_io::Vector::new([-0.05, -0.05, 0.0]),
            stl_io::Vector::new([0.05, 0.05, 0.3]),
        ];
        assert!(mesh_import_scale_warning("link.stl", &link, [1000.0; 3]).is_none());

        // That metre STL wrongly marked mm: 0.3 mm — too small, warns.
        let w = mesh_import_scale_warning("link.stl", &link, [1.0; 3]).unwrap();
        assert!(w.contains("under 1 mm"), "{w}");

        assert!(mesh_import_scale_warning("empty.stl", &[], [1000.0; 3]).is_none());
    }

    /// Fuzz finding F1 (docs/qa/fuzz-2026-11-12.md): a 1e300 mm sphere overflowed
    /// the f32 vertex buffer and was reported as a successful part with
    /// infinite coordinates. It must be a per-root failure.
    #[test]
    fn overflowing_primitive_is_a_failure_not_inf_geometry() {
        let doc: Document = serde_json::from_str(
            r#"{"version":"0.1","nodes":{"1":{"id":1,"name":null,"op":{"type":"Sphere","radius":1e300,"segments":32}}},
               "materials":{},"part_materials":{},"roots":[{"root":1,"material":"default"}]}"#,
        )
        .unwrap();
        let scene = crate::evaluate_document(&doc, &crate::EvalOptions::default()).unwrap();
        assert_eq!(scene.failures.len(), 1, "expected a failure");
        assert!(scene
            .parts
            .iter()
            .all(|p| p.mesh.positions.iter().all(|v| v.is_finite())));
    }

    /// Fuzz finding F7: a circular pattern with count 4294967295 (a wrapped
    /// -1 / saturated 1e300) hung evaluation. It must fail fast.
    #[test]
    fn huge_pattern_count_fails_fast() {
        let doc: Document = serde_json::from_str(
            r#"{"version":"0.1","nodes":{
                "1":{"id":1,"name":null,"op":{"type":"Cube","size":{"x":1,"y":1,"z":1}}},
                "2":{"id":2,"name":null,"op":{"type":"CircularPattern","child":1,"axis_origin":{"x":0,"y":0,"z":0},"axis_dir":{"x":0,"y":0,"z":1},"count":4294967295,"angle_deg":360}}},
              "materials":{},"part_materials":{},"roots":[{"root":2,"material":"default"}]}"#,
        )
        .unwrap();
        let t = std::time::Instant::now();
        let scene = crate::evaluate_document(&doc, &crate::EvalOptions::default()).unwrap();
        assert_eq!(scene.failures.len(), 1);
        assert!(
            scene.failures[0].error.contains("pattern count"),
            "{}",
            scene.failures[0].error
        );
        assert!(t.elapsed().as_secs() < 5);
    }

    /// `CsgOp::Rotate` means one thing whatever sits under it. A BRep cube
    /// and an `ImportedMesh` of the same box, under the same oblique
    /// three-axis Rotate, must land on the same vertices: R = Rx·Ry·Rz
    /// (`rotation_transform`). The mesh path used to apply Rz·Ry·Rx.
    #[test]
    fn rotate_means_the_same_over_brep_and_imported_mesh() {
        let (sx, sy, sz) = (10.0, 20.0, 30.0);
        let angles = vcad_ir::Vec3::new(30.0, 45.0, 60.0);
        let corners: Vec<[f64; 3]> = (0..8)
            .map(|i| {
                [
                    if i & 1 != 0 { sx } else { 0.0 },
                    if i & 2 != 0 { sy } else { 0.0 },
                    if i & 4 != 0 { sz } else { 0.0 },
                ]
            })
            .collect();
        // Twelve outward triangles over the eight corners (bit0=x, bit1=y, bit2=z).
        let indices: Vec<u32> = vec![
            0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4,
            6, 1, 3, 5, 3, 7, 5,
        ];
        let mut nodes = HashMap::new();
        let node = |id: NodeId, op: CsgOp| vcad_ir::Node { id, name: None, op };
        nodes.insert(
            1,
            node(
                1,
                CsgOp::Cube {
                    size: vcad_ir::Vec3::new(sx, sy, sz),
                },
            ),
        );
        nodes.insert(2, node(2, CsgOp::Rotate { child: 1, angles }));
        nodes.insert(
            3,
            node(
                3,
                CsgOp::ImportedMesh {
                    positions: corners.iter().flatten().copied().collect(),
                    indices,
                    normals: None,
                    source: None,
                },
            ),
        );
        nodes.insert(4, node(4, CsgOp::Rotate { child: 3, angles }));
        let entry = |root| vcad_ir::SceneEntry {
            root,
            material: "m".into(),
            visible: None,
        };
        let doc = Document {
            roots: vec![entry(2), entry(4)],
            nodes,
            ..Default::default()
        };
        let opts = EvalOptions {
            skip_clash_detection: true,
            ..Default::default()
        };
        let scene = evaluate_document(&doc, &opts).unwrap();
        assert_eq!(scene.parts.len(), 2);

        let bbox = |m: &EvaluatedMesh| {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for p in m.positions.chunks_exact(3) {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k] as f64);
                    hi[k] = hi[k].max(p[k] as f64);
                }
            }
            (lo, hi)
        };
        let t = rotation_transform(&angles);
        let mut want_lo = [f64::INFINITY; 3];
        let mut want_hi = [f64::NEG_INFINITY; 3];
        for c in &corners {
            let q = t.apply_point(&vcad_kernel_math::Point3::new(c[0], c[1], c[2]));
            for (k, v) in [q.x, q.y, q.z].into_iter().enumerate() {
                want_lo[k] = want_lo[k].min(v);
                want_hi[k] = want_hi[k].max(v);
            }
        }
        for (label, part) in [("brep", &scene.parts[0]), ("mesh", &scene.parts[1])] {
            let (lo, hi) = bbox(&part.mesh);
            for k in 0..3 {
                assert!(
                    (lo[k] - want_lo[k]).abs() < 1e-3 && (hi[k] - want_hi[k]).abs() < 1e-3,
                    "{label} bbox {lo:?}..{hi:?} != Rx·Ry·Rz {want_lo:?}..{want_hi:?}"
                );
            }
        }
    }

    /// Regression for #1043: nested transforms over an imported mesh compose
    /// outer ∘ inner, same as over a BRep solid. The mesh path used to keep
    /// one translate/rotate/scale slot each (the innermost of each kind won)
    /// and always apply S, R, T — reordering the chain and dropping the outer
    /// translate here.
    #[test]
    fn nested_transforms_over_imported_mesh_compose_in_order() {
        // translate(100,0,0) ∘ rotate(0,0,90) ∘ translate(10,0,0) ∘ scale(2,1,1)
        // on the unit cube: x∈[0,2] → [10,12] → (x,y)↦(-y,x) → +100 in x.
        let want_lo = [99.0, 10.0, 0.0];
        let want_hi = [100.0, 12.0, 1.0];

        let corners: Vec<[f64; 3]> = (0..8)
            .map(|i| [(i & 1) as f64, ((i >> 1) & 1) as f64, ((i >> 2) & 1) as f64])
            .collect();
        let indices: Vec<u32> = vec![
            0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4,
            6, 1, 3, 5, 3, 7, 5,
        ];
        let mut nodes = HashMap::new();
        let mut add = |id: NodeId, op: CsgOp| {
            nodes.insert(id, vcad_ir::Node { id, name: None, op });
        };
        // Same chain over a BRep cube (ids 1..=5) and an imported mesh (11..=15).
        add(
            1,
            CsgOp::Cube {
                size: vcad_ir::Vec3::new(1.0, 1.0, 1.0),
            },
        );
        add(
            11,
            CsgOp::ImportedMesh {
                positions: corners.iter().flatten().copied().collect(),
                indices,
                normals: None,
                source: None,
            },
        );
        for base in [0, 10] {
            add(
                base + 2,
                CsgOp::Scale {
                    child: base + 1,
                    factor: vcad_ir::Vec3::new(2.0, 1.0, 1.0),
                },
            );
            add(
                base + 3,
                CsgOp::Translate {
                    child: base + 2,
                    offset: vcad_ir::Vec3::new(10.0, 0.0, 0.0),
                },
            );
            add(
                base + 4,
                CsgOp::Rotate {
                    child: base + 3,
                    angles: vcad_ir::Vec3::new(0.0, 0.0, 90.0),
                },
            );
            add(
                base + 5,
                CsgOp::Translate {
                    child: base + 4,
                    offset: vcad_ir::Vec3::new(100.0, 0.0, 0.0),
                },
            );
        }
        let entry = |root| vcad_ir::SceneEntry {
            root,
            material: "m".into(),
            visible: None,
        };
        let doc = Document {
            roots: vec![entry(5), entry(15)],
            nodes,
            ..Default::default()
        };
        let opts = EvalOptions {
            skip_clash_detection: true,
            ..Default::default()
        };
        let scene = evaluate_document(&doc, &opts).unwrap();
        assert_eq!(scene.parts.len(), 2);

        for (label, part) in [("brep", &scene.parts[0]), ("mesh", &scene.parts[1])] {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for p in part.mesh.positions.as_chunks::<3>().0 {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k] as f64);
                    hi[k] = hi[k].max(p[k] as f64);
                }
            }
            for k in 0..3 {
                assert!(
                    (lo[k] - want_lo[k]).abs() < 1e-3 && (hi[k] - want_hi[k]).abs() < 1e-3,
                    "{label} bbox {lo:?}..{hi:?} != {want_lo:?}..{want_hi:?}"
                );
            }
        }

        // Per-vertex: corner (x,y,z) ↦ (100 - y, 10 + 2x, z).
        let mesh = &scene.parts[1].mesh;
        for (c, p) in corners.iter().zip(mesh.positions.as_chunks::<3>().0) {
            let want = [100.0 - c[1], 10.0 + 2.0 * c[0], c[2]];
            for k in 0..3 {
                assert!(
                    (p[k] as f64 - want[k]).abs() < 1e-4,
                    "corner {c:?} -> {p:?}, want {want:?}"
                );
            }
        }
    }
}
