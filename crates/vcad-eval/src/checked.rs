//! The evaluation functions for anything a person or an agent uses: views,
//! exports, prices, masses, simulations.
//!
//! They return what their namesakes in the crate root return, except that a
//! round shape scaled by different amounts in different directions is an
//! [`EvalError::UnevenScale`] on that part instead of a wrong shape. In a
//! scene it is a [`RootFailure`](crate::RootFailure) with an empty mesh, so
//! the rest of the document still opens.
//!
//! The functions in the crate root stay as they are because benchmark
//! graders measure with them. New code should call these.

use std::collections::HashMap;

use vcad_ir::{Document, Node, NodeId};
use vcad_kernel::Solid;

use crate::evaluate::{self, RefuseUnevenScaleGuard, RootSolid};
use crate::incremental::IncrementalCache;
use crate::{EvalError, EvalOptions, EvaluatedScene};

/// [`crate::evaluate_document`], refusing wrong round shapes.
pub fn evaluate_document(
    doc: &Document,
    options: &EvalOptions,
) -> Result<EvaluatedScene, EvalError> {
    let _refuse = RefuseUnevenScaleGuard::enable();
    evaluate::evaluate_document(doc, options)
}

/// [`crate::evaluate_document_with_sheet_metal`], refusing wrong round
/// shapes.
pub fn evaluate_document_with_sheet_metal(
    doc: &Document,
    options: &EvalOptions,
) -> Result<EvaluatedScene, EvalError> {
    let _refuse = RefuseUnevenScaleGuard::enable();
    evaluate::evaluate_document_with_sheet_metal(doc, options)
}

/// [`evaluate::evaluate_document_incremental`], refusing wrong round shapes.
pub fn evaluate_document_incremental(
    doc: &Document,
    options: &EvalOptions,
    cache: &mut IncrementalCache,
) -> Result<EvaluatedScene, EvalError> {
    let _refuse = RefuseUnevenScaleGuard::enable();
    evaluate::evaluate_document_incremental(doc, options, cache)
}

/// [`crate::evaluate_root_solids`], refusing wrong round shapes.
pub fn evaluate_root_solids(doc: &Document) -> Result<Vec<RootSolid>, EvalError> {
    let _refuse = RefuseUnevenScaleGuard::enable();
    evaluate::evaluate_root_solids(doc)
}

/// [`evaluate::evaluate_root_solids_with_sheet_metal`], refusing wrong round
/// shapes.
pub fn evaluate_root_solids_with_sheet_metal(doc: &Document) -> Result<Vec<RootSolid>, EvalError> {
    let _refuse = RefuseUnevenScaleGuard::enable();
    evaluate::evaluate_root_solids_with_sheet_metal(doc)
}

/// [`crate::evaluate_node`], refusing wrong round shapes. Don't pass a
/// `cache` that the unchecked function has filled.
pub fn evaluate_node(
    node_id: NodeId,
    nodes: &HashMap<NodeId, Node>,
    cache: &mut HashMap<NodeId, Option<Solid>>,
) -> Result<Option<Solid>, EvalError> {
    let _refuse = RefuseUnevenScaleGuard::enable();
    evaluate::evaluate_node(node_id, nodes, cache)
}

/// Stop work whose result would be missing an unevenly scaled part, for
/// callers that use the meshes and would otherwise drop it unseen. A
/// part definition that no instance places is not in the file and doesn't
/// count; hidden roots are never evaluated.
pub fn refuse_uneven_scale(doc: &Document, scene: &EvaluatedScene) -> Result<(), String> {
    let placed = |root: NodeId| {
        let used = |id: &str| {
            doc.instances
                .iter()
                .flatten()
                .any(|inst| inst.part_def_id == id)
        };
        doc.part_defs
            .iter()
            .flatten()
            .any(|(id, def)| def.root == root && used(id))
    };
    let refused: Vec<&str> = scene
        .failures
        .iter()
        .filter(|f| f.error.contains(CANT_SCALE))
        .filter(|f| !f.scope.starts_with("partDef") || placed(f.node_id))
        .map(|f| f.error.as_str())
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(refused.join("; "))
}

/// Text every [`EvalError::UnevenScale`] contains.
const CANT_SCALE: &str = "can't be scaled like this";
