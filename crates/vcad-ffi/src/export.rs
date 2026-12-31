//! File ▸ Export (STL / STEP / GLB) and File ▸ Render Photoreal… for the
//! native app.
//!
//! The exports mirror `vcad export`: STL is every root plus every posed
//! assembly instance merged into one soup; GLB keeps one named mesh per root
//! and instance; STEP serializes the analytic B-rep of each root and refuses
//! mesh-only roots by name (exactly the CLI's policy, so a "STEP" never
//! silently arrives as triangles of a mesh import).
//!
//! The photoreal render is `vcad render --photoreal`'s renderer, linked in
//! rather than shelled out to: GPU tracer first, CPU reference integrator
//! when no adapter is available. GPU renders report progress per sample
//! batch and can be cancelled between batches.

use std::collections::HashSet;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr;

use vcad_eval::closed::{self, OpenPart};
use vcad_eval::{EvalOptions, EvaluatedMesh};
use vcad_ir::Document;
use vcad_kernel::Solid;
use vcad_kernel_export::{build_glb, build_stl, GlbMeshSpec, GlbSpec, StlMeshSpec, StlSpec};

use crate::err;

/// Binary STL.
pub const VCAD_EXPORT_STL: u32 = 0;
/// AP214 STEP (analytic B-rep).
pub const VCAD_EXPORT_STEP: u32 = 1;
/// Binary glTF.
pub const VCAD_EXPORT_GLB: u32 = 2;
/// Added to a format: write a part whose surface isn't closed as well.
pub const VCAD_EXPORT_ALLOW_OPEN: u32 = 0x100;
/// Result of `vcad_export_document`: refused because of an open surface.
pub const VCAD_EXPORT_OPEN: i32 = -2;

unsafe fn utf8<'a>(p: *const u8, len: usize, what: &str) -> Result<&'a str, String> {
    if p.is_null() {
        return Err(format!("{what} is null"));
    }
    std::str::from_utf8(std::slice::from_raw_parts(p, len))
        .map_err(|_| format!("{what} is not UTF-8"))
}

/// Parse a document and resolve relative mesh paths against `base_dir`.
pub(crate) fn load_document(json: &str, base_dir: Option<&str>) -> Result<Document, String> {
    let mut doc = Document::from_json(json).map_err(|e| format!("parse: {e}"))?;
    if let Some(dir) = base_dir.filter(|d| !d.is_empty()) {
        vcad_eval::resolve_mesh_paths(&mut doc, Path::new(dir));
    }
    Ok(doc)
}

/// Every root and every posed instance as `(name, mesh)`, in document order.
pub(crate) fn named_meshes(doc: &Document) -> Result<Vec<(String, EvaluatedMesh)>, String> {
    let opts = EvalOptions {
        skip_clash_detection: true,
        mesh_segments: 0,
        ..Default::default()
    };
    let scene = vcad_eval::checked::evaluate_document_with_sheet_metal(doc, &opts)
        .map_err(|e| format!("evaluate: {e}"))?;
    vcad_eval::checked::refuse_uneven_scale(doc, &scene)?;
    let placed = vcad_eval::placed_instance_meshes(doc, &scene);
    // In an assembly the instances replace their part definitions' roots
    // (what the viewport and clearance draw). Exporting both left a second,
    // unposed copy of every link piled at the origin — a URDF import lists
    // each link's def root as a scene root too.
    let def_roots = if placed.is_empty() {
        HashSet::new()
    } else {
        assembly_def_roots(doc)
    };
    let roots = vcad_receipt_verify::bodies::part_roots(doc, &scene);
    let mut out: Vec<(String, EvaluatedMesh)> = scene
        .parts
        .into_iter()
        .enumerate()
        .filter(|(i, _)| {
            roots
                .get(*i)
                .copied()
                .flatten()
                .is_none_or(|r| !def_roots.contains(&r))
        })
        .map(|(i, part)| {
            let name = doc
                .roots
                .get(i)
                .and_then(|r| doc.nodes.get(&r.root))
                .and_then(|n| n.name.clone())
                .unwrap_or_else(|| format!("part_{}", i + 1));
            (name, part.mesh)
        })
        .collect();
    out.extend(placed);
    out.retain(|(_, m)| !m.positions.is_empty() && !m.indices.is_empty());
    if out.is_empty() {
        return Err("document has no geometry to export".into());
    }
    Ok(out)
}

/// Binary STL bytes of the whole document.
pub fn export_stl(doc: &Document, name: &str) -> Result<(Vec<u8>, usize), String> {
    Ok(export_stl_checked(doc, name)?.0)
}

type Export = (Vec<u8>, usize);

/// [`export_stl`] and the parts whose surface isn't closed.
fn export_stl_checked(doc: &Document, name: &str) -> Result<(Export, Vec<OpenPart>), String> {
    let meshes = named_meshes(doc)?;
    let open = meshes
        .iter()
        .filter_map(|(name, m)| closed::open_part(name, &m.positions, &m.indices))
        .collect();
    let (mut f, mut u, mut specs) = (Vec::new(), Vec::new(), Vec::new());
    for (_, m) in &meshes {
        specs.push(StlMeshSpec {
            positions: [f.len(), m.positions.len()],
            indices: [u.len(), m.indices.len()],
        });
        f.extend_from_slice(&m.positions);
        u.extend_from_slice(&m.indices);
    }
    let spec = StlSpec {
        name: format!("vcad {name}"),
        meshes: specs,
    };
    let bytes = build_stl(&spec, &f, &u).map_err(|e| format!("STL: {e}"))?;
    Ok(((bytes, meshes.len()), open))
}

/// Binary glTF bytes, one named mesh per root / instance.
pub fn export_glb(doc: &Document, name: &str) -> Result<(Vec<u8>, usize), String> {
    let meshes = named_meshes(doc)?;
    let (mut f, mut u, mut specs) = (Vec::new(), Vec::new(), Vec::new());
    for (mesh_name, m) in &meshes {
        let pos = [f.len(), m.positions.len()];
        f.extend_from_slice(&m.positions);
        let normals = m.normals.as_ref().map(|n| {
            let span = [f.len(), n.len()];
            f.extend_from_slice(n);
            span
        });
        let idx = [u.len(), m.indices.len()];
        u.extend_from_slice(&m.indices);
        specs.push(GlbMeshSpec {
            name: mesh_name.clone(),
            positions: pos,
            indices: idx,
            normals,
            color: [0.71, 0.71, 0.75],
            metallic: 0.1,
            roughness: 0.7,
            emissive: None,
            emissive_strength: None,
            clearcoat: None,
            clearcoat_roughness: None,
            alpha: None,
            transform: None,
            mesh_key: None,
        });
    }
    let count = specs.len();
    let spec = GlbSpec {
        name: name.to_string(),
        meshes: specs,
        animation: None,
        scene_extras: None,
    };
    let bytes = build_glb(&spec, &f, &u).map_err(|e| format!("GLB: {e}"))?;
    Ok((bytes, count))
}

/// Root nodes of part definitions that at least one instance places.
fn assembly_def_roots(doc: &Document) -> HashSet<vcad_ir::NodeId> {
    let (Some(defs), Some(instances)) = (&doc.part_defs, &doc.instances) else {
        return HashSet::new();
    };
    instances
        .iter()
        .filter_map(|i| defs.get(&i.part_def_id).map(|d| d.root))
        .collect()
}

/// An assembly's bodies as STEP roots: every instance posed by forward
/// kinematics (named by instance), then the free roots. `None` for a plain
/// part document, which exports its roots as before.
fn assembly_step_roots(doc: &Document) -> Result<Option<Vec<vcad_eval::RootSolid>>, String> {
    if doc.instances.as_ref().is_none_or(|i| i.is_empty()) {
        return Ok(None);
    }
    let scene = vcad_receipt_verify::bodies::evaluate(doc)?;
    vcad_eval::checked::refuse_uneven_scale(doc, &scene)?;
    Ok(Some(
        vcad_receipt_verify::bodies::keyed_bodies(doc, &scene)
            .into_iter()
            .enumerate()
            .map(|(i, b)| vcad_eval::RootSolid {
                node_id: i as u64,
                empty: b
                    .solid
                    .as_ref()
                    .filter(|s| vcad_eval::empty_root::has_no_geometry(s))
                    .map(|_| format!("{}'{}'", vcad_eval::empty_root::EMPTY_RESULT, b.name)),
                name: Some(b.name),
                solid: b.solid,
            })
            .collect(),
    ))
}

/// AP214 STEP bytes. Refuses mesh-only roots by name. An assembly exports
/// its posed instances, not the unplaced part definitions.
pub fn export_step(doc: &Document) -> Result<(Vec<u8>, usize), String> {
    let roots = match assembly_step_roots(doc)? {
        Some(r) => r,
        None => vcad_eval::checked::evaluate_root_solids_with_sheet_metal(doc)
            .map_err(|e| format!("evaluate: {e}"))?,
    };
    if roots.is_empty() {
        return Err("document has no geometry to export".into());
    }
    vcad_eval::empty_root::refuse_empty_roots(&roots)?;
    let mesh_only: Vec<String> = roots
        .iter()
        .filter(|r| !r.solid.as_ref().is_some_and(Solid::can_export_step))
        .map(|r| {
            r.name
                .clone()
                .unwrap_or_else(|| format!("node {}", r.node_id))
        })
        .collect();
    if !mesh_only.is_empty() {
        return Err(format!(
            "STEP needs B-rep geometry, but {} of {} part(s) are mesh-only or empty: {}. \
             Export those as STL or GLB instead.",
            mesh_only.len(),
            roots.len(),
            mesh_only.join(", ")
        ));
    }
    // A root's material colour rides along as a STEP STYLED_ITEM, so a
    // coloured import (or a part the user coloured) exports coloured.
    let color_of = |node: vcad_ir::NodeId| -> Option<[f64; 3]> {
        let entry = doc.roots.iter().find(|e| e.root == node)?;
        doc.materials.get(&entry.material).map(|m| m.color)
    };
    let named: Vec<(&Solid, String, Option<[f64; 3]>)> = roots
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let name = r.name.clone().unwrap_or_else(|| format!("part_{}", i + 1));
            r.solid.as_ref().map(|s| (s, name, color_of(r.node_id)))
        })
        .collect();
    let refs: Vec<(&Solid, &str, Option<[f64; 3]>)> =
        named.iter().map(|(s, n, c)| (*s, n.as_str(), *c)).collect();
    let bytes = Solid::solids_to_step_buffer_styled(&refs).map_err(|e| format!("STEP: {e}"))?;
    Ok((bytes, named.len()))
}

/// What became of an export.
enum Written {
    /// Written, with this many parts.
    Parts(usize),
    /// Refused: the surface isn't closed.
    Open(String),
}

/// Export a document to `out_path` as `format` (`VCAD_EXPORT_*`).
///
/// `base_dir` (nullable) resolves relative mesh-import paths, as in
/// `vcad_scene_from_json_in`. On success returns the number of parts written
/// (≥ 1); on failure returns -1 with `vcad_last_error` set, or
/// `VCAD_EXPORT_OPEN` if an STL or STEP would hold a part whose surface isn't
/// closed; the same call with `VCAD_EXPORT_ALLOW_OPEN` writes it. The file is
/// written atomically (temp file + rename) so a failed export never leaves a
/// truncated file behind.
#[no_mangle]
pub extern "C" fn vcad_export_document(
    json: *const u8,
    json_len: usize,
    base_dir: *const u8,
    base_dir_len: usize,
    out_path: *const u8,
    out_path_len: usize,
    format: u32,
) -> i32 {
    err::clear_error();
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Written, String> {
        let text = unsafe { utf8(json, json_len, "document") }?;
        let dir = if base_dir.is_null() || base_dir_len == 0 {
            None
        } else {
            Some(unsafe { utf8(base_dir, base_dir_len, "base_dir") }?)
        };
        let out = Path::new(unsafe { utf8(out_path, out_path_len, "out_path") }?);
        let doc = load_document(text, dir)?;
        let stem = out.file_stem().and_then(|s| s.to_str()).unwrap_or("vcad");
        let allow_open = format & VCAD_EXPORT_ALLOW_OPEN != 0;
        let ((bytes, count), open) = match format & !VCAD_EXPORT_ALLOW_OPEN {
            VCAD_EXPORT_STL => export_stl_checked(&doc, stem)?,
            VCAD_EXPORT_STEP => {
                let step = export_step(&doc)?;
                let open = closed::open_step_parts(&step.0)?;
                (step, open)
            }
            VCAD_EXPORT_GLB => (export_glb(&doc, stem)?, Vec::new()),
            other => return Err(format!("unknown export format {other}")),
        };
        if !allow_open {
            if let Err(e) = closed::refuse_open(&open) {
                return Ok(Written::Open(e));
            }
        }
        write_atomic(out, &bytes)?;
        Ok(Written::Parts(count))
    }));
    match result {
        Ok(Ok(Written::Parts(n))) => n.min(i32::MAX as usize) as i32,
        Ok(Ok(Written::Open(e))) => {
            err::set_error(e);
            VCAD_EXPORT_OPEN
        }
        Ok(Err(e)) => {
            err::set_error(e);
            -1
        }
        Err(_) => {
            err::set_error("export panicked");
            -1
        }
    }
}

pub(crate) fn write_atomic(out: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = out.with_extension(format!(
        "{}.partial",
        out.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, out).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("write {}: {e}", out.display())
    })
}

// MARK: photoreal

/// Progress callback: `(ctx, samples_done, samples_total)`. Return 0 to keep
/// going, non-zero to cancel. Called from the rendering thread.
pub type VcadRenderProgress = Option<extern "C" fn(*mut c_void, u32, u32) -> u8>;

/// Owned encoded bytes (a PNG). Read with `vcad_bytes_view`, free with
/// `vcad_bytes_free`.
pub struct VcadBytes {
    data: Vec<u8>,
}

/// Borrowed view of a [`VcadBytes`].
#[repr(C)]
pub struct VcadBytesView {
    /// First byte (null when empty).
    pub data: *const u8,
    /// Byte count.
    pub len: usize,
}

/// View the bytes. Valid until `vcad_bytes_free`.
#[no_mangle]
pub extern "C" fn vcad_bytes_view(bytes: *const VcadBytes) -> VcadBytesView {
    match unsafe { bytes.as_ref() } {
        Some(b) => VcadBytesView {
            data: b.data.as_ptr(),
            len: b.data.len(),
        },
        None => VcadBytesView {
            data: ptr::null(),
            len: 0,
        },
    }
}

/// Free bytes returned by this library. Null is a no-op.
#[no_mangle]
pub extern "C" fn vcad_bytes_free(bytes: *mut VcadBytes) {
    if !bytes.is_null() {
        drop(unsafe { Box::from_raw(bytes) });
    }
}

/// Photoreal render parameters.
#[repr(C)]
pub struct VcadPhotorealParams {
    /// Image width, pixels (1..=16384).
    pub width: u32,
    /// Image height, pixels (1..=16384).
    pub height: u32,
    /// Samples per pixel (≥ 1).
    pub samples: u32,
    /// Camera azimuth, degrees CCW from +X (kernel Z-up frame).
    pub azimuth_deg: f64,
    /// Camera elevation above the XY plane, degrees.
    pub elevation_deg: f64,
    /// Non-zero: skip the GPU and trace on the CPU reference integrator.
    pub force_cpu: u8,
}

/// Render a document photoreal (the `vcad render --photoreal` renderer) to a
/// PNG. Blocking: call it off the main thread. Returns null with
/// `vcad_last_error` set on failure; a cancelled render reports "cancelled".
#[no_mangle]
pub extern "C" fn vcad_render_photoreal_png(
    json: *const u8,
    json_len: usize,
    base_dir: *const u8,
    base_dir_len: usize,
    params: *const VcadPhotorealParams,
    progress: VcadRenderProgress,
    ctx: *mut c_void,
) -> *mut VcadBytes {
    err::clear_error();
    let ctx_addr = ctx as usize;
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<u8>, String> {
        let p = unsafe { params.as_ref() }.ok_or("params is null")?;
        let text = unsafe { utf8(json, json_len, "document") }?;
        let dir = if base_dir.is_null() || base_dir_len == 0 {
            None
        } else {
            Some(unsafe { utf8(base_dir, base_dir_len, "base_dir") }?)
        };
        // Resolve mesh paths up front: the renderer takes raw JSON.
        let doc = load_document(text, dir)?;
        let raw = doc.to_json().map_err(|e| format!("serialize: {e}"))?;
        let mut report = |done: u32, total: u32| -> bool {
            match progress {
                Some(cb) => cb(ctx_addr as *mut c_void, done, total) == 0,
                None => true,
            }
        };
        render_png(&raw, p, &mut report)
    }));
    match result {
        Ok(Ok(data)) => Box::into_raw(Box::new(VcadBytes { data })),
        Ok(Err(e)) => {
            err::set_error(e);
            ptr::null_mut()
        }
        Err(_) => {
            err::set_error("render panicked");
            ptr::null_mut()
        }
    }
}

/// The options `vcad render --photoreal` uses, at the app's camera.
fn options(
    p: &VcadPhotorealParams,
    cpu: bool,
    glow: vcad_render::glow::Glow,
) -> Result<
    (
        vcad_render::RasterOptions,
        vcad_render::photoreal::PhotorealOptions,
    ),
    String,
> {
    if p.width == 0 || p.height == 0 || p.width > 16384 || p.height > 16384 {
        return Err(format!(
            "size {}x{} out of range (1..=16384 per side)",
            p.width, p.height
        ));
    }
    if p.samples == 0 {
        return Err("samples must be at least 1".into());
    }
    let view = format!("orbit:{},{}", p.azimuth_deg, p.elevation_deg)
        .parse::<vcad_render::View>()
        .map_err(|e| format!("camera: {e}"))?;
    let ro = vcad_render::RasterOptions {
        view,
        size_px: p.width,
        height_px: Some(p.height),
        ..Default::default()
    };
    let pr = vcad_render::photoreal::PhotorealOptions {
        environment: vcad_render::envmap::parse_env_arg("gradient"),
        env_rotation_deg: 0.0,
        spp: p.samples,
        max_depth: 6,
        exposure: 1.0,
        fov_deg: 34.0,
        orthographic: false,
        aperture_frac: 0.0,
        focus_dist: None,
        backdrop: vcad_render::photoreal::Backdrop::Studio,
        seed: 0x5eed_1234,
        denoise: cpu,
        adaptive: true,
        exact: false,
        glow,
        // Options added to the renderer later take its defaults, so a new
        // field cannot break this crate the way focus_dist and lighting did.
        ..Default::default()
    };
    Ok((ro, pr))
}

fn render_png(
    raw: &str,
    p: &VcadPhotorealParams,
    report: &mut dyn FnMut(u32, u32) -> bool,
) -> Result<Vec<u8>, String> {
    // A document that emits light gets the camera's glare along with it, so
    // a plasma or a lit screen reads as bright rather than merely pale. The
    // bloom is energy-conserving (vcad_render::glow), so exposure is
    // unchanged; a document that emits nothing renders exactly as before.
    let glow = if document_emits(raw) {
        vcad_render::glow::Glow {
            bloom: Some(Default::default()),
            ..Default::default()
        }
    } else {
        Default::default()
    };
    // Glowing media are traced by the CPU integrator only.
    if p.force_cpu == 0 && !vcad_render::photoreal::document_has_media(raw) {
        let (ro, pr) = options(p, false, glow)?;
        match vcad_render::photoreal_gpu::render_photoreal_gpu_png_str_progress(
            raw, &ro, &pr, report,
        ) {
            Err(e)
                if e.contains("no compatible GPU adapter")
                    || e.contains("could not initialise the GPU") => {}
            other => return other,
        }
    }
    // CPU reference integrator: no per-batch hook, so progress is
    // start/finish and cancel is honoured before the trace begins.
    if !report(0, p.samples) {
        return Err("cancelled".into());
    }
    let (ro, pr) = options(p, true, glow)?;
    let png = vcad_render::photoreal::render_photoreal_png_str(raw, &ro, &pr)?;
    report(p.samples, p.samples);
    Ok(png)
}

/// Whether any material in the document emits — at a surface or through a
/// volume.
fn document_emits(raw: &str) -> bool {
    serde_json::from_str::<vcad_ir::Document>(raw).is_ok_and(|d| {
        d.materials
            .values()
            .any(|m| m.volume_emission.is_some() || m.emissive_radiance().is_some())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{
      "version": "0.1",
      "nodes": {
        "1": { "id": 1, "name": "Block", "op": { "type": "Cube", "size": { "x": 10, "y": 20, "z": 5 } } }
      },
      "materials": {},
      "part_materials": {},
      "roots": [{ "root": 1, "material": "default" }]
    }"#;

    fn doc() -> Document {
        load_document(DOC, None).expect("fixture parses")
    }

    #[test]
    fn stl_has_header_count_and_triangles() {
        let (bytes, parts) = export_stl(&doc(), "block").unwrap();
        assert_eq!(parts, 1);
        let tris = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
        assert!(tris >= 12, "a box is at least 12 triangles, got {tris}");
        assert_eq!(bytes.len(), 84 + tris * 50);
    }

    #[test]
    fn glb_is_gltf2_binary() {
        let (bytes, parts) = export_glb(&doc(), "block").unwrap();
        assert_eq!(parts, 1);
        assert_eq!(&bytes[0..4], b"glTF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
    }

    #[test]
    fn a_part_drawn_as_sheet_metal_has_a_step_file() {
        let d = vcad_loon::eval_vcad(
            r#"[let part [pipe [sheet-base-flange-rect 60.0 40.0 2.0 "al-soft"]
                 [sheet-edge-flange "east" 45.0 90.0]]] [root part "al-soft"]"#,
            None,
        )
        .unwrap();
        let (bytes, parts) = export_step(&d).unwrap();
        assert_eq!(parts, 1);
        let (lo, hi) = Solid::from_step_buffer(&bytes).unwrap().bounding_box();
        for (i, by_hand) in [64.0, 40.0, 49.0].into_iter().enumerate() {
            assert!((hi[i] - lo[i] - by_hand).abs() < 0.03, "{lo:?} {hi:?}");
        }
    }

    #[test]
    fn step_is_ap214_with_named_solid() {
        let (bytes, parts) = export_step(&doc()).unwrap();
        assert_eq!(parts, 1);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("ISO-10303-21;"));
        assert!(text.contains("MANIFOLD_SOLID_BREP"));
        assert!(text.contains("Block"));
    }

    /// A good block and a ball scaled by (1, 1, `z`), the ball `visible`.
    fn block_and_ball(z: f64, visible: bool) -> Document {
        let json = format!(
            r#"{{ "version": "0.1", "materials": {{}}, "part_materials": {{}},
              "nodes": {{
                "1": {{ "id": 1, "name": "Block", "op": {{ "type": "Cube", "size": {{ "x": 10, "y": 20, "z": 5 }} }} }},
                "2": {{ "id": 2, "name": "Ball", "op": {{ "type": "Sphere", "radius": 10, "segments": 32 }} }},
                "3": {{ "id": 3, "op": {{ "type": "Scale", "child": 2, "factor": {{ "x": 1, "y": 1, "z": {z} }} }} }}
              }},
              "roots": [{{ "root": 1, "material": "default" }},
                        {{ "root": 3, "material": "default", "visible": {visible} }}] }}"#
        );
        load_document(&json, None).expect("fixture parses")
    }

    /// An unevenly scaled ball stops every file the app writes, even next to
    /// a good part; evenly scaled or hidden it stops none.
    #[test]
    fn every_export_refuses_an_unevenly_scaled_ball() {
        type Export = fn(&Document) -> Result<usize, String>;
        let exports: [(&str, Export); 5] = [
            ("stl", |d| export_stl(d, "t").map(|(_, n)| n)),
            ("glb", |d| export_glb(d, "t").map(|(_, n)| n)),
            ("step", |d| export_step(d).map(|(_, n)| n)),
            ("drawing", |d| named_meshes(d).map(|m| m.len())),
            ("print", |d| crate::print::bed_mesh(d, None).map(|_| 2)),
        ];
        for (name, export) in exports {
            let e = export(&block_and_ball(2.0, true)).expect_err(name);
            assert!(
                e.contains("'Ball' can't be scaled like this"),
                "{name}: {e}"
            );
            assert!(export(&block_and_ball(2.5, false)).is_ok(), "{name}");
            assert_eq!(export(&block_and_ball(1.0, true)), Ok(2), "{name}");
        }
    }

    /// A URDF-style assembly: one part def, its root ALSO listed as a scene
    /// root, and two instances placed 100 mm apart.
    const ASM: &str = r#"{
      "version": "0.1",
      "nodes": {
        "1": { "id": 1, "name": "Link", "op": { "type": "Cube", "size": { "x": 10, "y": 10, "z": 10 } } }
      },
      "materials": {},
      "part_materials": {},
      "roots": [{ "root": 1, "material": "default" }],
      "partDefs": { "link": { "id": "link", "name": "Link", "root": 1 } },
      "instances": [
        { "id": "a", "partDefId": "link", "name": "Link A",
          "transform": { "translation": {"x": 0, "y": 0, "z": 0}, "rotation": {"x": 0, "y": 0, "z": 0}, "scale": {"x": 1, "y": 1, "z": 1} } },
        { "id": "b", "partDefId": "link", "name": "Link B",
          "transform": { "translation": {"x": 100, "y": 0, "z": 0}, "rotation": {"x": 0, "y": 0, "z": 0}, "scale": {"x": 1, "y": 1, "z": 1} } }
      ]
    }"#;

    #[test]
    fn assembly_exports_instances_not_a_second_copy_of_each_def() {
        let d = load_document(ASM, None).unwrap();
        let names: Vec<String> = named_meshes(&d)
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(
            names,
            ["Link A", "Link B"],
            "no unposed def copy at the origin"
        );
        assert_eq!(export_glb(&d, "asm").unwrap().1, 2);
        assert_eq!(export_stl(&d, "asm").unwrap().1, 2);

        let (bytes, parts) = export_step(&d).unwrap();
        assert_eq!(parts, 2, "STEP exports the placed instances");
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("Link A") && text.contains("Link B"));
        // Instance B really is placed: re-read, it spans x = 100..110.
        let back = Solid::from_step_buffer_all(&bytes).unwrap();
        let max_x = back
            .iter()
            .map(|s| s.bounding_box().1[0])
            .fold(f64::MIN, f64::max);
        assert!(
            (max_x - 110.0).abs() < 1e-6,
            "instance B's +x face at {max_x}, want 110"
        );
    }

    /// A plate with an off-centre hole, placed plain and as its mirror image:
    /// both bodies keep their volume in the STL and in the STEP read back.
    #[test]
    fn a_mirrored_instance_exports_facing_out() {
        const PLATE: &str = r#"{
          "version": "0.1", "materials": {}, "part_materials": {},
          "nodes": {
            "1": { "id": 1, "op": { "type": "Cube", "size": { "x": 30, "y": 20, "z": 10 } } },
            "2": { "id": 2, "op": { "type": "Cylinder", "radius": 4, "height": 30, "segments": 64 } },
            "3": { "id": 3, "op": { "type": "Translate", "child": 2, "offset": { "x": 8, "y": 7, "z": -10 } } },
            "4": { "id": 4, "name": "Plate", "op": { "type": "Difference", "left": 1, "right": 3 } }
          },
          "roots": [],
          "partDefs": { "plate": { "id": "plate", "name": "Plate", "root": 4 } },
          "instances": [
            { "id": "a", "partDefId": "plate", "name": "Right", "transform": {
              "translation": {"x": 0, "y": 0, "z": 0}, "rotation": {"x": 0, "y": 0, "z": 0}, "scale": {"x": 1, "y": 1, "z": 1} } },
            { "id": "b", "partDefId": "plate", "name": "Left", "transform": {
              "translation": {"x": 100, "y": 0, "z": 0}, "rotation": {"x": 20, "y": 30, "z": 40}, "scale": {"x": -1, "y": 1, "z": 1} } }
          ]
        }"#;
        let want = 6000.0 - std::f64::consts::PI * 160.0;
        let d = load_document(PLATE, None).unwrap();

        let (stl, parts) = export_stl(&d, "asm").unwrap();
        assert_eq!(parts, 2);
        // Signed volume of the plain body (x < 45) and the mirrored one.
        let mut volume = [0.0; 2];
        for t in stl[84..].chunks_exact(50) {
            let f = |i: usize| f32::from_le_bytes(t[i * 4..i * 4 + 4].try_into().unwrap()) as f64;
            let [a, b, c] = [3, 6, 9].map(|i| [f(i), f(i + 1), f(i + 2)]);
            let six = a[0] * (b[1] * c[2] - b[2] * c[1])
                + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
            volume[usize::from(a[0] > 45.0)] += six / 6.0;
        }
        for v in volume {
            assert!((v - want).abs() < 0.005 * want, "STL {volume:?} != {want}");
        }

        let (step, _) = export_step(&d).unwrap();
        let back = Solid::from_step_buffer_all(&step).unwrap();
        assert_eq!(back.len(), 2);
        for s in &back {
            let v = s.volume();
            assert!((v - want).abs() < 0.005 * want, "STEP {v} != {want}");
        }
        // The hole sits on the other side: the mirrored centre of mass.
        let (a, b) = (back[0].center_of_mass(), back[1].center_of_mass());
        let mut p = [-a[0], a[1], a[2]];
        for (axis, deg) in [(0usize, 20.0f64), (1, 30.0), (2, 40.0)] {
            let (s, c) = deg.to_radians().sin_cos();
            let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
            (p[i], p[j]) = (c * p[i] - s * p[j], s * p[i] + c * p[j]);
        }
        p[0] += 100.0;
        for k in 0..3 {
            assert!((p[k] - b[k]).abs() < 0.02, "centre of mass {b:?} != {p:?}");
        }
    }

    #[test]
    fn ffi_export_writes_file_and_counts_parts() {
        let dir = std::env::temp_dir().join(format!("vcad-ffi-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (fmt, ext) in [
            (VCAD_EXPORT_STL, "stl"),
            (VCAD_EXPORT_STEP, "step"),
            (VCAD_EXPORT_GLB, "glb"),
        ] {
            let out = dir.join(format!("block.{ext}"));
            let p = out.to_str().unwrap();
            let n = vcad_export_document(
                DOC.as_ptr(),
                DOC.len(),
                ptr::null(),
                0,
                p.as_ptr(),
                p.len(),
                fmt,
            );
            assert_eq!(n, 1, "{ext}: {:?}", err::last_error_string());
            assert!(std::fs::metadata(&out).unwrap().len() > 84);
            assert!(!out.with_extension(format!("{ext}.partial")).exists());
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ffi_export_reports_errors() {
        let out = "/nonexistent-dir/x.stl";
        let n = vcad_export_document(
            b"{".as_ptr(),
            1,
            ptr::null(),
            0,
            out.as_ptr(),
            out.len(),
            VCAD_EXPORT_STL,
        );
        assert_eq!(n, -1);
        assert!(err::last_error_string().unwrap().contains("parse"));
        let n = vcad_export_document(
            DOC.as_ptr(),
            DOC.len(),
            ptr::null(),
            0,
            out.as_ptr(),
            out.len(),
            99,
        );
        assert_eq!(n, -1);
        assert!(err::last_error_string()
            .unwrap()
            .contains("unknown export format"));
    }

    /// A mesh with one triangle missing.
    const OPEN: &str = r#"{"version":"0.1","materials":{},"part_materials":{},
        "nodes":{"1":{"id":1,"name":"Lid","op":{"type":"ImportedMesh",
          "positions":[0,0,0, 3,0,0, 0,4,0, 0,0,1],"indices":[0,1,3, 1,2,3, 2,0,3]}}},
        "roots":[{"root":1,"material":"default"}]}"#;

    #[test]
    fn an_open_part_is_refused_unless_allowed() {
        let path = std::env::temp_dir().join(format!("vcad-ffi-open-{}.stl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let out = path.to_str().unwrap();
        let export = |format| {
            vcad_export_document(
                OPEN.as_ptr(),
                OPEN.len(),
                ptr::null(),
                0,
                out.as_ptr(),
                out.len(),
                format,
            )
        };
        assert_eq!(export(VCAD_EXPORT_STL), VCAD_EXPORT_OPEN);
        let e = err::last_error_string().unwrap();
        assert!(
            e.contains("'Lid' has 3 open edges, the longest (5 mm) at (0, 4, 0)"),
            "{e}"
        );
        assert!(!path.exists());
        assert_eq!(export(VCAD_EXPORT_STL | VCAD_EXPORT_ALLOW_OPEN), 1);
        assert_eq!(std::fs::read(&path).unwrap().len(), 84 + 3 * 50);
        // Only STL and STEP are checked.
        assert_eq!(export(VCAD_EXPORT_GLB), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn photoreal_rejects_bad_params() {
        let p = VcadPhotorealParams {
            width: 0,
            height: 10,
            samples: 4,
            azimuth_deg: 35.0,
            elevation_deg: 20.0,
            force_cpu: 1,
        };
        let r = vcad_render_photoreal_png(
            DOC.as_ptr(),
            DOC.len(),
            ptr::null(),
            0,
            &p,
            None,
            ptr::null_mut(),
        );
        assert!(r.is_null());
        assert!(err::last_error_string().unwrap().contains("out of range"));
    }

    extern "C" fn cancel_now(_: *mut c_void, _: u32, _: u32) -> u8 {
        1
    }

    #[test]
    fn photoreal_cancel_is_reported() {
        let p = VcadPhotorealParams {
            width: 32,
            height: 24,
            samples: 4,
            azimuth_deg: 35.0,
            elevation_deg: 20.0,
            force_cpu: 1,
        };
        let r = vcad_render_photoreal_png(
            DOC.as_ptr(),
            DOC.len(),
            ptr::null(),
            0,
            &p,
            Some(cancel_now),
            ptr::null_mut(),
        );
        assert!(r.is_null());
        assert_eq!(err::last_error_string().as_deref(), Some("cancelled"));
    }

    #[test]
    fn photoreal_cpu_renders_png() {
        let p = VcadPhotorealParams {
            width: 32,
            height: 24,
            samples: 2,
            azimuth_deg: -30.0,
            elevation_deg: 25.0,
            force_cpu: 1,
        };
        let r = vcad_render_photoreal_png(
            DOC.as_ptr(),
            DOC.len(),
            ptr::null(),
            0,
            &p,
            None,
            ptr::null_mut(),
        );
        assert!(!r.is_null(), "{:?}", err::last_error_string());
        let v = vcad_bytes_view(r);
        let png = unsafe { std::slice::from_raw_parts(v.data, v.len) };
        assert_eq!(&png[1..4], b"PNG");
        vcad_bytes_free(r);
    }
}
