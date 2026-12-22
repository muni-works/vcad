//! Why a root evaluated to no geometry.
//!
//! A boolean may leave nothing, and that is a valid solid, so nothing in the
//! evaluator fails. A reporter still has to say the part is missing. The
//! reason states facts only: which node came out empty and which of its
//! inputs had geometry. It does not guess the cause.

use std::collections::HashMap;

use vcad_ir::NodeId;
use vcad_kernel::Solid;

/// Prefix of the reason for a root that is empty although the inputs of the
/// operation that emptied it all have geometry.
pub const EMPTY_RESULT: &str = "empty result: ";

/// Prefix of the reason for a root that is empty because an input was.
pub const EMPTY_INPUTS: &str = "empty result (empty inputs): ";

/// Does `s` hold no geometry? Reads topology only: a boolean that removes
/// everything returns a B-rep whose shells have no faces, which
/// [`Solid::is_empty`] does not report as empty.
pub fn has_no_geometry(s: &Solid) -> bool {
    if s.is_empty() {
        return true;
    }
    let Some(b) = s.brep() else {
        return false;
    };
    let t = &b.topology;
    let Some(solid) = t.solids.get(b.solid_id) else {
        return true;
    };
    std::iter::once(solid.outer_shell)
        .chain(solid.void_shells.iter().copied())
        .all(|sh| t.shells.get(sh).is_none_or(|shell| shell.faces.is_empty()))
}

struct Tracer<'a> {
    nodes: &'a HashMap<NodeId, vcad_ir::Node>,
    cache: &'a HashMap<NodeId, Option<Solid>>,
}

impl Tracer<'_> {
    fn is_empty(&self, id: NodeId) -> bool {
        self.cache
            .get(&id)
            .is_some_and(|s| s.as_ref().is_none_or(has_no_geometry))
    }

    /// The evaluated solids feeding `id`. A child with no cache entry was
    /// folded into its parent (a batched boolean chain), so its own inputs
    /// stand in for it; a sketch has none and drops out.
    fn inputs(&self, id: NodeId) -> Vec<NodeId> {
        let children = |id: NodeId| {
            self.nodes
                .get(&id)
                .map(|n| n.op.child_ids())
                .unwrap_or_default()
        };
        let mut out = Vec::new();
        let mut stack = children(id);
        stack.reverse();
        while let Some(c) = stack.pop() {
            if self.cache.contains_key(&c) {
                if !out.contains(&c) {
                    out.push(c);
                }
            } else {
                stack.extend(children(c).into_iter().rev());
            }
        }
        out
    }

    /// Step from an empty node through transforms and other one-input nodes
    /// to the node that decides the matter.
    fn decisive(&self, mut id: NodeId) -> NodeId {
        while let [only] = self.inputs(id)[..] {
            if !self.is_empty(only) {
                break;
            }
            id = only;
        }
        id
    }

    fn label(&self, id: NodeId) -> String {
        let Some(n) = self.nodes.get(&id) else {
            return format!("node {id}");
        };
        let op = crate::evaluate::op_name(&n.op);
        match &n.name {
            Some(name) => format!("node {id} '{name}' ({op})"),
            None => format!("node {id} ({op})"),
        }
    }

    fn labels(&self, ids: &[NodeId]) -> String {
        ids.iter()
            .map(|&i| self.label(i))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The reason `root`, known to have come out empty, has no geometry. `cache`
/// must be the one `root` was evaluated with.
pub(crate) fn empty_reason(
    root: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &HashMap<NodeId, Option<Solid>>,
) -> String {
    let t = Tracer { nodes, cache };
    let split = |id| {
        t.inputs(id)
            .into_iter()
            .partition::<Vec<_>, _>(|&i| t.is_empty(i))
    };
    let origin = |id| match split(id).1 {
        full if full.is_empty() => format!("{} produced no geometry", t.label(id)),
        full => format!(
            "{} left no geometry; its inputs with geometry: {}",
            t.label(id),
            t.labels(&full)
        ),
    };

    let at = t.decisive(root);
    let (empty, full) = split(at);
    let Some(&first) = empty.first() else {
        return format!("{EMPTY_RESULT}{}", origin(at));
    };
    // Follow the empty inputs down to where the geometry was first lost.
    let mut source = t.decisive(first);
    while let Some(&next) = split(source).0.first() {
        source = t.decisive(next);
    }
    let full = match full.is_empty() {
        true => "none".to_string(),
        false => t.labels(&full),
    };
    format!(
        "{EMPTY_INPUTS}{} has inputs with no geometry: {}; its inputs with geometry: {full}. \
         First lost at: {}",
        t.label(at),
        t.labels(&empty),
        origin(source)
    )
}

/// Refuse a STEP export that would contain an empty root, naming each. An
/// empty solid serializes as a shell with no faces: an invalid part, and
/// nothing in the file says it is missing.
pub fn refuse_empty_roots(roots: &[crate::RootSolid]) -> Result<(), String> {
    let empty: Vec<&str> = roots.iter().filter_map(|r| r.empty.as_deref()).collect();
    if empty.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} of {} part(s) have no geometry; nothing exported:\n  {}",
        empty.len(),
        roots.len(),
        empty.join("\n  ")
    ))
}
