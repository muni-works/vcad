//! Sheet-metal operations of a document as the op chain the sheet kernel
//! builds parts from ([`vcad_kernel::sheet_json`]).
//!
//! There is one builder, so a part has the same radii, K-factors and reliefs
//! in the 3D view, in its STEP file and in its flat pattern.

use std::collections::HashMap;

use serde_json::{json, Value};
use vcad_ir::{CsgOp, Document, Node, NodeId, SheetMetalEngraving, Vec2};
use vcad_kernel::sheet_export::{export_sheet_model, export_sheet_solid, SheetExport};
use vcad_kernel::vcad_kernel_sheet::{shop_catalog, SheetMetalModel};

use crate::evaluate::peel_rigid_placement;
use crate::EvalError;

/// Whether `op` builds a part drawn as sheet metal.
pub fn is_sheet_metal(op: &CsgOp) -> bool {
    matches!(
        op,
        CsgOp::SheetMetalBaseFlangeRect { .. }
            | CsgOp::SheetMetalBaseFlangePolygon { .. }
            | CsgOp::SheetMetalEdgeFlange { .. }
            | CsgOp::SheetMetalHem { .. }
            | CsgOp::SheetMetalJog { .. }
            | CsgOp::SheetMetalCut { .. }
            | CsgOp::SheetMetalBendRelief { .. }
    )
}

fn points(ring: &[Vec2]) -> Value {
    ring.iter().map(|p| json!([p.x, p.y])).collect()
}

fn engravings(list: &Option<Vec<SheetMetalEngraving>>) -> Value {
    list.iter()
        .flatten()
        .map(|e| match e {
            SheetMetalEngraving::Polyline { points: p } => {
                json!({"type": "Polyline", "points": points(p)})
            }
            text @ SheetMetalEngraving::Text { .. } => json!(text),
        })
        .collect()
}

/// The chain that ends in `op`, base flange first.
///
/// `parameters` and `bindings` must be resolved already.
pub fn sheet_chain(op: &CsgOp, nodes: &HashMap<NodeId, Node>) -> Result<Vec<Value>, EvalError> {
    let mut chain = Vec::new();
    let mut at = op;
    loop {
        let (step, parent) = match at {
            CsgOp::SheetMetalBaseFlangeRect {
                width,
                depth,
                thickness,
                material,
                shop_profile,
                engravings: marks,
            } => (
                json!({"type": "BaseFlangeRect", "width": width, "depth": depth,
                       "thickness": thickness, "material": material,
                       "shopProfile": shop_profile, "engravings": engravings(marks)}),
                None,
            ),
            CsgOp::SheetMetalBaseFlangePolygon {
                outline,
                holes,
                thickness,
                material,
                shop_profile,
                engravings: marks,
            } => (
                json!({"type": "BaseFlangePolygon", "outline": points(outline),
                       "holes": holes.iter().map(|h| points(h)).collect::<Vec<_>>(),
                       "thickness": thickness, "material": material,
                       "shopProfile": shop_profile, "engravings": engravings(marks)}),
                None,
            ),
            CsgOp::SheetMetalEdgeFlange {
                parent,
                panel_id,
                edge_index,
                length,
                angle,
                radius,
                direction,
                manual_k,
            } => (
                json!({"type": "EdgeFlange", "panelId": panel_id, "edgeIndex": edge_index,
                       "length": length, "angle": angle, "radius": radius,
                       "direction": direction, "manualK": manual_k}),
                Some(parent),
            ),
            CsgOp::SheetMetalHem {
                parent,
                panel_id,
                edge_index,
                kind,
                length,
                gap,
                direction,
            } => (
                json!({"type": "Hem", "panelId": panel_id, "edgeIndex": edge_index,
                       "kind": kind, "length": length, "gap": gap, "direction": direction}),
                Some(parent),
            ),
            CsgOp::SheetMetalJog {
                parent,
                panel_id,
                edge_index,
                offset,
                length,
                radius,
                direction,
            } => (
                json!({"type": "Jog", "panelId": panel_id, "edgeIndex": edge_index,
                       "offset": offset, "length": length, "radius": radius,
                       "direction": direction}),
                Some(parent),
            ),
            CsgOp::SheetMetalCut {
                parent,
                panel_id,
                shape,
            } => (
                json!({"type": "Cut", "panelId": panel_id, "shape": shape}),
                Some(parent),
            ),
            CsgOp::SheetMetalBendRelief {
                parent,
                width,
                depth,
            } => (
                json!({"type": "BendRelief", "width": width, "depth": depth}),
                Some(parent),
            ),
            _ => {
                return Err(EvalError::SheetMetal(format!(
                    "sheet-metal chain references {}, which is not a sheet-metal operation",
                    crate::evaluate::op_name(at)
                )))
            }
        };
        chain.push(step);
        let Some(parent) = parent else { break };
        if chain.len() > nodes.len() {
            return Err(EvalError::SheetMetal("the chain has no base flange".into()));
        }
        at = &nodes.get(parent).ok_or(EvalError::MissingNode(*parent))?.op;
    }
    chain.reverse();
    Ok(chain)
}

/// Build the part that ends in `op`.
pub(crate) fn sheet_model(
    op: &CsgOp,
    nodes: &HashMap<NodeId, Node>,
) -> Result<SheetMetalModel, EvalError> {
    let chain = sheet_chain(op, nodes)?;
    if let Some(hem) = chain.iter().find(|op| op["type"] == "Hem") {
        // Refused here, where it is still known which op the designer wrote.
        return Err(EvalError::SheetMetal(format!(
            "sheet-metal hem (panel {}, edge {}): the folded-solid builder cannot construct a \
             180° fold — its bend construction degenerates as the two panel planes become \
             parallel. Its flat pattern is refused too, because it can't be folded back up and \
             checked",
            hem["panelId"], hem["edgeIndex"]
        )));
    }
    let chain = Value::from(chain).to_string();
    vcad_kernel::sheet_json::sheet_metal_model(&chain).map_err(EvalError::SheetMetal)
}

/// A part of a document that can have a flat pattern.
#[derive(Debug, Clone, PartialEq)]
pub struct FlatPart {
    /// Root node.
    pub root: NodeId,
    /// Name to ask for it by.
    pub name: String,
    /// Material key.
    pub material: String,
    /// Drawn with the sheet-metal operations, which set its bends' K-factors.
    pub drawn_as_sheet: bool,
}

/// Every part of `doc`: its visible roots and the part definitions its
/// assembly places.
pub fn flat_parts(doc: &Document) -> Result<Vec<FlatPart>, String> {
    let part = |root: NodeId, name: Option<&String>, material: Option<&String>| {
        let own = || doc.nodes.get(&root).and_then(|n| n.name.as_ref());
        let shape = peel_rigid_placement(root, &doc.nodes).0;
        FlatPart {
            root,
            name: name.or_else(own).cloned().unwrap_or(format!("node {root}")),
            material: material.cloned().unwrap_or_default(),
            drawn_as_sheet: doc.nodes.get(&shape).is_some_and(|n| is_sheet_metal(&n.op)),
        }
    };
    let mut parts: Vec<FlatPart> = doc
        .roots
        .iter()
        .filter(|r| r.visible != Some(false))
        .map(|r| part(r.root, None, Some(&r.material)))
        .collect();
    let placed = doc.instances.iter().flatten();
    let mut ids: Vec<&String> = placed.clone().map(|i| &i.part_def_id).collect();
    ids.sort();
    ids.dedup();
    for id in ids {
        let Some(def) = doc.part_defs.as_ref().and_then(|d| d.get(id)) else {
            continue;
        };
        let scaled = |t: &vcad_ir::Transform3D| t.scale != vcad_ir::Vec3::new(1.0, 1.0, 1.0);
        let mut here = placed.clone().filter(|i| i.part_def_id == *id);
        if here.any(|i| i.transform.as_ref().is_some_and(scaled)) {
            return Err(format!(
                "part '{id}' is scaled where it is placed, so its flat pattern would have \
                 another size; draw it at its real size"
            ));
        }
        let name = def.name.as_ref().or(Some(id));
        let part = part(def.root, name, def.default_material.as_ref());
        if !parts.iter().any(|p| p.root == part.root) {
            parts.push(part);
        }
    }
    Ok(parts)
}

/// The checked flat pattern of one of [`flat_parts`].
///
/// A part drawn as sheet metal is unfolded from its own operations, any other
/// one from its solid. `k_factor` is for solids: the bends of a part drawn as
/// sheet metal have their own. `side` is the side a plate without bends is drawn
/// from; +Z if not given.
pub fn flat_pattern(
    doc: &Document,
    part: &FlatPart,
    k_factor: Option<f64>,
    side: Option<[f64; 3]>,
) -> Result<SheetExport, String> {
    let side = side.map(|[x, y, z]| vcad_kernel::vcad_kernel_math::Vec3::new(x, y, z));
    let (doc, _) = crate::resolve::resolve_document_cloned(doc).map_err(|e| e.to_string())?;
    let shape = peel_rigid_placement(part.root, &doc.nodes).0;
    let node = doc.nodes.get(&shape).ok_or("the part's node is missing")?;
    if is_sheet_metal(&node.op) {
        if k_factor.is_some() {
            return Err(
                "this part is drawn as sheet metal, so each bend has its own K-factor: set it \
                 there (the k of sheet-edge-flange-at)"
                    .into(),
            );
        }
        let model = sheet_model(&node.op, &doc.nodes).map_err(|e| e.to_string())?;
        let mut out = export_sheet_model(model, side)?;
        let chain = sheet_chain(&node.op, &doc.nodes).map_err(|e| e.to_string())?;
        // The model's bends are in the order of the flanges that make them.
        let flanges: Vec<&Value> = chain
            .iter()
            .filter(|op| op["type"] == "EdgeFlange")
            .collect();
        let shop = chain[0]["shopProfile"].as_str();
        for bend in &mut out.bends {
            let given = flanges.get(bend.id).is_some_and(|f| !f["radius"].is_null());
            bend.radius_source = match (shop, given) {
                (Some(id), _) => format!("shop:{id}"),
                (None, true) => "given in the part".into(),
                (None, false) => "not given, so the sheet's thickness".into(),
            };
        }
        if let Some(id) = shop {
            let shop = shop_catalog(id).map_err(|e| e.to_string())?;
            let shop = shop.shop_profile_for(&out.material, out.thickness);
            out.shop_hole_limit = Some((shop.name, shop.min_hole_to_bend_mm));
        }
        return Ok(out);
    }
    let mut one = doc.clone();
    one.roots = vec![vcad_ir::SceneEntry {
        root: part.root,
        material: part.material.clone(),
        visible: None,
    }];
    let solids =
        crate::checked::evaluate_root_solids_with_sheet_metal(&one).map_err(|e| e.to_string())?;
    let solid = solids.first().and_then(|r| r.solid.as_ref());
    let solid = solid.ok_or("the part has no solid to unfold")?;
    if let Some(why) = solids.first().and_then(|r| r.empty.as_ref()) {
        return Err(format!("the part is empty: {why}"));
    }
    export_sheet_solid(solid, &part.material, k_factor, side)
}
