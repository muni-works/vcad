//! Lint: a two-operand `Difference` that came out empty.
//!
//! The finding is the empty result. It has two possible causes:
//!
//! * **Operand order.** Loon's booleans are subject-last: `[difference A B]`
//!   is B − A. `[difference part tool]` around a tool the part encloses asks
//!   for tool − part, which is empty (rose#37).
//! * **A kernel failure.** The cut should have left material and the boolean
//!   lost it. Advising a swap here would hide the bug.
//!
//! One direction can be proved cheaply. If any corner of the subject lies
//! outside the tool, the true result is not empty, so the kernel is at fault
//! (see [`subject_reaches_outside`]). The converse proves nothing: with no
//! such corner found, the warning names both causes and does not pick one.
//!
//! Detection is structural: no volumes, no tessellation. It reads the solids
//! the evaluation already cached for the node and its two operands, and fires
//! only when both operands have geometry and the result has none.
//!
//! Only plain two-operand differences are checked. A left-leaning chain
//! (`[difference a b s]`, or a pipe of several cuts) is evaluated as one
//! batched cut and is clearly deliberate about which operand is the subject.

use std::collections::{HashMap, HashSet};

use vcad_ir::{CsgOp, NodeId};
use vcad_kernel::vcad_kernel_math::{Point3, Vec3};
use vcad_kernel::vcad_kernel_primitives::BRepSolid;
use vcad_kernel::Solid;
use vcad_kernel_geom::SurfaceKind;
use vcad_kernel_topo::{Face, FaceId};

use crate::empty_root::has_no_geometry;

/// Prefix on every warning this lint emits, so a reporter can tell it apart
/// from the wrong-geometry warnings recorded by the kernel itself.
pub const EMPTY_DIFFERENCE: &str = "empty difference";

const RULE: &str = "[difference A B] = B − A (subject last); for A − B write [difference B A]";

/// How far (mm) a subject corner must clear the tool to count as outside it:
/// well above boolean tolerances, so a sliver the kernel may legitimately
/// drop is never called a failure.
const CLEARANCE: f64 = 1e-3;

/// Tool face normals tried by [`subject_reaches_outside`]. Bounds the cost
/// on faceted tools; trying fewer directions can only miss a proof.
const MAX_DIRECTIONS: usize = 256;

/// The faces bounding `b`, reached through its shells (the arena may also
/// hold leftovers of earlier operations).
fn faces(b: &BRepSolid) -> impl Iterator<Item = &Face> {
    let t = &b.topology;
    t.solids
        .get(b.solid_id)
        .into_iter()
        .flat_map(|s| std::iter::once(s.outer_shell).chain(s.void_shells.iter().copied()))
        .filter_map(|sh| t.shells.get(sh))
        .flat_map(|sh| sh.faces.iter())
        .filter_map(|f: &FaceId| t.faces.get(*f))
}

fn corners(b: &BRepSolid) -> Vec<Point3> {
    let t = &b.topology;
    faces(b)
        .flat_map(|f| std::iter::once(f.outer_loop).chain(f.inner_loops.iter().copied()))
        .flat_map(|l| t.loop_vertices(l))
        .map(|v| t.vertices[v].point)
        .collect()
}

/// Proof that subject − tool cannot be empty: some corner of the subject lies
/// beyond every corner of the tool along one of the tool's face normals.
///
/// Sound only for a tool with planar faces throughout, whose corners bound
/// it; any other tool returns `false`. `false` means "not proved", never
/// "the subject is inside the tool".
fn subject_reaches_outside(subject: &Solid, tool: &Solid) -> bool {
    let (Some(subject), Some(tool)) = (subject.brep(), tool.brep()) else {
        return false;
    };
    let surfaces = &tool.geometry.surfaces;
    if faces(tool).any(|f| surfaces[f.surface_index].surface_type() != SurfaceKind::Plane) {
        return false;
    }
    let (points, hull) = (corners(subject), corners(tool));
    if hull.is_empty() {
        return false;
    }
    let extent = |pts: &[Point3], n: Vec3| {
        pts.iter()
            .map(|p| (*p - Point3::origin()).dot(n))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), d| {
                (lo.min(d), hi.max(d))
            })
    };
    faces(tool).take(MAX_DIRECTIONS).any(|f| {
        let uv = vcad_kernel::vcad_kernel_math::Point2::new(0.0, 0.0);
        let n: Vec3 = *surfaces[f.surface_index].normal(uv).as_ref();
        let ((s_lo, s_hi), (t_lo, t_hi)) = (extent(&points, n), extent(&hull, n));
        s_hi > t_hi + CLEARANCE || s_lo < t_lo - CLEARANCE
    })
}

fn describe(id: NodeId, nodes: &HashMap<NodeId, vcad_ir::Node>) -> String {
    match nodes.get(&id) {
        Some(n) => {
            let op = crate::evaluate::op_name(&n.op);
            match &n.name {
                Some(name) => format!("node {id} '{name}' ({op})"),
                None => format!("node {id} ({op})"),
            }
        }
        None => format!("node {id}"),
    }
}

/// Warnings for every two-operand `Difference` under `root` whose result is
/// empty although both operands are not. Nodes missing from `cache` (never
/// evaluated, or evaluated as part of a batched chain) are skipped.
pub(crate) fn empty_difference_lints(
    root: NodeId,
    nodes: &HashMap<NodeId, vcad_ir::Node>,
    cache: &HashMap<NodeId, Option<Solid>>,
) -> Vec<String> {
    let solid = |id: &NodeId| cache.get(id).and_then(|s| s.as_ref());
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(node) = nodes.get(&id) else {
            continue;
        };
        stack.extend(node.op.child_ids());
        let CsgOp::Difference { left, right } = &node.op else {
            continue;
        };
        // A chain's subject is itself a Difference: deliberate, skip it.
        if matches!(
            nodes.get(left).map(|n| &n.op),
            Some(CsgOp::Difference { .. })
        ) {
            continue;
        }
        let (Some(result), Some(subject), Some(tool)) = (solid(&id), solid(left), solid(right))
        else {
            continue;
        };
        if has_no_geometry(subject) || has_no_geometry(tool) || !has_no_geometry(result) {
            continue;
        }
        let kernel_failure = subject_reaches_outside(subject, tool);
        let (subject, tool) = (describe(*left, nodes), describe(*right, nodes));
        let name = nodes
            .get(&id)
            .and_then(|n| n.name.as_deref())
            .map(|n| format!(" '{n}'"))
            .unwrap_or_default();
        let cause = if kernel_failure {
            format!(
                "This is a kernel failure, not an operand-order mistake: part of {subject} \
                 lies outside {tool}, so the cut must leave material. Please report it with \
                 this document. (For reference, {RULE}.)"
            )
        } else {
            format!(
                "Either {subject} lies entirely inside {tool}, possibly because the operands \
                 are in the wrong order ({RULE}), or, if the order is right and material \
                 should remain, this may be a kernel failure: please report it with this \
                 document"
            )
        };
        out.push(format!(
            "{EMPTY_DIFFERENCE}: difference node {id}{name} left no geometry, though both \
             operands have some. It computes {subject} − {tool}. {cause}"
        ));
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lint `subject − tool` given an empty result, whatever the kernel would
    /// really compute: the cache is filled by hand, so no boolean runs.
    fn lint_empty(subject: Solid, tool: Solid) -> String {
        let node = |id, op| vcad_ir::Node { id, name: None, op };
        let nodes = HashMap::from([
            (1, node(1, CsgOp::Empty)),
            (2, node(2, CsgOp::Empty)),
            (3, node(3, CsgOp::Difference { left: 1, right: 2 })),
        ]);
        let cache = HashMap::from([
            (1, Some(subject)),
            (2, Some(tool)),
            (3, Some(Solid::empty())),
        ]);
        let mut w = empty_difference_lints(3, &nodes, &cache);
        assert_eq!(w.len(), 1, "{w:?}");
        let w = w.remove(0);
        assert!(w.starts_with(EMPTY_DIFFERENCE) && w.contains(RULE), "{w}");
        w
    }

    fn assert_undecided(w: &str) {
        assert!(w.contains("possibly because the operands"), "{w}");
        assert!(w.contains("may be a kernel failure"), "{w}");
        assert!(w.contains("please report it"), "{w}");
    }

    #[test]
    fn a_subject_reaching_outside_the_tool_is_a_kernel_failure() {
        // A cylinder cut by a tilted half-space through its middle: half of it
        // must survive. The tool's AABB contains the cylinder, so only the
        // tilted face's own normal separates them.
        let subject = Solid::cylinder(6.4, 24.0, 32).translate(0.0, 0.0, -12.0);
        let tool = Solid::cube(100.0, 100.0, 100.0)
            .translate(-50.0, -50.0, -100.0)
            .rotate(0.0, -14.0, 0.0);
        let w = lint_empty(subject, tool);
        assert!(w.contains("This is a kernel failure"), "{w}");
        assert!(w.contains("Please report it"), "{w}");
        assert!(!w.contains("possibly because the operands"), "{w}");
    }

    #[test]
    fn an_enclosed_subject_names_both_causes() {
        let tool = || Solid::cube(50.0, 50.0, 50.0);
        assert_undecided(&lint_empty(
            Solid::cube(5.0, 5.0, 5.0).translate(10.0, 10.0, 10.0),
            tool(),
        ));
        // Flush, or proud by less than the clearance: not proof of anything.
        assert_undecided(&lint_empty(tool(), tool()));
        assert_undecided(&lint_empty(tool().translate(5e-4, 0.0, 0.0), tool()));
    }

    #[test]
    fn a_curved_tool_is_never_judged() {
        // The subject is plainly outside, but a curved tool's corners do not
        // bound it, so the lint must not claim a proof.
        assert_undecided(&lint_empty(
            Solid::cube(5.0, 5.0, 5.0).translate(100.0, 0.0, 0.0),
            Solid::sphere(10.0, 32),
        ));
    }
}
