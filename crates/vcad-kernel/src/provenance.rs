//! Representation-loss provenance: *when* a solid stopped being a real
//! B-rep, and *which operation* did it.
//!
//! # Why this exists
//!
//! `Solid::to_step` fails with `StepExportError::NotBRep` — "B-rep data
//! lost after boolean operations". That message describes only the
//! narrowest of three degradations, and it arrives at export time, which
//! may be dozens of operations after the loss.
//!
//! There are actually three tiers, and the middle one was completely
//! invisible:
//!
//! | Tier | `can_export_step()` | What STEP export writes |
//! |---|---|---|
//! | [`SolidFidelity::Analytic`] | `true` | Real Plane/Cylinder/Cone/Sphere/Torus faces |
//! | [`SolidFidelity::TriangleSoup`] | **`true`** | Thousands of one-triangle planar facets |
//! | [`SolidFidelity::MeshOnly`] | `false` | Nothing — `NotBRep` |
//!
//! The middle row is the one that bites. `vcad_kernel_booleans::BooleanResult`
//! has a single variant, `BRep`: every mesh-CSG fallback is re-wrapped as a
//! triangle-soup B-rep by `mesh_to_brep`. Such a result is topologically
//! valid, so `can_export_step()` returns `true`, STEP export succeeds, and
//! the fabricator receives a faceted approximation of what the model says
//! is a Ø12 H7 bore. Nothing in the pipeline said a word.
//!
//! Worse, the loss is *contagious*: `boolean_op` routes any triangle-soup
//! operand straight to the mesh fallback, so one degradation converts every
//! downstream boolean on that branch.
//!
//! This module records each loss at the point it happens. See
//! [`Solid::fidelity`](crate::Solid::fidelity),
//! [`Solid::why_not_brep`](crate::Solid::why_not_brep) and
//! [`Solid::degradations`](crate::Solid::degradations).

use vcad_kernel_booleans::{BooleanError, DegradeReason};

/// How faithfully a [`Solid`](crate::Solid) still represents its geometry.
///
/// Ordered worst-last, so `max` over a set of operands gives the worst
/// fidelity present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SolidFidelity {
    /// No geometry.
    Empty,
    /// A true B-rep: faces carry their analytic surfaces. STEP, ray
    /// tracing, fillets, drafting projections and DFM all work properly.
    Analytic,
    /// A B-rep in name only — hundreds or thousands of one-triangle planar
    /// faces produced by the mesh-CSG fallback. `can_export_step()` still
    /// returns `true`; the STEP is facet soup, fillets have no edges worth
    /// blending, and every subsequent boolean is forced down the mesh path.
    TriangleSoup,
    /// No B-rep at all. STEP export fails with `NotBRep`.
    MeshOnly,
}

impl SolidFidelity {
    /// Stable identifier, for reports and serialization.
    pub fn as_str(self) -> &'static str {
        match self {
            SolidFidelity::Empty => "empty",
            SolidFidelity::Analytic => "analytic",
            SolidFidelity::TriangleSoup => "triangle-soup",
            SolidFidelity::MeshOnly => "mesh-only",
        }
    }

    /// Does this fidelity still support the B-rep-dependent downstream
    /// features (meaningful STEP, ray tracing, fillets, drafting)?
    pub fn is_brep(self) -> bool {
        matches!(self, SolidFidelity::Analytic | SolidFidelity::Empty)
    }
}

impl std::fmt::Display for SolidFidelity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What kind of representation loss occurred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LossKind {
    /// The boolean *succeeded* but returned triangle soup from the
    /// mesh-CSG fallback. The geometry is right; the representation is not.
    /// This is the invisible case — `try_union` and friends return `Ok`.
    BooleanFallback(DegradeReason),
    /// The boolean *failed* and a union merged the two tessellations into
    /// a mesh-only solid. Note this is a mesh *concatenation*, not a CSG
    /// union: interior surfaces are retained.
    BooleanFailedMeshMerge(String),
    /// The boolean *failed* and the cut or overlap was silently skipped —
    /// `difference`/`intersection` return the target unchanged. The
    /// geometry is wrong, not merely coarse.
    BooleanFailedNoOp(String),
    /// The cut is proven missing, from the exact cut and from the mesh cut
    /// ([`BooleanError::LostCut`]). The target came back unchanged; document
    /// evaluation refuses such a part.
    LostCut,
    /// Two different closed solids came out, and nothing settled which one is
    /// right ([`BooleanError::Unsettled`]). Document evaluation refuses such a
    /// part.
    Unsettled,
    /// An operand was already mesh-only, so the two meshes were
    /// concatenated. For `Union` that is crude; for `Difference` and
    /// `Intersection` the result is *geometrically wrong* — the operation
    /// was not performed at all.
    MeshOperandConcat,
    /// The solid was constructed from a triangle mesh and never had a
    /// B-rep (mesh import, topology optimization).
    MeshSource,
    /// The difference *succeeded* and kept its analytic surfaces, but the
    /// result provably still holds material inside the region the cut
    /// should have emptied, and no mesh fallback could replace it. The
    /// representation is fine; the geometry is wrong.
    BooleanMissedCut,
}

impl LossKind {
    /// Stable identifier, for reports and serialization.
    pub fn as_str(&self) -> &'static str {
        match self {
            LossKind::BooleanFallback(_) => "boolean-fallback",
            LossKind::BooleanFailedMeshMerge(_) => "boolean-failed-mesh-merge",
            LossKind::BooleanFailedNoOp(_) => "boolean-failed-no-op",
            LossKind::LostCut => "lost-cut",
            LossKind::Unsettled => "unsettled",
            LossKind::MeshOperandConcat => "mesh-operand-concat",
            LossKind::MeshSource => "mesh-source",
            LossKind::BooleanMissedCut => "boolean-missed-cut",
        }
    }

    /// The fidelity a solid drops to when this loss occurs.
    pub fn resulting_fidelity(&self) -> SolidFidelity {
        match self {
            LossKind::BooleanFallback(_) => SolidFidelity::TriangleSoup,
            // The B-rep survived: only the geometry is wrong.
            LossKind::BooleanMissedCut => SolidFidelity::Analytic,
            _ => SolidFidelity::MeshOnly,
        }
    }

    /// Is the *geometry* wrong, as opposed to merely coarsely represented?
    ///
    /// A fallback still computes the right solid. A skipped cut does not.
    pub fn is_wrong_geometry(&self) -> bool {
        matches!(
            self,
            LossKind::BooleanFailedNoOp(_)
                | LossKind::LostCut
                | LossKind::Unsettled
                | LossKind::MeshOperandConcat
                | LossKind::BooleanFailedMeshMerge(_)
                | LossKind::BooleanMissedCut
        )
    }
}

impl std::fmt::Display for LossKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LossKind::BooleanFallback(r) => {
                write!(f, "fell back to the mesh boolean: {r}")
            }
            LossKind::BooleanFailedMeshMerge(e) => write!(
                f,
                "the boolean failed and the operands were merged as meshes ({e})"
            ),
            LossKind::BooleanFailedNoOp(e) => write!(
                f,
                "the boolean failed and the operation was skipped entirely, \
                 leaving the target unchanged ({e})"
            ),
            LossKind::LostCut => write!(f, "the cut is missing: {}", BooleanError::LostCut),
            LossKind::Unsettled => write!(f, "{}", BooleanError::Unsettled),
            LossKind::MeshOperandConcat => write!(
                f,
                "an operand was mesh-only, so the meshes were concatenated \
                 instead of the boolean being performed"
            ),
            LossKind::MeshSource => write!(f, "the solid was built from a mesh, not a B-rep"),
            LossKind::BooleanMissedCut => write!(
                f,
                "the cut was missed: material the tool should have removed is still \
                 present, and no fallback could produce a sound replacement"
            ),
        }
    }
}

/// One representation loss, recorded where it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DegradeEvent {
    /// The operation responsible: `"union"`, `"difference"`,
    /// `"intersection"`, `"shell"`, `"from_mesh"`, …
    pub op: String,
    /// The document node this operation came from, when the caller
    /// attributed it via [`Solid::attribute_to`](crate::Solid::attribute_to).
    /// This is the field a caller restructuring a model actually needs.
    pub node: Option<String>,
    /// The two shapes that met, each with its faces, its size and its place at
    /// that step, in mm. `None` when the operation had no two operands, or
    /// when an operand had lost its exact form before.
    pub between: Option<(String, String)>,
    /// What was lost.
    pub kind: LossKind,
}

impl DegradeEvent {
    /// Record a loss with no node attribution yet.
    pub fn new(op: impl Into<String>, kind: LossKind) -> Self {
        Self {
            op: op.into(),
            node: None,
            between: None,
            kind,
        }
    }
}

impl std::fmt::Display for DegradeEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}`", self.op)?;
        if let Some(n) = &self.node {
            write!(f, " (node {n})")?;
        }
        if let Some((a, b)) = &self.between {
            write!(f, " of {a} and {b}")?;
        }
        write!(f, ": {}", self.kind)
    }
}

/// A solid in a few words, for a person looking for it in their model: "a ball
/// of radius 8 around (20, 20, 10)", "a body with 6 flat faces, 4 x 4 x 20 mm
/// from (18, 18, 12)".
pub(crate) fn describe(solid: &crate::Solid) -> String {
    use vcad_kernel_geom::{SphereSurface, SurfaceKind};
    let num = |v: f64| {
        let r = (v * 100.0).round() / 100.0;
        // No "-0".
        format!("{}", if r == 0.0 { 0.0 } else { r })
    };
    let at = |p: [f64; 3]| format!("({}, {}, {})", num(p[0]), num(p[1]), num(p[2]));

    let mut counts = [0usize; 6];
    let mut faces = String::from("a body");
    if let Some(brep) = solid.as_brep() {
        let surfaces = || {
            let faces = brep.topology.faces.values();
            faces.map(|f| &brep.geometry.surfaces[f.surface_index])
        };
        let mut all = surfaces();
        if let (Some(only), None) = (all.next(), all.next()) {
            if let Some(ball) = only.as_any().downcast_ref::<SphereSurface>() {
                let c = ball.center;
                return format!(
                    "a ball of radius {} around {}",
                    num(ball.radius),
                    at([c.x, c.y, c.z])
                );
            }
        }
        for s in surfaces() {
            counts[match s.surface_type() {
                SurfaceKind::Plane => 0,
                SurfaceKind::Cylinder => 1,
                SurfaceKind::Cone => 2,
                SurfaceKind::Sphere => 3,
                SurfaceKind::Torus => 4,
                SurfaceKind::BSpline | SurfaceKind::Bilinear => 5,
            }] += 1;
        }
        let kinds = ["flat", "cylinder", "cone", "ball", "ring", "free-form"];
        let parts: Vec<String> = (counts.iter().zip(kinds))
            .filter(|(n, _)| **n > 0)
            .map(|(n, kind)| format!("{n} {kind} face{}", if *n == 1 { "" } else { "s" }))
            .collect();
        faces = format!("a body with {}", parts.join(", "));
    }
    let (lo, hi) = solid.bounding_box();
    format!(
        "{faces}, {} x {} x {} mm from {}",
        num(hi[0] - lo[0]),
        num(hi[1] - lo[1]),
        num(hi[2] - lo[2]),
        at(lo)
    )
}

/// Build a `LossKind` for a failed boolean, distinguishing the union path
/// (mesh merge) from the difference/intersection path (silent no-op).
pub(crate) fn failed_boolean_kind(op_is_union: bool, err: &BooleanError) -> LossKind {
    match err {
        BooleanError::LostCut => return LossKind::LostCut,
        BooleanError::Unsettled => return LossKind::Unsettled,
        _ => {}
    }
    let msg = err.to_string();
    if op_is_union {
        LossKind::BooleanFailedMeshMerge(msg)
    } else {
        LossKind::BooleanFailedNoOp(msg)
    }
}
