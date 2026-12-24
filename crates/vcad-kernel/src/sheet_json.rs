//! JSON-over-the-boundary sheet-metal API, shared by the WASM bindings
//! (`vcad-kernel-wasm::sheet_metal`) and the native C ABI (`vcad-ffi`).
//!
//! The web app never builds a [`SheetMetalModel`] itself. Instead it
//! describes the desired ops as a base-to-tip chain, hands the chain JSON to
//! [`evaluate_sheet_metal_chain`], and receives a bundle containing:
//!
//! - A triangle mesh suitable for the existing scene renderer.
//! - The projected flat pattern (panels + holes + creases) in global flat 2D.
//! - A compact snapshot of every panel and bend (thickness, K-factor and
//!   provenance, allowance, etc.) so the property panel and DFM tools can
//!   render the manufacturing-side view without a second WASM call.
//!
//! Single JSON-over-the-boundary entry point keeps the bindings narrow and
//! lets us extend ops without touching `wasm-bindgen` signatures.
//!
//! The chain JSON shape mirrors the matching IR variants:
//! ```text
//! [
//!   {"type":"BaseFlangeRect","width":100,"depth":50,"thickness":1.0,"material":"Al-soft"},
//!   {"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":25,"angle":1.5707963,"radius":1.0,"direction":"Up"}
//! ]
//! ```
//!
//! See `docs/design/sheet-metal.md` for the strategic vision; this module is
//! the foundation tier exposed to the web app.

use crate::sheet_fold::{folded_bends, folded_pieces, MAX_BEND_ANGLE};
use serde::{Deserialize, Serialize};
use vcad_kernel_math::{Point2, Point3};
use vcad_kernel_sheet::{
    add_countersinks, add_edge_flange, add_hem, add_jog, apply_bend_relief,
    base_flange_polygon_with_holes, base_flange_rect, bend_sequence,
    bend_table::{self, BendTable},
    check_dxf_folds_onto_part, check_dxf_folds_onto_solid, check_manufacturability,
    check_nested_dxf,
    cost::{estimate_cost, CostBreakdown, CostRates},
    cut_panel,
    edge_flange::EdgeFlangeParams,
    flat_pattern_to_dxf,
    hem::{HemKind, HemParams},
    jog::JogParams,
    nest_rectangles, nested_dxf,
    nesting::{NestingParams, NestingResult, PartFootprint},
    sequence::BendStep,
    shop_catalog, BendDirection, BendRow, Countersink, CutSegment, CutShape, DrawingPose,
    DrawnCountersink, EdgeHole, FlangePosition, FlatPattern, NestedPlacement, PlacedPart,
    ReliefParams, SheetMetalModel, ShopCatalog, ShopProfile, SolidCheck, Violation,
    FOLD_CHECK_TOL_MM,
};

/// One op in a sheet-metal evaluation chain. Tag uses the same wire spelling
/// the IR variants ship under, minus the `SheetMetal` prefix.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
enum ChainOp {
    /// Initialise the model from an axis-aligned rectangle in the XY plane.
    BaseFlangeRect {
        width: f64,
        depth: f64,
        thickness: f64,
        /// Material name for K-factor lookup (e.g. `"Al-soft"`).
        material: String,
        /// Optional built-in shop catalog id (e.g. `"sendcutsend"`). When
        /// set, every bend's radius and K-factor resolve through the shop's
        /// published table — custom radii are rejected.
        #[serde(default)]
        shop_profile: Option<String>,
        /// Optional surface-marking (engrave) primitives on the base
        /// flange's outside face.
        #[serde(default)]
        engravings: Vec<EngravingOp>,
    },
    /// Initialise the model from an arbitrary CCW polygon (with optional
    /// CW hole loops) in the XY plane.
    BaseFlangePolygon {
        /// CCW outline points as `[x, y]` pairs (mm).
        outline: Vec<[f64; 2]>,
        /// Optional CW hole loops.
        #[serde(default)]
        holes: Vec<Vec<[f64; 2]>>,
        thickness: f64,
        material: String,
        /// Optional built-in shop catalog id (see `BaseFlangeRect`).
        #[serde(default)]
        shop_profile: Option<String>,
        /// Optional surface-marking (engrave) primitives on the base
        /// flange's outside face.
        #[serde(default)]
        engravings: Vec<EngravingOp>,
    },
    /// Add a flange off `edge_index` of `panel_id`.
    EdgeFlange {
        panel_id: usize,
        edge_index: usize,
        length: f64,
        angle: f64,
        /// Inside bend radius (mm). Omitted → thickness, or the shop's
        /// fixed radius when a shop profile is active.
        #[serde(default)]
        radius: Option<f64>,
        direction: BendDirection,
        /// Optional manual K-factor override (skips bend-table lookup).
        manual_k: Option<f64>,
    },
    /// Cut bend-relief notches at every bend end whose parent material
    /// sits in the deformation zone. Applied after all other ops; sizing
    /// defaults follow the active shop profile.
    BendRelief {
        /// Notch width (mm). Default `max(1.5 t, 1.0)`.
        #[serde(default)]
        width: Option<f64>,
        /// Notch depth from the bend line (mm). Default `R + t` or the
        /// shop's published per-thickness relief depth.
        #[serde(default)]
        depth: Option<f64>,
    },
    /// Cut a round hole or a closed outline out of a panel, in the panel's
    /// own coordinates (see [`vcad_kernel_sheet::cut`]).
    Cut { panel_id: usize, shape: CutDto },
    /// Add a hem (180° fold) off `edge_index` of `panel_id`.
    Hem {
        panel_id: usize,
        edge_index: usize,
        kind: HemKind,
        length: f64,
        #[serde(default)]
        gap: f64,
        direction: BendDirection,
    },
    /// Add a jog (Z-shaped offset) off `edge_index` of `panel_id`.
    Jog {
        panel_id: usize,
        edge_index: usize,
        offset: f64,
        length: f64,
        /// Inside bend radius (mm). Omitted → thickness, or the shop's
        /// fixed radius when a shop profile is active.
        #[serde(default)]
        radius: Option<f64>,
        direction: BendDirection,
    },
}

/// What to cut out. Same shape as `vcad_ir::SheetMetalCutShape`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
enum CutDto {
    /// A round hole.
    Circle { center: XY, radius: f64 },
    /// A closed outline, piece by piece.
    Outline { segments: Vec<CutSegmentDto> },
}

/// One piece of a cut's outline. Same shape as `vcad_ir::SketchSegment2D`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
enum CutSegmentDto {
    Line {
        start: XY,
        end: XY,
    },
    Arc {
        start: XY,
        end: XY,
        center: XY,
        ccw: bool,
    },
}

/// A point as `{x, y}` (mm).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct XY {
    x: f64,
    y: f64,
}

impl From<&CutDto> for CutShape {
    fn from(dto: &CutDto) -> Self {
        let p = |p: XY| Point2::new(p.x, p.y);
        match dto {
            CutDto::Circle { center, radius } => Self::Circle {
                center: p(*center),
                radius: *radius,
            },
            CutDto::Outline { segments } => Self::Outline(
                segments
                    .iter()
                    .map(|s| match *s {
                        CutSegmentDto::Line { start, end } => CutSegment::Line {
                            start: p(start),
                            end: p(end),
                        },
                        CutSegmentDto::Arc {
                            start,
                            end,
                            center,
                            ccw,
                        } => CutSegment::Arc {
                            start: p(start),
                            end: p(end),
                            center: p(center),
                            ccw,
                        },
                    })
                    .collect(),
            ),
        }
    }
}

/// A surface-marking (laser engrave) primitive on the base flange. Wire
/// shape mirrors `vcad_ir::SheetMetalEngraving`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
enum EngravingOp {
    /// Open polyline stroke, points as `[x, y]` pairs (mm).
    Polyline { points: Vec<[f64; 2]> },
    /// Text rendered to single-stroke polylines by the kernel font.
    Text {
        text: String,
        x: f64,
        y: f64,
        height: f64,
        #[serde(default)]
        angle: f64,
    },
}

/// Resolve engrave ops to root-panel-local polylines (text → strokes).
fn resolve_engravings(ops: &[EngravingOp]) -> Result<Vec<Vec<Point2>>, String> {
    let mut out = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        match op {
            EngravingOp::Polyline { points } => {
                if points.len() < 2 {
                    return Err(format!("engraving #{i}: polyline needs >= 2 points"));
                }
                out.push(points.iter().map(|p| Point2::new(p[0], p[1])).collect());
            }
            EngravingOp::Text {
                text,
                x,
                y,
                height,
                angle,
            } => {
                let strokes = vcad_kernel_sheet::text_to_polylines(text, *x, *y, *height, *angle)
                    .map_err(|e| format!("engraving #{i} ({text:?}): {e}"))?;
                out.extend(strokes);
            }
        }
    }
    Ok(out)
}

/// What the binding returns to the web app. `mesh` is empty on error;
/// `error` is non-empty when something went wrong inside the kernel.
#[derive(Debug, Clone, Serialize, Default)]
struct SheetMetalEvalResult {
    /// The folded part with its bends at their real radii: the panels and bends
    /// the STEP file's solid is joined from, each a closed body, without the
    /// solid's 0.02 mm step beside the bends.
    mesh: MeshDto,
    flat_pattern: FlatPatternDto,
    model: ModelSummaryDto,
    /// Layered DXF (CUT / BEND_UP / BEND_DOWN) of the flat pattern, ready to
    /// hand to a laser bureau. Empty string on error.
    dxf: String,
    /// Manufacturability findings against the generic shop profile. Empty
    /// when the part is shop-ready.
    violations: Vec<ViolationDto>,
    error: Option<String>,
}

/// UI-facing projection of a [`Violation`]: pre-rendered severity + message
/// plus the structured detail (kind-tagged) for camera-fly / fix actions.
#[derive(Debug, Clone, Serialize)]
struct ViolationDto {
    rule: &'static str,
    severity: String,
    message: String,
    detail: Violation,
}

#[derive(Debug, Clone, Serialize, Default)]
struct MeshDto {
    positions: Vec<f32>,
    indices: Vec<u32>,
    normals: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Default)]
struct FlatPatternDto {
    thickness: f64,
    panel_outlines_2d: Vec<Vec<[f64; 2]>>,
    panel_holes_2d: Vec<Vec<Vec<[f64; 2]>>>,
    /// Merged cut profile (panels ∪ allowance strips) — the closed
    /// silhouette a laser bureau cuts; what the DXF CUT layer carries.
    /// First ring is the CCW exterior, the rest are CW holes. Empty when
    /// the flat pattern is empty or disconnected (the `error` field
    /// explains the latter when the DXF fails).
    silhouette_2d: Vec<Vec<[f64; 2]>>,
    /// Surface-marking (engrave) polylines in global flat 2D — open
    /// strokes for the viewer to draw; what the DXF ENGRAVE layer carries.
    engravings_2d: Vec<Vec<[f64; 2]>>,
    creases: Vec<FlatCreaseDto>,
    area_mm2: f64,
    /// `[min_x, min_y, max_x, max_y]`.
    bbox: [f64; 4],
    /// Which face the flat is drawn from.
    drawn_from: Option<DrawnFromDto>,
    /// The finished DXF folded back up and compared with the part.
    fold_check: Option<FoldCheckDto>,
    /// Countersinks, made after cutting. The cut lines have the through holes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    countersinks: Vec<CountersinkDto>,
    /// Holes in the sheet's edge, made after cutting. Not in the DXF.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    edge_holes: Vec<EdgeHoleDto>,
}

/// A countersink: where it is in the drawing and in the part, and its size.
#[derive(Debug, Clone, Serialize)]
struct CountersinkDto {
    /// Middle in the drawing.
    at: [f64; 2],
    /// On the side the drawing shows (`front`) or the other one (`back`).
    side: &'static str,
    /// Middle of the opening and direction of its face, in the part.
    at_in_part: [f64; 3],
    face_normal: [f64; 3],
    hole_diameter_mm: f64,
    large_diameter_mm: f64,
    angle_deg: f64,
    /// Straight bore above the cone.
    sunk_mm: f64,
    /// Depth of the cone.
    cone_depth_mm: f64,
}

impl From<&DrawnCountersink> for CountersinkDto {
    fn from(c: &DrawnCountersink) -> Self {
        let (p, n) = (c.sink.at, c.sink.normal);
        Self {
            at: c.at,
            side: if c.front { "front" } else { "back" },
            at_in_part: [p.x, p.y, p.z],
            face_normal: [n.x + 0.0, n.y + 0.0, n.z + 0.0],
            hole_diameter_mm: c.sink.hole,
            large_diameter_mm: c.sink.width,
            angle_deg: c.sink.angle.to_degrees(),
            sunk_mm: c.sink.sunk,
            cone_depth_mm: c.sink.cone,
        }
    }
}

/// A hole or groove in the sheet's edge. The last three only for a round hole.
#[derive(Debug, Clone, Serialize)]
struct EdgeHoleDto {
    /// Middle of each opening, in the part.
    openings: Vec<[f64; 3]>,
    diameter_mm: Option<f64>,
    direction: Option<[f64; 3]>,
    depth_mm: Option<f64>,
}

impl From<&EdgeHole> for EdgeHoleDto {
    fn from(h: &EdgeHole) -> Self {
        Self {
            openings: h.openings.clone(),
            diameter_mm: h.round.map(|r| r.diameter),
            direction: h.round.map(|r| r.direction),
            depth_mm: h.round.map(|r| r.depth),
        }
    }
}

/// The face the flat pattern (and its bend labels) is seen from.
#[derive(Debug, Clone, Serialize)]
struct DrawnFromDto {
    /// Base panel id.
    panel: usize,
    /// Normal of the visible base-panel face, in the part's coordinates.
    normal: [f64; 3],
    /// How to read the labels, in words.
    note: &'static str,
}

const DRAWN_FROM_NOTE: &str =
    "Up / BEND_UP: the flange folds toward you as drawn. Down / BEND_DOWN: away from you.";

#[derive(Debug, Clone, Serialize)]
struct FlatCreaseDto {
    line: [[f64; 2]; 2],
    angle: f64,
    radius: f64,
    k_factor: f64,
    k_factor_source: Option<String>,
    direction: BendDirection,
    /// The side of the sheet `direction` is seen from, in words.
    seen_from: String,
    bend_id: usize,
}

/// Per-panel + per-bend summary surfaced to the property panel. The full
/// `SheetMetalModel` lives inside the WASM heap; this is the user-facing
/// projection (no frames, no internal IDs that wouldn't survive across
/// rebuilds).
#[derive(Debug, Clone, Serialize, Default)]
struct ModelSummaryDto {
    thickness: f64,
    /// Material key from the model (e.g. `"al-soft"`). Empty when the
    /// chain didn't specify one.
    material: String,
    panel_count: usize,
    bend_count: usize,
    bends: Vec<BendSummaryDto>,
    /// Set when a bend's `direction` and `drawn_direction` differ: why, and
    /// which one to bend by.
    direction_note: Option<&'static str>,
}

const DIRECTION_NOTE: &str = "direction is what the author set; drawn_direction is the label in \
    the flat pattern and DXF. They differ where the author's setting counts from the other face \
    of the panel than the one the drawing shows. Bend by drawn_direction.";

#[derive(Debug, Clone, Serialize)]
struct BendSummaryDto {
    parent: usize,
    child: usize,
    angle_rad: f64,
    radius: f64,
    /// The bend's own setting: for an authored part, what the author asked
    /// for. Not the label to bend by — that is `drawn_direction`.
    direction: BendDirection,
    /// The label in the flat pattern and DXF, relative to
    /// `flat_pattern.drawn_from`.
    drawn_direction: BendDirection,
    k_factor: f64,
    k_factor_source: Option<String>,
    /// `θ · (R + K · t)`.
    allowance_mm: f64,
    /// Estimated springback (radians). Computed from the part's material
    /// via `material.springback_per_radian * angle`; zero when the
    /// material is unknown.
    springback_rad: f64,
    /// The angle to actually form on the brake to hit the modelled
    /// (target) angle once springback releases: `angle + springback`.
    compensated_angle_rad: f64,
}

/// Evaluate a chain of sheet-metal ops and return `(mesh, flat-pattern,
/// model-summary)` as a JSON string. Caller is responsible for parsing.
///
/// On error, returns a JSON object with a non-null `error` field; the other
/// fields are zeroed. Never panics — every fallible kernel call is mapped
/// to an error string.
pub fn evaluate_sheet_metal_chain(chain_json: &str) -> String {
    let result = match build_result(chain_json) {
        Ok(r) => r,
        Err(msg) => SheetMetalEvalResult {
            error: Some(msg),
            ..Default::default()
        },
    };
    serde_json::to_string(&result).unwrap_or_else(|_| r#"{"error":"serialize failed"}"#.to_string())
}

fn build_result(chain_json: &str) -> Result<SheetMetalEvalResult, String> {
    let chain: Vec<ChainOp> =
        serde_json::from_str(chain_json).map_err(|e| format!("chain JSON: {e}"))?;
    if chain.is_empty() {
        return Err("empty op chain".to_string());
    }
    let table = BendTable::builtin();
    let mut model = build_model(&chain, &table)?;
    // Recompute flat frames before projecting — the kernel keeps them in
    // sync after every `add_edge_flange`, but `unfold` is the source of
    // truth and is a cheap call on a tree of this size.
    vcad_kernel_sheet::unfold(&mut model).map_err(|e| format!("unfold: {e:?}"))?;

    let flat = FlatPattern::from_model(&model);
    // Merged-silhouette export fails loudly on disconnected flat patterns —
    // surface that as the result error rather than emitting a DXF the fab
    // would reject anyway.
    let (dxf, fold_check) = checked_dxf_of_model(&model, &flat)?;
    let mesh = folded_mesh(&model)?;
    // Check against the chain's shop profile when one is named, else generic.
    let shop_profile = match chain_shop(&chain)? {
        Some(cat) => cat.shop_profile_for(&model.material, model.thickness),
        None => ShopProfile::generic(),
    };
    let violations = check_manufacturability(&model, &shop_profile)
        .into_iter()
        .map(|v| ViolationDto {
            rule: v.rule(),
            severity: format!("{:?}", v.severity()),
            message: v.message(),
            detail: v,
        })
        .collect();
    let summary = summarise_model(&model, &flat);
    let flat_dto = flat_pattern_to_dto(flat, fold_check);
    Ok(SheetMetalEvalResult {
        mesh,
        flat_pattern: flat_dto,
        model: summary,
        dxf,
        violations,
        error: None,
    })
}

/// What came out of folding the finished DXF back up.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct FoldCheckDto {
    /// Largest distance between the folded DXF and the part (mm).
    pub(crate) max_off_mm: f64,
    /// How far off is still accepted (mm).
    limit_mm: f64,
    /// Holes drilled into the sheet's edge. Not in the DXF.
    #[serde(skip)]
    pub(crate) edge_holes: Vec<EdgeHole>,
    /// Countersinks, on layers of their own in the DXF.
    #[serde(skip)]
    pub(crate) countersinks: Vec<DrawnCountersink>,
}

const HEM_REFUSED: &str = "hems can't be checked yet, so there is no flat pattern for this part: \
    every flat is folded back up and compared, and vcad can't build a 180° fold";

/// Write the DXF and fold it back up from its text; no DXF when it doesn't
/// give `part`, a closed `solid` with these countersinks or the pieces of a part
/// drawn as sheet metal.
/// See [`vcad_kernel_sheet::fold_check`].
pub(crate) fn checked_dxf(
    flat: &FlatPattern,
    pose: DrawingPose,
    part: &[[Point3; 3]],
    solid: Option<&[Countersink]>,
) -> Result<(String, FoldCheckDto), String> {
    let dxf = flat_pattern_to_dxf(flat).map_err(|e| format!("dxf: {e}"))?;
    let rows: Vec<BendRow> = flat
        .creases
        .iter()
        .map(|c| BendRow {
            angle: c.angle,
            radius: c.radius,
            k_factor: c.k_factor,
        })
        .collect();
    let (t, tol) = (flat.thickness, FOLD_CHECK_TOL_MM);
    let checked = if let Some(sinks) = solid {
        check_dxf_folds_onto_solid(&dxf, &rows, t, pose, part, tol, sinks)
    } else {
        check_dxf_folds_onto_part(&dxf, &rows, t, pose, part, tol).map(|off| SolidCheck {
            off,
            edge_holes: Vec::new(),
            countersinks: Vec::new(),
        })
    };
    let checked =
        checked.map_err(|why| format!("the flat pattern folded back up is not the part: {why}"))?;
    let countersinks: Vec<DrawnCountersink> = checked
        .countersinks
        .iter()
        .zip(solid.unwrap_or_default())
        .map(|(&(at, front), &sink)| DrawnCountersink { at, front, sink })
        .collect();
    let dxf = add_countersinks(&dxf, &countersinks)?;
    let check = FoldCheckDto {
        max_off_mm: checked.off,
        limit_mm: FOLD_CHECK_TOL_MM,
        edge_holes: checked.edge_holes,
        countersinks,
    };
    Ok((dxf, check))
}

/// The folded part as triangles: the panels and bends the STEP file's solid is
/// joined from (`the_check_folds_onto_the_solid` compares the two).
pub(crate) fn folded_triangles(model: &SheetMetalModel) -> Result<Vec<[Point3; 3]>, String> {
    let (moved, mut triangles) = folded_pieces(model)?;
    let mesh = tessellate_model(&moved);
    let corner = |i: u32| {
        let p = &mesh.positions[3 * i as usize..][..3];
        Point3::new(p[0].into(), p[1].into(), p[2].into())
    };
    triangles.extend(
        mesh.indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| [corner(t[0]), corner(t[1]), corner(t[2])]),
    );
    Ok(triangles)
}

/// [`checked_dxf`] for an authored part.
pub(crate) fn checked_dxf_of_model(
    model: &SheetMetalModel,
    flat: &FlatPattern,
) -> Result<(String, FoldCheckDto), String> {
    if model.bends.iter().any(|b| b.angle > MAX_BEND_ANGLE) {
        return Err(HEM_REFUSED.into());
    }
    let part = folded_triangles(model)
        .map_err(|e| format!("the part could not be folded to check its flat pattern: {e}"))?;
    let root = &model.panels[model.root].frame_bent;
    let pose = DrawingPose {
        origin: root.origin,
        x: root.x_dir,
        y: root.y_dir,
    };
    checked_dxf(flat, pose, &part, None)
}

/// Result of [`check_sheet_metal`].
#[derive(Debug, Clone, Serialize, Default)]
struct CheckResult {
    /// Findings against the supplied shop profile. Empty = shop-ready.
    violations: Vec<ViolationDto>,
    /// The profile actually used (after field-tolerant merge onto the
    /// generic defaults) — so the UI can show what it checked against.
    shop: Option<ShopProfile>,
    error: Option<String>,
}

/// Re-run manufacturability against a *caller-supplied* shop profile.
///
/// Separate from [`evaluate_sheet_metal_chain`] on purpose: the spec treats
/// manufacturability as a **typed query against the model**, not a
/// by-product of mesh evaluation. The app's DFM inspector and the
/// `sheet_metal.check` MCP tool both call this so a shop's real
/// capabilities — not the generic defaults — drive the result.
///
/// `shop_json` is field-tolerant (see [`ShopProfile`]); pass `""` for the
/// generic shop. On any error the `error` field is set and `violations` is
/// empty.
pub fn check_sheet_metal(chain_json: &str, shop_json: &str) -> String {
    let result = match check_impl(chain_json, shop_json) {
        Ok(r) => r,
        Err(msg) => CheckResult {
            error: Some(msg),
            ..Default::default()
        },
    };
    serde_json::to_string(&result).unwrap_or_else(|_| r#"{"error":"serialize failed"}"#.to_string())
}

fn check_impl(chain_json: &str, shop_json: &str) -> Result<CheckResult, String> {
    let chain: Vec<ChainOp> =
        serde_json::from_str(chain_json).map_err(|e| format!("chain JSON: {e}"))?;
    if chain.is_empty() {
        return Err("empty op chain".to_string());
    }
    let table = BendTable::builtin();
    let model = build_model(&chain, &table)?;
    let shop = resolve_shop_arg(shop_json, &chain, &model)?;
    let violations = check_manufacturability(&model, &shop)
        .into_iter()
        .map(|v| ViolationDto {
            rule: v.rule(),
            severity: format!("{:?}", v.severity()),
            message: v.message(),
            detail: v,
        })
        .collect();
    Ok(CheckResult {
        violations,
        shop: Some(shop),
        error: None,
    })
}

/// Interpret the `shop_json` argument of [`check_sheet_metal`].
///
/// Accepts: empty (→ the chain's shop profile, else the generic shop), a
/// built-in catalog id (bare or JSON-quoted, e.g. `"sendcutsend"`), or a
/// full [`ShopProfile`] object (field-tolerant).
fn resolve_shop_arg(
    shop_json: &str,
    chain: &[ChainOp],
    model: &SheetMetalModel,
) -> Result<ShopProfile, String> {
    let trimmed = shop_json.trim();
    if trimmed.is_empty() {
        return Ok(match chain_shop(chain)? {
            Some(cat) => cat.shop_profile_for(&model.material, model.thickness),
            None => ShopProfile::generic(),
        });
    }
    if trimmed.starts_with('{') {
        return serde_json::from_str::<ShopProfile>(trimmed).map_err(|e| format!("shop JSON: {e}"));
    }
    // A catalog id — bare ("sendcutsend") or JSON string ("\"sendcutsend\"").
    let id = serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| trimmed.to_string());
    let cat = shop_catalog(&id).map_err(|e| e.to_string())?;
    Ok(cat.shop_profile_for(&model.material, model.thickness))
}

/// Result of [`cost_sheet_metal`].
#[derive(Debug, Clone, Serialize, Default)]
struct CostResult {
    breakdown: Option<CostBreakdown>,
    rates: Option<CostRates>,
    error: Option<String>,
}

/// Estimate the manufacturing cost of a sheet-metal chain.
///
/// `rates_json` is field-tolerant (omit keys to use the generic shop
/// rates); pass `""` for full defaults. `quantity` is clamped to `>= 1`.
pub fn cost_sheet_metal(chain_json: &str, rates_json: &str, quantity: u32) -> String {
    let result = match cost_impl(chain_json, rates_json, quantity) {
        Ok(r) => r,
        Err(msg) => CostResult {
            error: Some(msg),
            ..Default::default()
        },
    };
    serde_json::to_string(&result).unwrap_or_else(|_| r#"{"error":"serialize failed"}"#.to_string())
}

fn cost_impl(chain_json: &str, rates_json: &str, quantity: u32) -> Result<CostResult, String> {
    let chain: Vec<ChainOp> =
        serde_json::from_str(chain_json).map_err(|e| format!("chain JSON: {e}"))?;
    if chain.is_empty() {
        return Err("empty op chain".to_string());
    }
    let rates = if rates_json.trim().is_empty() {
        CostRates::generic()
    } else {
        serde_json::from_str::<CostRates>(rates_json).map_err(|e| format!("rates JSON: {e}"))?
    };
    let table = BendTable::builtin();
    let mut model = build_model(&chain, &table)?;
    vcad_kernel_sheet::unfold(&mut model).map_err(|e| format!("unfold: {e:?}"))?;
    let flat = FlatPattern::from_model(&model);
    let breakdown = estimate_cost(&model, &flat, quantity, &rates);
    Ok(CostResult {
        breakdown: Some(breakdown),
        rates: Some(rates),
        error: None,
    })
}

/// Result of [`sheet_metal_sequence`].
#[derive(Debug, Clone, Serialize, Default)]
struct SequenceResult {
    steps: Vec<BendStep>,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
struct NestingDto {
    result: Option<NestingResult>,
    error: Option<String>,
}

/// Rectangular nesting of multiple parts on stock sheets.
///
/// `parts_json` is a JSON array of `PartFootprint` objects (each with
/// `name`, `width_mm`, `height_mm`, `quantity`); `params_json` is a
/// `NestingParams` object (pass `""` for the generic 4'×8' default).
pub fn nest_sheet_metal_parts(parts_json: &str, params_json: &str) -> String {
    let dto = match nest_impl(parts_json, params_json) {
        Ok(r) => NestingDto {
            result: Some(r),
            error: None,
        },
        Err(msg) => NestingDto {
            result: None,
            error: Some(msg),
        },
    };
    serde_json::to_string(&dto).unwrap_or_else(|_| r#"{"error":"serialize failed"}"#.to_string())
}

/// Placement spec for [`nested_sheet_metal_dxf`]: each entry pairs a
/// sheet-metal op chain with the (sheet, dx, dy, rotated) location it
/// occupies on a stock sheet.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NestedPlacementDto {
    chain: Vec<ChainOp>,
    sheet: usize,
    #[serde(default)]
    dx_mm: f64,
    #[serde(default)]
    dy_mm: f64,
    #[serde(default)]
    rotated: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
struct NestedDxfResult {
    /// One DXF string per sheet (index 0 = sheet 0).
    sheets: Vec<String>,
    error: Option<String>,
}

/// Produce one layered DXF per stock sheet for a set of nested parts.
///
/// `placements_json` is an array of `NestedPlacementDto`; each chain
/// is independently evaluated into a flat pattern, then translated /
/// rotated according to its placement before being written to the
/// sheet's DXF. Layers are the same `CUT` / `BEND_UP` / `BEND_DOWN`
/// triple a shop's post-processor already knows.
pub fn nested_sheet_metal_dxf(placements_json: &str) -> String {
    let result = match nested_dxf_impl(placements_json) {
        Ok(sheets) => NestedDxfResult {
            sheets,
            error: None,
        },
        Err(msg) => NestedDxfResult {
            sheets: Vec::new(),
            error: Some(msg),
        },
    };
    serde_json::to_string(&result).unwrap_or_else(|_| r#"{"error":"serialize failed"}"#.to_string())
}

fn nested_dxf_impl(placements_json: &str) -> Result<Vec<String>, String> {
    let placements: Vec<NestedPlacementDto> =
        serde_json::from_str(placements_json).map_err(|e| format!("placements JSON: {e}"))?;
    let table = BendTable::builtin();
    // Build a flat pattern per placement (own it so the slice of refs is
    // stable across the call).
    let mut flats: Vec<FlatPattern> = Vec::with_capacity(placements.len());
    let mut own = Vec::with_capacity(placements.len());
    for (i, p) in placements.iter().enumerate() {
        let mut model =
            build_model(&p.chain, &table).map_err(|e| format!("placement #{i}: {e}"))?;
        vcad_kernel_sheet::unfold(&mut model)
            .map_err(|e| format!("placement #{i} unfold: {e:?}"))?;
        let flat = FlatPattern::from_model(&model);
        let (dxf, _) =
            checked_dxf_of_model(&model, &flat).map_err(|e| format!("placement #{i}: {e}"))?;
        own.push(dxf);
        flats.push(flat);
    }
    let placements_ref: Vec<NestedPlacement<'_>> = placements
        .iter()
        .zip(flats.iter())
        .map(|(p, f)| NestedPlacement {
            flat: f,
            sheet: p.sheet,
            dx_mm: p.dx_mm,
            dy_mm: p.dy_mm,
            rotated: p.rotated,
        })
        .collect();
    let sheets = nested_dxf(&placements_ref).map_err(|e| format!("nested dxf: {e}"))?;
    // The parts are checked, but the sheet is what gets cut: read it back too.
    for (i, sheet) in sheets.iter().enumerate() {
        let (which, parts): (Vec<usize>, Vec<_>) = placements
            .iter()
            .zip(&own)
            .enumerate()
            .filter(|(_, (p, _))| p.sheet == i)
            .map(|(k, (p, dxf))| {
                let corner = [p.dx_mm, p.dy_mm];
                (k, PlacedPart { dxf, corner })
            })
            .unzip();
        check_nested_dxf(sheet, &parts)
            .map_err(|e| format!("nested sheet {i} (placements {which:?} in order): {e}"))?;
    }
    Ok(sheets)
}

fn nest_impl(parts_json: &str, params_json: &str) -> Result<NestingResult, String> {
    let parts: Vec<PartFootprint> =
        serde_json::from_str(parts_json).map_err(|e| format!("parts JSON: {e}"))?;
    let params = if params_json.trim().is_empty() {
        NestingParams::generic()
    } else {
        serde_json::from_str::<NestingParams>(params_json)
            .map_err(|e| format!("nesting params JSON: {e}"))?
    };
    Ok(nest_rectangles(&parts, &params))
}

/// Return a feasible bend sequence for the chain. Outermost-first
/// heuristic; pure query, no mesh evaluation.
pub fn sheet_metal_sequence(chain_json: &str) -> String {
    let result = match sequence_impl(chain_json) {
        Ok(r) => r,
        Err(msg) => SequenceResult {
            error: Some(msg),
            ..Default::default()
        },
    };
    serde_json::to_string(&result).unwrap_or_else(|_| r#"{"error":"serialize failed"}"#.to_string())
}

fn sequence_impl(chain_json: &str) -> Result<SequenceResult, String> {
    let chain: Vec<ChainOp> =
        serde_json::from_str(chain_json).map_err(|e| format!("chain JSON: {e}"))?;
    if chain.is_empty() {
        return Err("empty op chain".to_string());
    }
    let table = BendTable::builtin();
    let model = build_model(&chain, &table)?;
    Ok(SequenceResult {
        steps: bend_sequence(&model),
        error: None,
    })
}

/// Return the built-in sheet-metal materials registry as JSON.
///
/// Lets the UI populate a material picker and the MCP tools advertise
/// what alloys are available — without each consumer hard-coding the list.
pub fn get_sheet_metal_materials() -> String {
    let mats = vcad_kernel_sheet::builtin_materials();
    serde_json::to_string(&mats).unwrap_or_else(|_| "[]".to_string())
}

/// Return a built-in shop bending catalog (per-material fixed radius,
/// K-factor, die width, relief depth, flange minimums, max bend length) as
/// JSON. Pass `"sendcutsend"`; unknown ids return `{"error": ...}` listing
/// the available catalogs.
pub fn get_sheet_metal_shop_catalog(shop_id: &str) -> String {
    match shop_catalog(shop_id) {
        Ok(cat) => serde_json::to_string(cat).unwrap_or_else(|_| "{}".to_string()),
        Err(e) => serde_json::to_string(&serde_json::json!({ "error": e.to_string() }))
            .unwrap_or_else(|_| "{}".to_string()),
    }
}

/// Return the built-in bend-table rows as JSON.
///
/// Exposes the curated `(material, t, R) → K` lookup so a shop / agent can
/// audit what K-factor an upcoming bend will use without having to model
/// the part first.
pub fn get_sheet_metal_bend_table() -> String {
    let table = BendTable::builtin();
    let rows: Vec<_> = table
        .rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "material": r.material,
                "thickness_mm": r.thickness,
                "radius_mm": r.radius,
                "k_factor": r.k_factor,
            })
        })
        .collect();
    serde_json::to_string(&serde_json::json!({
        "id": table.id,
        "rows": rows,
    }))
    .unwrap_or_else(|_| "{}".to_string())
}

/// The shop catalog named by the chain's base op, if any.
fn chain_shop(chain: &[ChainOp]) -> Result<Option<&'static ShopCatalog>, String> {
    let shop_id = match chain.first() {
        Some(ChainOp::BaseFlangeRect { shop_profile, .. })
        | Some(ChainOp::BaseFlangePolygon { shop_profile, .. }) => shop_profile.clone(),
        _ => None,
    };
    match shop_id {
        None => Ok(None),
        Some(id) => shop_catalog(&id).map(Some).map_err(|e| e.to_string()),
    }
}

/// Resolve a bend radius (+ shop-pinned K) for one chain op.
///
/// No shop: omitted radius defaults to the material thickness. With a shop:
/// the shop's fixed radius and K apply, and a conflicting explicit radius is
/// rejected with the nearest valid radius named.
fn resolve_radius(
    shop: Option<&'static ShopCatalog>,
    material: &str,
    thickness: f64,
    requested: Option<f64>,
) -> Result<(f64, Option<(f64, String)>), String> {
    match shop {
        None => Ok((requested.unwrap_or(thickness), None)),
        Some(cat) => {
            let (r, k, label) = cat
                .resolve_bend(material, thickness, requested)
                .map_err(|e| e.to_string())?;
            Ok((r, Some((k, label))))
        }
    }
}

/// Effective relief sizing for a chain: explicit op values beat the shop's
/// published numbers beat the formula defaults.
fn chain_relief_params(
    shop: Option<&'static ShopCatalog>,
    model: &SheetMetalModel,
    width: Option<f64>,
    depth: Option<f64>,
) -> ReliefParams {
    let shop_params = shop
        .map(|cat| {
            cat.shop_profile_for(&model.material, model.thickness)
                .relief_params()
        })
        .unwrap_or_default();
    ReliefParams {
        width_mm: width.or(shop_params.width_mm),
        depth_mm: depth.or(shop_params.depth_mm),
        die_width_mm: shop_params.die_width_mm,
    }
}

/// Build the part a chain describes. The chain is the JSON
/// [`evaluate_sheet_metal_chain`] takes.
pub fn sheet_metal_model(chain_json: &str) -> Result<SheetMetalModel, String> {
    let chain: Vec<ChainOp> =
        serde_json::from_str(chain_json).map_err(|e| format!("chain JSON: {e}"))?;
    build_model(&chain, &BendTable::builtin())
}

fn build_model(chain: &[ChainOp], table: &BendTable) -> Result<SheetMetalModel, String> {
    let shop = chain_shop(chain)?;
    let mut iter = chain.iter();
    let base = iter
        .next()
        .ok_or_else(|| "chain has no base flange".to_string())?;
    let mut model = match base {
        ChainOp::BaseFlangeRect {
            width,
            depth,
            thickness,
            material,
            engravings,
            ..
        } => {
            let mut m = base_flange_rect(*width, *depth, *thickness)
                .map_err(|e| format!("base flange: {e}"))?;
            m.material = material.clone();
            m.engravings = resolve_engravings(engravings)?;
            m
        }
        ChainOp::BaseFlangePolygon {
            outline,
            holes,
            thickness,
            material,
            engravings,
            ..
        } => {
            let to_pts = |loop_pts: &[[f64; 2]]| -> Vec<Point2> {
                loop_pts.iter().map(|p| Point2::new(p[0], p[1])).collect()
            };
            let outline_pts = to_pts(outline);
            let hole_loops: Vec<Vec<Point2>> = holes.iter().map(|h| to_pts(h)).collect();
            let mut m = base_flange_polygon_with_holes(outline_pts, hole_loops, *thickness)
                .map_err(|e| format!("base flange (polygon): {e}"))?;
            m.material = material.clone();
            m.engravings = resolve_engravings(engravings)?;
            m
        }
        _ => {
            return Err("first chain op must be a base flange".to_string());
        }
    };
    let material = model.material.clone();
    let mut relief: Option<(Option<f64>, Option<f64>)> = None;
    for (i, op) in iter.enumerate() {
        match op {
            ChainOp::BaseFlangeRect { .. } | ChainOp::BaseFlangePolygon { .. } => {
                return Err(format!(
                    "chain op #{} is a base flange (only one allowed)",
                    i + 1
                ));
            }
            ChainOp::EdgeFlange {
                panel_id,
                edge_index,
                length,
                angle,
                radius,
                direction,
                manual_k,
            } => {
                let (radius, shop_k) = resolve_radius(shop, &material, model.thickness, *radius)
                    .map_err(|e| format!("edge flange #{}: {e}", i + 1))?;
                let params = EdgeFlangeParams {
                    panel: *panel_id,
                    edge_index: *edge_index,
                    length: *length,
                    angle: *angle,
                    radius,
                    direction: *direction,
                    position: FlangePosition::MaterialInside,
                    material: material.clone(),
                    manual_k: manual_k.or(shop_k.as_ref().map(|(k, _)| *k)),
                };
                let (_, bend_id) = add_edge_flange(&mut model, table, params)
                    .map_err(|e| format!("edge flange #{}: {e}", i + 1))?;
                // Shop-resolved K carries shop provenance, not "manual".
                if manual_k.is_none() {
                    if let Some((_, label)) = shop_k {
                        model.bends[bend_id].k_factor_source = Some(label);
                    }
                }
            }
            ChainOp::Hem {
                panel_id,
                edge_index,
                kind,
                length,
                gap,
                direction,
            } => {
                let params = HemParams {
                    panel: *panel_id,
                    edge_index: *edge_index,
                    kind: *kind,
                    length: *length,
                    gap: *gap,
                    direction: *direction,
                };
                add_hem(&mut model, table, params).map_err(|e| format!("hem #{}: {e}", i + 1))?;
            }
            ChainOp::Jog {
                panel_id,
                edge_index,
                offset,
                length,
                radius,
                direction,
            } => {
                let (radius, _) = resolve_radius(shop, &material, model.thickness, *radius)
                    .map_err(|e| format!("jog #{}: {e}", i + 1))?;
                let params = JogParams {
                    panel: *panel_id,
                    edge_index: *edge_index,
                    offset: *offset,
                    length: *length,
                    bend_radius: radius,
                    direction: *direction,
                };
                add_jog(&mut model, table, params).map_err(|e| format!("jog #{}: {e}", i + 1))?;
            }
            ChainOp::Cut { panel_id, shape } => {
                cut_panel(&mut model, *panel_id, &shape.into())
                    .map_err(|e| format!("cut #{}: {e}", i + 1))?;
            }
            ChainOp::BendRelief { width, depth } => {
                relief = Some((*width, *depth));
            }
        }
    }
    // Relief is a model post-pass: it must see every bend in the chain.
    if let Some((width, depth)) = relief {
        let params = chain_relief_params(shop, &model, width, depth);
        apply_bend_relief(&mut model, &params).map_err(|e| format!("bend relief: {e}"))?;
    }
    Ok(model)
}

/// The folded part for showing and measuring: the panels where the bends put
/// them, and the bends themselves.
fn folded_mesh(model: &SheetMetalModel) -> Result<MeshDto, String> {
    let (moved, bends) = folded_bends(model)?;
    let mut mesh = tessellate_model(&moved);
    for (corners, normal) in bends {
        let base = (mesh.positions.len() / 3) as u32;
        for (p, n) in corners.iter().zip(normal) {
            mesh.positions.extend([p.x as f32, p.y as f32, p.z as f32]);
            mesh.normals.extend([n.x as f32, n.y as f32, n.z as f32]);
        }
        mesh.indices
            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Ok(mesh)
}

/// Each panel as a slab of the sheet's thickness (top, bottom and sides), where
/// the model's frames put it. The bends are not in here.
fn tessellate_model(model: &SheetMetalModel) -> MeshDto {
    let mut positions: Vec<f32> = Vec::new();
    let mut normals: Vec<f32> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let half_t = model.thickness * 0.5;
    let signed_area2 = |ring: &[Point2]| -> f64 {
        let mut a = 0.0;
        for i in 0..ring.len() {
            let p = ring[i];
            let q = ring[(i + 1) % ring.len()];
            a += p.x * q.y - q.x * p.y;
        }
        a
    };
    for panel in &model.panels {
        let frame = panel.frame_bent;
        let n = frame.normal();
        if panel.outline.len() < 3 {
            continue;
        }
        // Normalize ring windings locally: outline CCW, holes CW. That's the
        // documented convention, but construction doesn't enforce it and the
        // cap + wall windings below depend on it.
        let mut outline = panel.outline.clone();
        if signed_area2(&outline) < 0.0 {
            outline.reverse();
        }
        let mut holes: Vec<Vec<Point2>> = panel
            .holes
            .iter()
            .filter(|h| h.len() >= 3)
            .cloned()
            .collect();
        for h in &mut holes {
            if signed_area2(h) > 0.0 {
                h.reverse();
            }
        }
        let rings: Vec<&[Point2]> = std::iter::once(outline.as_slice())
            .chain(holes.iter().map(|h| h.as_slice()))
            .collect();

        // Top (+n) and bottom (−n) cap vertices: every ring, outline first —
        // the cap triangulation below indexes into this combined order.
        let base_top = (positions.len() / 3) as u32;
        for ring in &rings {
            for p in *ring {
                let w = frame.to_world(*p);
                positions.push((w.x + n.x * half_t) as f32);
                positions.push((w.y + n.y * half_t) as f32);
                positions.push((w.z + n.z * half_t) as f32);
                normals.push(n.x as f32);
                normals.push(n.y as f32);
                normals.push(n.z as f32);
            }
        }
        let base_bot = (positions.len() / 3) as u32;
        for ring in &rings {
            for p in *ring {
                let w = frame.to_world(*p);
                positions.push((w.x - n.x * half_t) as f32);
                positions.push((w.y - n.y * half_t) as f32);
                positions.push((w.z - n.z * half_t) as f32);
                normals.push(-n.x as f32);
                normals.push(-n.y as f32);
                normals.push(-n.z as f32);
            }
        }
        // Cap triangulation honouring hole loops (earcut; also correct for
        // concave outlines, unlike a fan). CCW triples in the panel frame
        // face +n on the top cap; the bottom cap mirrors them.
        let outer_2d: Vec<(f64, f64)> = outline.iter().map(|p| (p.x, p.y)).collect();
        let holes_2d: Vec<Vec<(f64, f64)>> = holes
            .iter()
            .map(|h| h.iter().map(|p| (p.x, p.y)).collect())
            .collect();
        if let Some(tris) = vcad_kernel_tessellate::triangulate_polygon_2d(&outer_2d, &holes_2d) {
            for t in &tris {
                indices.push(base_top + t[0]);
                indices.push(base_top + t[1]);
                indices.push(base_top + t[2]);
            }
            for t in &tris {
                indices.push(base_bot + t[0]);
                indices.push(base_bot + t[2]);
                indices.push(base_bot + t[1]);
            }
        }
        // Lateral walls: outline perimeter + one bore per hole. With the
        // outline CCW and holes CW, `edge × n` is the outward
        // (away-from-material) normal for BOTH ring kinds, and one quad
        // winding faces outward for both.
        for ring in &rings {
            for i in 0..ring.len() {
                let a = ring[i];
                let b = ring[(i + 1) % ring.len()];
                let a_world = frame.to_world(a);
                let b_world = frame.to_world(b);
                let edge_x = b_world.x - a_world.x;
                let edge_y = b_world.y - a_world.y;
                let edge_z = b_world.z - a_world.z;
                // Side normal = edge × n, normalised.
                let mut snx = edge_y * n.z - edge_z * n.y;
                let mut sny = edge_z * n.x - edge_x * n.z;
                let mut snz = edge_x * n.y - edge_y * n.x;
                let m = (snx * snx + sny * sny + snz * snz).sqrt();
                if m > 1e-12 {
                    snx /= m;
                    sny /= m;
                    snz /= m;
                } else {
                    snx = 0.0;
                    sny = 0.0;
                    snz = 1.0;
                }
                let base = (positions.len() / 3) as u32;
                // a_top, b_top, b_bot, a_bot.
                let push = |positions: &mut Vec<f32>, normals: &mut Vec<f32>, x, y, z| {
                    positions.push(x);
                    positions.push(y);
                    positions.push(z);
                    normals.push(snx as f32);
                    normals.push(sny as f32);
                    normals.push(snz as f32);
                };
                push(
                    &mut positions,
                    &mut normals,
                    (a_world.x + n.x * half_t) as f32,
                    (a_world.y + n.y * half_t) as f32,
                    (a_world.z + n.z * half_t) as f32,
                );
                push(
                    &mut positions,
                    &mut normals,
                    (b_world.x + n.x * half_t) as f32,
                    (b_world.y + n.y * half_t) as f32,
                    (b_world.z + n.z * half_t) as f32,
                );
                push(
                    &mut positions,
                    &mut normals,
                    (b_world.x - n.x * half_t) as f32,
                    (b_world.y - n.y * half_t) as f32,
                    (b_world.z - n.z * half_t) as f32,
                );
                push(
                    &mut positions,
                    &mut normals,
                    (a_world.x - n.x * half_t) as f32,
                    (a_world.y - n.y * half_t) as f32,
                    (a_world.z - n.z * half_t) as f32,
                );
                // Wound so the face agrees with `edge × n` (outward). The
                // previous fan-era winding faced inward, which broke the
                // directed-edge pairing and the signed-volume integral.
                indices.push(base);
                indices.push(base + 2);
                indices.push(base + 1);
                indices.push(base);
                indices.push(base + 3);
                indices.push(base + 2);
            }
        }
    }
    MeshDto {
        positions,
        indices,
        normals,
    }
}

fn flat_pattern_to_dto(flat: FlatPattern, fold_check: FoldCheckDto) -> FlatPatternDto {
    let bbox = flat.bbox();
    let panel_outlines_2d = flat
        .panel_outlines_2d
        .iter()
        .map(|o| o.iter().map(|p| [p.x, p.y]).collect::<Vec<[f64; 2]>>())
        .collect();
    let panel_holes_2d = flat
        .panel_holes_2d
        .iter()
        .map(|panel_holes| {
            panel_holes
                .iter()
                .map(|hole| hole.iter().map(|p| [p.x, p.y]).collect())
                .collect()
        })
        .collect();
    // Merged silhouette: exterior first, then holes. Best-effort — a
    // disconnected pattern already fails the DXF with a diagnostic, so the
    // DTO just carries an empty list here.
    let silhouette_2d = match vcad_kernel_sheet::silhouette(&flat) {
        Ok(s) => {
            let ring = |r: &[Point2]| r.iter().map(|p| [p.x, p.y]).collect::<Vec<[f64; 2]>>();
            std::iter::once(ring(&s.exterior))
                .chain(s.holes.iter().map(|h| ring(h)))
                .collect()
        }
        Err(_) => Vec::new(),
    };
    let engravings_2d = flat
        .engravings_2d
        .iter()
        .map(|pl| pl.iter().map(|p| [p.x, p.y]).collect())
        .collect();
    let has_bends = !flat.creases.is_empty();
    let n = flat.drawn_from.normal;
    let seen_from = format!(
        "side of panel {} facing ({:.2}, {:.2}, {:.2})",
        flat.drawn_from.panel,
        n.x + 0.0,
        n.y + 0.0,
        n.z + 0.0
    );
    let creases = flat
        .creases
        .iter()
        .map(|c| FlatCreaseDto {
            line: [[c.line.0.x, c.line.0.y], [c.line.1.x, c.line.1.y]],
            angle: c.angle,
            radius: c.radius,
            k_factor: c.k_factor,
            k_factor_source: c.k_factor_source.clone(),
            direction: c.direction,
            seen_from: seen_from.clone(),
            bend_id: c.bend_id,
        })
        .collect();
    FlatPatternDto {
        thickness: flat.thickness,
        panel_outlines_2d,
        panel_holes_2d,
        silhouette_2d,
        engravings_2d,
        creases,
        area_mm2: flat.area_mm2,
        bbox: [bbox.0 .0, bbox.0 .1, bbox.1 .0, bbox.1 .1],
        drawn_from: Some(DrawnFromDto {
            panel: flat.drawn_from.panel,
            normal: [
                flat.drawn_from.normal.x,
                flat.drawn_from.normal.y,
                flat.drawn_from.normal.z,
            ],
            note: if has_bends { DRAWN_FROM_NOTE } else { "" },
        }),
        countersinks: fold_check.countersinks.iter().map(Into::into).collect(),
        edge_holes: fold_check.edge_holes.iter().map(Into::into).collect(),
        fold_check: Some(fold_check),
    }
}

fn summarise_model(model: &SheetMetalModel, flat: &FlatPattern) -> ModelSummaryDto {
    // Material-driven; zero for an unspecified material so the
    // compensated angle equals the design angle.
    let springback_factor = model.springback_per_radian();
    let bends = model
        .bends
        .iter()
        .zip(&flat.creases)
        .map(|(b, c)| {
            let springback_rad = springback_factor * b.angle;
            BendSummaryDto {
                parent: b.parent,
                child: b.child,
                angle_rad: b.angle,
                radius: b.radius,
                direction: b.direction,
                drawn_direction: c.direction,
                k_factor: b.k_factor,
                k_factor_source: b.k_factor_source.clone(),
                allowance_mm: bend_table::bend_allowance(
                    b.angle,
                    b.radius,
                    b.k_factor,
                    model.thickness,
                ),
                springback_rad,
                compensated_angle_rad: b.angle + springback_rad,
            }
        })
        .collect();
    let differs = model
        .bends
        .iter()
        .zip(&flat.creases)
        .any(|(b, c)| b.direction != c.direction);
    ModelSummaryDto {
        direction_note: differs.then_some(DIRECTION_NOTE),
        thickness: model.thickness,
        material: model.material.clone(),
        panel_count: model.panels.len(),
        bend_count: model.bends.len(),
        bends,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Up flange on the base, lip one panel further out: the author's setting
    /// and the drawing's label differ on the first and agree on the second,
    /// and the result says why.
    #[test]
    fn the_check_folds_onto_the_solid() {
        // Every corner of the exported solid lies on the triangles the check
        // uses, and the other way round, up to the solid's 0.02 mm lip.
        let chain = r#"[
            {"type":"BaseFlangePolygon","outline":[[0,0],[90,0],[90,9],[100,9],[100,60],[20,60],[0,30]],
             "holes":[[[20,20],[20,30],[30,30],[30,20]]],"thickness":2.0,"material":"al-soft"},
            {"type":"EdgeFlange","panelId":0,"edgeIndex":3,"length":40,"angle":1.5707963267948966,"radius":3,"direction":"Up"},
            {"type":"EdgeFlange","panelId":1,"edgeIndex":2,"length":25,"angle":0.7,"radius":2,"direction":"Down"},
            {"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":30,"angle":2.2,"radius":2,"direction":"Down"}
        ]"#;
        let ops: Vec<ChainOp> = serde_json::from_str(chain).unwrap();
        let model = build_model(&ops, &BendTable::builtin()).unwrap();
        let pieces = folded_triangles(&model).unwrap();
        let mesh = crate::folded_sheet_solid(&model, 32).unwrap().to_mesh(128);
        let solid: Vec<[Point3; 3]> = mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                [t[0], t[1], t[2]].map(|i| {
                    let p = &mesh.vertices[3 * i as usize..][..3];
                    Point3::new(p[0].into(), p[1].into(), p[2].into())
                })
            })
            .collect();
        let far = |from: &[[Point3; 3]], to: &[[Point3; 3]]| {
            from.iter()
                .flatten()
                .map(|p| {
                    to.iter()
                        .map(|t| point_triangle_distance(*p, t))
                        .fold(f64::INFINITY, f64::min)
                })
                .fold(0.0, f64::max)
        };
        assert!(far(&solid, &pieces) < 0.04, "{}", far(&solid, &pieces));
        // The other way the pieces have inner walls where they meet; only
        // their corners are on the solid's surface, and those are all there are.
        assert!(far(&pieces, &solid) < 0.04, "{}", far(&pieces, &solid));
    }

    fn point_triangle_distance(p: Point3, &[a, b, c]: &[Point3; 3]) -> f64 {
        let n = (b - a).cross(c - a);
        let inside = n.norm() > 1e-9
            && [(a, b), (b, c), (c, a)]
                .iter()
                .all(|&(q, r)| (r - q).cross(p - q).dot(n) >= 0.0);
        if inside {
            return (p - a).dot(n).abs() / n.norm();
        }
        [(a, b), (b, c), (c, a)]
            .iter()
            .map(|&(q, r)| {
                let d = r - q;
                let s = ((p - q).dot(d) / d.dot(d).max(1e-18)).clamp(0.0, 1.0);
                (p - (q + d * s)).norm()
            })
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn drawn_direction_differs_from_the_setting_and_says_why() {
        let f = |panel: usize, edge: usize, len: f64| {
            format!(
                r#"{{"type":"EdgeFlange","panelId":{panel},"edgeIndex":{edge},"length":{len},"angle":1.5707963267948966,"radius":2.0,"direction":"Up","manualK":0.44}}"#
            )
        };
        let chain = format!(
            r#"[{{"type":"BaseFlangeRect","width":60,"depth":40,"thickness":2,"material":"Al-soft"}},{},{}]"#,
            f(0, 0, 30.0),
            f(1, 2, 12.0)
        );
        let v: serde_json::Value =
            serde_json::from_str(&evaluate_sheet_metal_chain(&chain)).unwrap();
        assert!(v["error"].is_null(), "{}", v["error"]);
        let bends = &v["model"]["bends"];
        assert_eq!(bends[0]["direction"], "Up");
        assert_eq!(bends[0]["drawn_direction"], "Down");
        assert_eq!(bends[1]["direction"], "Up");
        assert_eq!(bends[1]["drawn_direction"], "Up");
        assert_eq!(v["model"]["direction_note"], DIRECTION_NOTE);
        for i in 0..2 {
            assert_eq!(
                v["flat_pattern"]["creases"][i]["direction"],
                bends[i]["drawn_direction"]
            );
        }
        assert_eq!(v["flat_pattern"]["drawn_from"]["normal"][2], 1.0);
        let dxf = v["dxf"].as_str().unwrap();
        assert_eq!(dxf.matches("LINE\n8\nBEND_DOWN\n").count(), 1);
        assert_eq!(dxf.matches("LINE\n8\nBEND_UP\n").count(), 1);
    }

    #[test]
    fn round_trip_u_channel() {
        let chain = r#"[
            {"type":"BaseFlangeRect","width":100,"depth":50,"thickness":1.0,"material":"Al-soft"},
            {"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":25,"angle":1.5707963267948966,"radius":1.0,"direction":"Up"},
            {"type":"EdgeFlange","panelId":0,"edgeIndex":2,"length":25,"angle":1.5707963267948966,"radius":1.0,"direction":"Up"}
        ]"#;
        let out = evaluate_sheet_metal_chain(chain);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(parsed["error"].is_null(), "got error: {parsed}");
        assert_eq!(parsed["model"]["panel_count"], 3);
        assert_eq!(parsed["model"]["bend_count"], 2);
        assert!(!parsed["mesh"]["positions"].as_array().unwrap().is_empty());
        assert_eq!(
            parsed["flat_pattern"]["creases"].as_array().unwrap().len(),
            2
        );
        let dxf = parsed["dxf"].as_str().unwrap();
        assert!(dxf.contains("0\nLAYER\n2\nCUT\n"));
        assert!(dxf.contains("0\nLINE\n8\nBEND_DOWN"));
        assert!(dxf.trim_end().ends_with("0\nEOF"));
        // 100x50 base with two 25 mm flanges is shop-ready.
        assert_eq!(
            parsed["violations"].as_array().unwrap().len(),
            0,
            "expected shop-ready, got {}",
            parsed["violations"]
        );
    }

    #[test]
    fn surfaces_manufacturability_violations() {
        // 2 mm flange off a 1 mm sheet is below the 5 mm minimum.
        let chain = r#"[
            {"type":"BaseFlangeRect","width":100,"depth":50,"thickness":1.0,"material":"Al-soft"},
            {"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":2,"angle":1.5707963267948966,"radius":1.0,"direction":"Up","manualK":0.42}
        ]"#;
        let parsed: serde_json::Value =
            serde_json::from_str(&evaluate_sheet_metal_chain(chain)).unwrap();
        let viols = parsed["violations"].as_array().unwrap();
        assert!(!viols.is_empty());
        assert_eq!(viols[0]["severity"], "Error");
        assert_eq!(viols[0]["rule"], "sheet.flange_height");
        assert_eq!(viols[0]["detail"]["kind"], "FlangeBelowMinHeight");
    }

    #[test]
    fn engravings_flow_to_dxf_and_flat_pattern() {
        let chain = r#"[
            {"type":"BaseFlangeRect","width":100,"depth":50,"thickness":6.35,"material":"stainless-304",
             "engravings":[
               {"type":"Text","text":"A4","x":40,"y":20,"height":8},
               {"type":"Polyline","points":[[5,5],[95,5]]}
             ]},
            {"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":25,"angle":1.5707963267948966,"radius":12.7,"direction":"Up","manualK":0.42}
        ]"#;
        let parsed: serde_json::Value =
            serde_json::from_str(&evaluate_sheet_metal_chain(chain)).unwrap();
        assert!(parsed["error"].is_null(), "got error: {parsed}");
        let engr = parsed["flat_pattern"]["engravings_2d"].as_array().unwrap();
        // "A4" = A (2 strokes) + 4 (1 stroke), plus the explicit polyline.
        assert_eq!(engr.len(), 4);
        let dxf = parsed["dxf"].as_str().unwrap();
        assert!(dxf.contains("0\nLAYER\n2\nENGRAVE\n"));
        assert_eq!(dxf.matches("0\nLWPOLYLINE\n8\nENGRAVE\n").count(), 4);
        // Engraving is marking only: no extra CUT loops, no min-feature
        // violations from 1–2 mm strokes in 6.35 mm stock.
        assert_eq!(dxf.matches("0\nLWPOLYLINE\n8\nCUT").count(), 1);
        assert_eq!(
            parsed["violations"].as_array().unwrap().len(),
            0,
            "engraving must not trip DFM: {}",
            parsed["violations"]
        );
    }

    #[test]
    fn unsupported_engrave_char_fails_loudly() {
        let chain = r#"[
            {"type":"BaseFlangeRect","width":100,"depth":50,"thickness":1,"material":"Al-soft",
             "engravings":[{"type":"Text","text":"Ω","x":0,"y":0,"height":6}]}
        ]"#;
        let parsed: serde_json::Value =
            serde_json::from_str(&evaluate_sheet_metal_chain(chain)).unwrap();
        assert!(parsed["error"]
            .as_str()
            .unwrap()
            .contains("no engraving glyph"));
    }

    #[test]
    fn error_on_empty_chain() {
        let parsed: serde_json::Value =
            serde_json::from_str(&evaluate_sheet_metal_chain("[]")).unwrap();
        assert!(parsed["error"].as_str().unwrap().contains("empty"));
    }

    #[test]
    fn error_when_first_is_edge_flange() {
        let chain = r#"[{"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":25,"angle":1.57,"radius":1,"direction":"Up"}]"#;
        let parsed: serde_json::Value =
            serde_json::from_str(&evaluate_sheet_metal_chain(chain)).unwrap();
        assert!(parsed["error"].as_str().unwrap().contains("base flange"));
    }

    const CLEAN_CHAIN: &str = r#"[
        {"type":"BaseFlangeRect","width":100,"depth":50,"thickness":1.0,"material":"Al-soft"},
        {"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":25,"angle":1.5707963267948966,"radius":1.0,"direction":"Up","manualK":0.42}
    ]"#;

    #[test]
    fn check_sheet_metal_generic_shop_is_clean() {
        let parsed: serde_json::Value =
            serde_json::from_str(&check_sheet_metal(CLEAN_CHAIN, "")).unwrap();
        assert!(parsed["error"].is_null(), "got {parsed}");
        assert_eq!(parsed["violations"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["shop"]["name"], "Generic shop");
    }

    #[test]
    fn check_sheet_metal_custom_shop_flags_radius() {
        // Stricter shop: R/t ≥ 4 → the 1 mm radius on 1 mm stock fails.
        let shop = r#"{"name":"Strict Inc","min_bend_radius_ratio":4.0}"#;
        let parsed: serde_json::Value =
            serde_json::from_str(&check_sheet_metal(CLEAN_CHAIN, shop)).unwrap();
        assert!(parsed["error"].is_null(), "got {parsed}");
        let viols = parsed["violations"].as_array().unwrap();
        assert!(viols
            .iter()
            .any(|v| v["detail"]["kind"] == "BendRadiusBelowMinimum"));
        // Field-tolerant merge kept the generic brake length.
        assert_eq!(parsed["shop"]["name"], "Strict Inc");
        assert_eq!(parsed["shop"]["max_bend_length_mm"], 3000.0);
    }

    #[test]
    fn check_sheet_metal_reports_bad_shop_json() {
        let parsed: serde_json::Value =
            serde_json::from_str(&check_sheet_metal(CLEAN_CHAIN, "{not json")).unwrap();
        assert!(parsed["error"].as_str().unwrap().contains("shop JSON"));
    }
}

/// Result of [`sheet_metal_folded_step`]: the full ASCII STEP file text,
/// or an error message. Exactly one of the two is meaningful.
#[derive(Debug, Clone, Serialize, Default)]
struct FoldedStepResult {
    /// Full STEP AP214 file contents. Empty string on error.
    step: String,
    /// Error message; `null` on success.
    error: Option<String>,
}

/// Export the **folded** sheet-metal solid as a STEP AP214 file.
///
/// Builds the model from the same chain JSON that
/// [`evaluate_sheet_metal_chain`] accepts, constructs the folded B-rep via
/// `crate::folded_sheet_solid` (panel slabs + true cylindrical bend
/// sectors, unioned into one body), and serialises it to STEP. The
/// cylindrical bend faces let downstream fab pipelines (e.g. SendCutSend)
/// auto-detect bend radii, angles, and directions.
///
/// Returns JSON: `{"step": "<full ASCII STEP file>", "error": null}` on
/// success or `{"step": "", "error": "..."}` on failure. Never panics.
pub fn sheet_metal_folded_step(chain_json: &str) -> String {
    let result = match folded_step_impl(chain_json) {
        Ok(step) => FoldedStepResult { step, error: None },
        Err(msg) => FoldedStepResult {
            step: String::new(),
            error: Some(msg),
        },
    };
    serde_json::to_string(&result)
        .unwrap_or_else(|_| r#"{"step":"","error":"serialize failed"}"#.to_string())
}

fn folded_step_impl(chain_json: &str) -> Result<String, String> {
    let chain: Vec<ChainOp> =
        serde_json::from_str(chain_json).map_err(|e| format!("chain JSON: {e}"))?;
    if chain.is_empty() {
        return Err("empty op chain".to_string());
    }
    let table = BendTable::builtin();
    let model = build_model(&chain, &table)?;
    let solid = crate::folded_sheet_solid(&model, 32)?;
    let buf = solid
        .to_step_buffer()
        .map_err(|e| format!("STEP export: {e}"))?;
    String::from_utf8(buf).map_err(|e| format!("STEP is not valid UTF-8: {e}"))
}

#[cfg(test)]
mod folded_step_tests {
    use super::*;

    #[test]
    fn folded_step_exports_cylindrical_bend_faces() {
        let chain = r#"[
            {"type":"BaseFlangeRect","width":60,"depth":40,"thickness":2,"material":"Al-soft"},
            {"type":"EdgeFlange","panelId":0,"edgeIndex":0,"length":30,"angle":1.5707963267948966,"radius":2.0,"direction":"Up","manualK":0.44}
        ]"#;
        let out = sheet_metal_folded_step(chain);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v["error"].is_null(), "unexpected error: {}", v["error"]);
        let step = v["step"].as_str().unwrap();
        assert!(step.starts_with("ISO-10303-21"), "not a STEP file");
        assert!(step.contains("CYLINDRICAL_SURFACE"));
    }

    #[test]
    fn folded_step_reports_errors_as_json() {
        let out = sheet_metal_folded_step("not json");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["step"], "");
        assert!(v["error"].as_str().unwrap().contains("chain JSON"));
    }
}

// ─────────────────────── flatten an existing solid ────────────────────────

/// Input to [`flatten_solid_to_sheet_metal`]: a triangle mesh plus optional
/// recognition tuning.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlattenRequest {
    /// Flat `xyz` vertex coordinates (mm).
    positions: Vec<f64>,
    /// Triangle vertex indices.
    indices: Vec<u32>,
    /// Material key for K-factor lookup. Defaults to `"al-soft"`.
    #[serde(default)]
    material: Option<String>,
    /// Manual K-factor override for every recovered bend.
    #[serde(default)]
    manual_k: Option<f64>,
    /// Built-in shop catalog id (e.g. `"sendcutsend"`) to check against.
    #[serde(default)]
    shop_profile: Option<String>,
    /// Max relative volume error accepted by the round-trip check.
    #[serde(default)]
    volume_tol_frac: Option<f64>,
    /// Planarity tolerance overrides.
    #[serde(default)]
    plane_angle_tol_deg: Option<f64>,
    #[serde(default)]
    plane_offset_tol: Option<f64>,
    /// When set, also estimate the manufacturing cost for this quantity.
    #[serde(default)]
    quantity: Option<u32>,
    /// Cost rates (field-tolerant); generic shop rates when absent.
    #[serde(default)]
    rates: Option<CostRates>,
}

/// Result of [`flatten_solid_to_sheet_metal`] — the same flat-pattern /
/// model / DXF bundle `evaluateSheetMetalChain` returns, plus the evidence
/// that the solid really was sheet metal.
#[derive(Debug, Clone, Serialize, Default)]
struct FlattenResult {
    flat_pattern: FlatPatternDto,
    model: ModelSummaryDto,
    dxf: String,
    violations: Vec<ViolationDto>,
    /// Detected material thickness (mm).
    thickness: f64,
    /// Per-panel recognition evidence.
    panels: Vec<vcad_kernel_sheet::PanelReport>,
    /// Per-bend recognition evidence.
    bends: Vec<vcad_kernel_sheet::BendReport>,
    /// Volume of the input solid (mm³).
    solid_volume_mm3: f64,
    /// Volume implied by the recovered flat pattern + bends (mm³).
    recovered_volume_mm3: f64,
    /// `|recovered - solid| / solid` — the round-trip check.
    volume_error_frac: f64,
    /// Non-fatal observations.
    warnings: Vec<String>,
    /// Cost estimate, when the request named a `quantity`.
    cost: Option<CostBreakdown>,
    error: Option<String>,
}

/// Recover a flat pattern from a solid that was **not** authored through the
/// sheet-metal ops — an extruded sketch, a boolean result, an imported STEP.
///
/// This is the mechanical counterpart of `boardFromSolid`: it recognises the
/// constant-thickness walls and the cylindrical bends between them, rebuilds
/// the panel/bend graph, and runs it through the same unfold → silhouette →
/// DXF pipeline authored parts use. It fails closed — a solid that is not
/// constant-thickness sheet returns an `error` rather than a wrong outline.
pub fn flatten_solid_to_sheet_metal(request_json: &str) -> String {
    let result = match flatten_impl(request_json) {
        Ok(r) => r,
        Err(msg) => FlattenResult {
            error: Some(msg),
            ..Default::default()
        },
    };
    serde_json::to_string(&result).unwrap_or_else(|_| r#"{"error":"serialize failed"}"#.to_string())
}

/// An edge hole in words: size, depth, openings and direction, in the part.
pub fn edge_hole_text(hole: &EdgeHole) -> String {
    // No "-0.00".
    let at = |p: &[f64; 3]| {
        let [x, y, z] = p.map(|x| (x * 1e2).round() / 1e2 + 0.0);
        format!("({x:.2}, {y:.2}, {z:.2})")
    };
    let openings: Vec<String> = hole.openings.iter().map(at).collect();
    let openings = openings.join(" and ");
    let Some(round) = &hole.round else {
        return format!("not one round hole, opens at {openings}");
    };
    let [x, y, z] = round.direction.map(|x| (x * 1e3).round() / 1e3 + 0.0);
    let through = if hole.openings.len() > 1 {
        "through, "
    } else {
        ""
    };
    format!(
        "diameter {:.2}, {through}{:.2} deep, opens at {openings}, drilled along ({x:.3}, {y:.3}, {z:.3})",
        round.diameter, round.depth
    )
}

fn flatten_impl(request_json: &str) -> Result<FlattenResult, String> {
    let req: FlattenRequest =
        serde_json::from_str(request_json).map_err(|e| format!("request JSON: {e}"))?;
    let mut opts = vcad_kernel_sheet::FlattenOptions::default();
    if let Some(m) = req.material.clone() {
        opts.material = m;
    }
    opts.manual_k = req.manual_k;
    if let Some(v) = req.volume_tol_frac {
        opts.volume_tol_frac = v;
    }
    if let Some(v) = req.plane_angle_tol_deg {
        opts.plane_angle_tol_deg = v;
    }
    if let Some(v) = req.plane_offset_tol {
        opts.plane_offset_tol = v;
    }
    let table = BendTable::builtin();
    let recovered = vcad_kernel_sheet::flatten_solid(
        vcad_kernel_sheet::MeshView {
            positions: &req.positions,
            indices: &req.indices,
        },
        &table,
        &opts,
    )
    .map_err(|e| e.to_string())?;

    let flat = FlatPattern::from_model(&recovered.model);
    // No author here: the bend's setting is the drawn label.
    let mut summary = summarise_model(&recovered.model, &flat);
    for b in &mut summary.bends {
        b.direction = b.drawn_direction;
    }
    summary.direction_note = None;
    let flat_for_cost = flat.clone();
    let corner = |i: u32| {
        let p = &req.positions[3 * i as usize..][..3];
        Point3::new(p[0], p[1], p[2])
    };
    let part: Vec<[Point3; 3]> = req
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| [corner(t[0]), corner(t[1]), corner(t[2])])
        .collect();
    let root = &recovered.model.panels[recovered.model.root].frame_flat;
    let pose = DrawingPose {
        origin: root.origin,
        x: root.x_dir,
        y: root.y_dir,
    };
    let (dxf, fold_check) = checked_dxf(&flat, pose, &part, Some(&recovered.countersinks))?;
    let edge_holes = (!fold_check.edge_holes.is_empty()).then(|| {
        let places: Vec<String> = fold_check.edge_holes.iter().map(edge_hole_text).collect();
        format!(
            "{} hole(s) or groove(s) in the sheet's edge are not in the DXF and have to be made \
             after cutting: {}",
            places.len(),
            places.join("; ")
        )
    });
    let shop = match req.shop_profile.as_deref() {
        Some(id) if !id.is_empty() => shop_catalog(id)
            .map_err(|e| e.to_string())?
            .shop_profile_for(&recovered.model.material, recovered.thickness),
        _ => ShopProfile::generic(),
    };
    let violations = check_manufacturability(&recovered.model, &shop)
        .into_iter()
        .map(|v| ViolationDto {
            rule: v.rule(),
            severity: format!("{:?}", v.severity()),
            message: v.message(),
            detail: v,
        })
        .collect();
    Ok(FlattenResult {
        flat_pattern: flat_pattern_to_dto(flat, fold_check),
        model: summary,
        dxf,
        violations,
        thickness: recovered.thickness,
        volume_error_frac: recovered.volume_error_frac(),
        solid_volume_mm3: recovered.mesh_volume,
        recovered_volume_mm3: recovered.recovered_volume,
        panels: recovered.panels.clone(),
        bends: recovered.bends.clone(),
        warnings: recovered
            .warnings
            .iter()
            .cloned()
            .chain(edge_holes)
            .collect(),
        cost: req.quantity.map(|q| {
            let rates = req.rates.clone().unwrap_or_else(CostRates::generic);
            estimate_cost(&recovered.model, &flat_for_cost, q.max(1), &rates)
        }),
        error: None,
    })
}
