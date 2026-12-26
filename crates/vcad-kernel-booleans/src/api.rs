//! Public API types and entry point for boolean operations.

use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_tessellate::{mesh_surface_deviation, tessellate_brep, TriangleMesh};

use crate::bbox;
use crate::pipeline::{brep_boolean, non_overlapping_boolean, Refused};
use crate::ssi::SsiError;
use crate::validate::{validate_boolean_result, ValidityError};

/// Error from a CSG boolean operation.
///
/// Boolean failures used to be panics deep in the pipeline; in the browser
/// a panic poisons the WASM instance for the rest of the session. They now
/// propagate as values through the 4-stage pipeline (AABB filter → SSI →
/// classification → sewing) so `vcad-kernel-wasm` can surface a clean JS
/// error instead of trapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BooleanError {
    /// Surface-surface intersection failed for a candidate face pair.
    Ssi(SsiError),
    /// The mesh-CSG fallback produced a solid with negative or non-finite
    /// volume. Returned instead of a plausible-looking wrong solid.
    InvalidResult(ValidityError),
    /// The exact cut and the mesh cut both came back without the cut: the
    /// target untouched, or nothing left of it, although the two overlap.
    LostCut,
    /// Two ways of cutting beside a hole gave two different closed solids, and
    /// nothing settled which one is right (see `recut_beside_holes`).
    Unsettled,
    /// The exact result is wrong, and the caller has no use for the mesh
    /// boolean (see [`exact_only`]).
    NotExact,
}

thread_local! {
    /// Whether the caller has no use for the mesh boolean.
    static EXACT_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with booleans failing with [`BooleanError::NotExact`] where they
/// would go to the mesh boolean, or offer to swap a torn exact result for it.
///
/// The mesh boolean of a large part takes far longer than the exact one, for
/// nothing if the caller goes on another way without an exact result.
pub fn exact_only<T>(f: impl FnOnce() -> T) -> T {
    /// Puts the setting back, also when `f` panics.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            EXACT_ONLY.with(|on| on.set(self.0));
        }
    }
    let _restore = Restore(EXACT_ONLY.with(|on| on.replace(true)));
    f()
}

impl std::fmt::Display for BooleanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BooleanError::Ssi(e) => write!(f, "boolean operation failed: {e}"),
            BooleanError::InvalidResult(e) => {
                write!(f, "boolean operation produced an invalid solid: {e}")
            }
            BooleanError::LostCut => write!(
                f,
                "the tool overlaps the part, but neither the exact nor the mesh cut removed it"
            ),
            BooleanError::NotExact => write!(f, "the boolean has no exact result"),
            BooleanError::Unsettled => write!(
                f,
                "cutting beside a hole gave two different solids, and the mesh boolean \
                 did not settle which one is right"
            ),
        }
    }
}

impl std::error::Error for BooleanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BooleanError::Ssi(e) => Some(e),
            BooleanError::InvalidResult(_)
            | BooleanError::LostCut
            | BooleanError::Unsettled
            | BooleanError::NotExact => None,
        }
    }
}

impl From<SsiError> for BooleanError {
    fn from(e: SsiError) -> Self {
        BooleanError::Ssi(e)
    }
}

/// CSG boolean operation type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BooleanOp {
    /// Union: combine both solids.
    Union,
    /// Difference: subtract the tool from the target.
    Difference,
    /// Intersection: keep only the overlapping region.
    Intersection,
}

/// Result of a boolean operation.
///
/// Always a B-rep solid. Cases that previously fell back to a mesh-only
/// result (e.g. the perpendicular equal-radius cylinder Steinmetz path) now
/// reconstruct topology from the tessellated mesh so that downstream
/// features that depend on B-rep (DFM, STEP export, direct ray tracing,
/// fillets, drafting projections) continue to work.
#[derive(Debug, Clone)]
pub enum BooleanResult {
    /// B-rep result.
    BRep(Box<BRepSolid>),
}

impl BooleanResult {
    /// Get the triangle mesh by tessellating the B-rep.
    pub fn to_mesh(&self, segments: u32) -> TriangleMesh {
        match self {
            BooleanResult::BRep(brep) => {
                let mut mesh = tessellate_brep(brep.as_ref(), segments);
                repair_export_mesh(brep.as_ref(), &mut mesh);
                mesh
            }
        }
    }

    /// Get a reference to the BRep solid.
    pub fn as_brep(&self) -> Option<&BRepSolid> {
        match self {
            BooleanResult::BRep(brep) => Some(brep.as_ref()),
        }
    }

    /// Convert to BRepSolid, consuming self.
    pub fn into_brep(self) -> Option<BRepSolid> {
        match self {
            BooleanResult::BRep(brep) => Some(*brep),
        }
    }
}

/// How faithfully a boolean result is carried by analytic surfaces.
///
/// [`BooleanResult`] is *always* a `BRep`, so "is it a B-rep?" no longer
/// separates a real result from a degraded one. Every mesh fallback is
/// re-wrapped as a triangle-soup B-rep by [`crate::mesh::mesh_to_brep`] —
/// topologically valid, but every face is a one-triangle `Plane`. Such a
/// solid still passes `Solid::can_export_step()` and still exports STEP;
/// it just exports thousands of facets instead of the cylinder, sphere or
/// cone the model was authored from. This enum is the signal that
/// distinguishes the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fidelity {
    /// The B-rep pipeline produced the result; faces carry their analytic
    /// surfaces (Plane, Cylinder, Cone, Sphere, Torus, NURBS).
    Analytic,
    /// The result came from the mesh-CSG fallback and was re-wrapped as a
    /// triangle-soup B-rep. Analytic surfaces are lost.
    TriangleSoup,
}

impl Fidelity {
    /// Stable identifier, for reports and serialization.
    pub fn as_str(self) -> &'static str {
        match self {
            Fidelity::Analytic => "analytic",
            Fidelity::TriangleSoup => "triangle-soup",
        }
    }
}

/// Why a boolean dropped from analytic surfaces to triangle soup.
///
/// One variant per fallback site in [`boolean_op_reported`]. These are not
/// errors — each one produced a *usable* solid — but each one is a point
/// where the model stopped being a B-rep in any useful sense, and a caller
/// restructuring a design to avoid the loss needs to know which fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradeReason {
    /// An operand was *already* triangle soup (a prior fallback, chained).
    /// The B-rep pipeline is skipped entirely — it gains nothing from
    /// anonymous triangles and its face-pair stages scale quadratically.
    /// Degradation is therefore contagious: one fallback poisons every
    /// downstream boolean on that branch.
    SoupOperand,
    /// An operand was a dense faceted polyhedron (e.g. a ruled loft of
    /// dense polyline sections): hundreds of planar quads and nothing
    /// analytic to preserve. The B-rep pipeline is skipped for the mesh
    /// boolean, which is exact on planar input and orders of magnitude
    /// faster than face-pair SSI at that face count.
    FacetedOperand,
    /// An operand was a dense faceted polyhedron, and too many lines of the
    /// other part cross a single face to cut it exactly.
    CrowdedFace {
        /// Pairs of faces that meet on the most crowded face.
        lines: usize,
    },
    /// The B-rep result had negative or non-finite volume — provably wrong,
    /// since a bounded solid always has positive volume.
    InvertedVolume,
    /// The arrangement was flagged unrepresentable *and* the B-rep result's
    /// volume disagreed grossly with what the operands imply.
    VolumeDisagreement,
    /// A Difference removed no volume at all from a subtrahend it
    /// demonstrably overlaps — a silently skipped cut.
    DifferenceRemovedNothing,
    /// A spherical face needed splitting by intersecting circles, which the
    /// cap splitter cannot partition. The pipeline reports this from the
    /// inside rather than returning the uncut operand.
    SphereArrangement,
    /// The B-rep result was sound but *cracked* (open edges) on an
    /// arrangement already declared unrepresentable, and the mesh fallback
    /// was watertight and agreed on volume. Analytic surfaces were traded
    /// for watertightness.
    WatertightnessSwap,
    /// A Difference's B-rep result still held material inside the region
    /// the cut was supposed to empty (the missed-cut probe), so it was
    /// provably the wrong solid; the mesh result — which empties that
    /// region and is cleaner — was taken instead.
    MissedCut,
}

impl DegradeReason {
    /// Stable identifier, for reports and serialization.
    pub fn as_str(self) -> &'static str {
        match self {
            DegradeReason::SoupOperand => "soup-operand",
            DegradeReason::FacetedOperand => "faceted-operand",
            DegradeReason::CrowdedFace { .. } => "crowded-face",
            DegradeReason::InvertedVolume => "inverted-volume",
            DegradeReason::VolumeDisagreement => "volume-disagreement",
            DegradeReason::DifferenceRemovedNothing => "difference-removed-nothing",
            DegradeReason::SphereArrangement => "sphere-arrangement",
            DegradeReason::WatertightnessSwap => "watertightness-swap",
            DegradeReason::MissedCut => "missed-cut",
        }
    }
}

impl std::fmt::Display for DegradeReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let msg = match self {
            DegradeReason::CrowdedFace { lines } => {
                return write!(
                    f,
                    "one face is crossed by {lines} lines, too many to cut it exactly"
                );
            }
            DegradeReason::SoupOperand => {
                "an operand was already triangle soup from an earlier fallback"
            }
            DegradeReason::FacetedOperand => {
                "an operand was a dense faceted polyhedron with no analytic surfaces"
            }
            DegradeReason::InvertedVolume => "the B-rep result had negative or non-finite volume",
            DegradeReason::VolumeDisagreement => {
                "the B-rep result's volume disagreed grossly with the operands"
            }
            DegradeReason::DifferenceRemovedNothing => {
                "the difference removed no volume from an overlapping subtrahend"
            }
            DegradeReason::SphereArrangement => {
                "a spherical face needed splitting by intersecting circles"
            }
            DegradeReason::WatertightnessSwap => {
                "the B-rep result was cracked and the watertight mesh result was taken instead"
            }
            DegradeReason::MissedCut => {
                "the B-rep difference left material the cut should have removed; \
                 the mesh result was taken instead"
            }
        };
        write!(f, "{msg}")
    }
}

/// What a single boolean operation did to the representation.
///
/// Returned alongside the result by [`boolean_op_reported`]. `boolean_op`
/// discards it, which is why degradation used to be invisible until STEP
/// export several operations later.
#[derive(Debug, Clone)]
pub struct BooleanReport {
    /// The operation performed.
    pub op: BooleanOp,
    /// Whether the result kept its analytic surfaces.
    pub fidelity: Fidelity,
    /// Which fallback fired, when `fidelity` is `TriangleSoup`.
    pub reason: Option<DegradeReason>,
    /// The arrangement was flagged as one the splitters provably cannot
    /// represent. This is a *capability declaration*, not a verdict — a
    /// flagged arrangement often still comes out analytic and correct.
    pub flagged_unrepresentable: bool,
    /// Unpaired directed edges in the result's tessellation. Advisory
    /// only: known-good results score 3 and 64, so no threshold separates
    /// good from bad (see [`crate::mesh_report`]).
    pub open_edges: usize,
    /// Undirected edges in the result's tessellation shared by MORE than
    /// two triangles — doubled or overlapping surface, which a slicer
    /// reports as non-manifold and auto-repairs by filling (a printed
    /// rotor came back with its shaft bore solid).
    ///
    /// Advisory in the same way `open_edges` is, and for the same reason:
    /// measured over this crate's catalogue, known-good results score up
    /// to 13. What it adds is VISIBILITY — `open_edges` is a net directed
    /// count, so it cancels to zero on a doubled surface and cannot see
    /// this class at all. A large count is worth investigating; a small
    /// one is seam noise.
    pub overused_edges: usize,
    /// Face count of the result B-rep. A four-digit count with
    /// `fidelity == TriangleSoup` is the signature of soup.
    pub faces: usize,
    /// The result is the **wrong solid**: a Difference whose B-rep result
    /// provably kept material inside the region the cut should have
    /// emptied (the missed-cut probe fired) and no mesh fallback was sound
    /// enough to replace it. The representation is still analytic, so
    /// `fidelity` cannot say this — callers must not ship it silently.
    pub missed_cut: bool,
}

impl BooleanReport {
    fn analytic(op: BooleanOp) -> Self {
        Self {
            op,
            fidelity: Fidelity::Analytic,
            reason: None,
            flagged_unrepresentable: false,
            open_edges: 0,
            overused_edges: 0,
            faces: 0,
            missed_cut: false,
        }
    }

    fn degraded(op: BooleanOp, reason: DegradeReason) -> Self {
        Self {
            op,
            fidelity: Fidelity::TriangleSoup,
            reason: Some(reason),
            flagged_unrepresentable: false,
            open_edges: 0,
            overused_edges: 0,
            faces: 0,
            missed_cut: false,
        }
    }

    /// Did this operation lose the analytic surfaces?
    pub fn degraded_p(&self) -> bool {
        self.fidelity == Fidelity::TriangleSoup
    }

    fn with_result(mut self, result: &BooleanResult) -> Self {
        let BooleanResult::BRep(brep) = result;
        self.faces = brep.topology.faces.len();
        self
    }
}

/// Perform a CSG boolean operation on two B-rep solids.
///
/// Uses a B-rep classification pipeline:
/// 1. AABB filter to check for overlap
/// 2. Classify each face of A relative to B and vice versa
/// 3. Select faces based on the boolean operation
/// 4. Sew selected faces into a result solid
///
/// For non-overlapping solids, shortcuts are taken (e.g., union is
/// just both solids combined). Falls back to mesh-based approach
/// when the B-rep pipeline can't handle a case.
///
/// This wrapper discards the [`BooleanReport`]. Callers that need to know
/// whether the result kept its analytic surfaces — anything that will
/// export STEP, ray-trace, fillet or draft the result — should call
/// [`boolean_op_reported`] instead.
///
/// # Errors
///
/// Returns [`BooleanError`] when the pipeline cannot produce a result —
/// currently only when surface-surface intersection hits a surface whose
/// reported kind doesn't match its concrete type. Unsupported-but-consistent
/// surface pairs degrade to a sampled intersection instead of erroring.
pub fn boolean_op(
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    segments: u32,
) -> Result<BooleanResult, BooleanError> {
    boolean_op_reported(solid_a, solid_b, op, segments).map(|(result, _)| result)
}

/// How far (as a fraction of the volume) a cracked analytic union may sit
/// from its watertight mesh referee before it is judged wrong.
///
/// The two are tessellated on different schedules — the referee from the
/// operands' inscribed polygons, the analytic result with re-sampled rims — so
/// they legitimately differ by up to the inscribed-polygon deficit of a fully
/// round body, `1 − sin(2π/n)/(2π/n)`: 0.64% at 32 segments, 0.01% at 256.
/// Twice that, floored at 0.2%, stays clear of schedule noise at every
/// segment count and under the failures this exists for (0.7–2% measured).
fn union_referee_slack(segments: u32) -> f64 {
    let step = 2.0 * std::f64::consts::PI / f64::from(segments.max(8));
    (2.0 * (1.0 - step.sin() / step)).max(0.002)
}

/// [`boolean_op`], plus a [`BooleanReport`] describing what the operation
/// did to the representation.
///
/// A successful return is *not* a promise that the result is still a real
/// B-rep: check [`BooleanReport::fidelity`]. See [`DegradeReason`] for the
/// seven ways a result can come back as triangle soup.
///
/// # Errors
///
/// Same as [`boolean_op`].
pub fn boolean_op_reported(
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    segments: u32,
) -> Result<(BooleanResult, BooleanReport), BooleanError> {
    crate::timing::timed(crate::timing::Kind::Boolean, || {
        boolean_op_reported_untimed(solid_a, solid_b, op, segments)
    })
}

/// How far two makings of one solid may differ, as a fraction of the volume.
const SAME_VOLUME: f64 = 1e-4;
/// How far apart their surfaces may lie, in millimetres. A volume alone can hide
/// a small deep spot, or metal missing here and too much there.
const SAME_SURFACE: f64 = 0.05;

/// The volume of `mesh` if it is closed.
fn closed_volume(mesh: &TriangleMesh) -> Option<f64> {
    let report = crate::mesh_report(mesh);
    (report.open_edges == 0).then_some(report.signed_volume)
}

/// Whether two meshes are the same solid made in two ways: both closed, volumes
/// within 0.01 %, and surfaces nowhere more than 0.05 mm apart.
pub fn same_shape(a: &TriangleMesh, b: &TriangleMesh) -> bool {
    same_within(a, b, SAME_VOLUME, SAME_SURFACE)
}

/// [`same_shape`] where one mesh was cut out of coarser round faces than the
/// other was made from: volumes within 0.1 %, and surfaces nowhere more than
/// 0.1 mm apart. The facets of a 30 mm bar alone make up 0.07 mm.
pub fn same_shape_as_mesh(a: &TriangleMesh, b: &TriangleMesh) -> bool {
    same_within(a, b, 10.0 * SAME_VOLUME, 2.0 * SAME_SURFACE)
}

fn same_within(a: &TriangleMesh, b: &TriangleMesh, share: f64, gap: f64) -> bool {
    let (Some(volume), Some(other)) = (closed_volume(a), closed_volume(b)) else {
        return false;
    };
    (volume - other).abs() <= share * other.abs()
        && mesh_surface_deviation(a, b).is_some_and(|apart| apart <= gap)
}

/// Whether some edge of a result has only one face. The mesh made of it can
/// still be closed, its own repair joins hairline seams.
fn has_loose_seams(result: &BooleanResult) -> bool {
    let BooleanResult::BRep(solid) = result;
    let topo = &solid.topology;
    let mut uses = vcad_kernel_math::hash::HashMap::default();
    for face in topo.faces.values() {
        for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for he in topo.loop_half_edges(lp) {
                let (p, q) = (topo.half_edges[he].origin, topo.half_edge_dest(he));
                if p != q {
                    *uses.entry((p.min(q), p.max(q))).or_insert(0) += 1;
                }
            }
        }
    }
    uses.values().any(|n| n % 2 == 1)
}

/// A second try at a boolean whose round walls were cut facet by facet and whose
/// seams don't match: with the walls cut along the outline of the facets. Only
/// taken if it is closed without a loose seam and the same solid otherwise.
fn recut_along_outlines(
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    segments: u32,
    first_mesh: &TriangleMesh,
) -> Option<(BooleanResult, TriangleMesh)> {
    let mut refused = Refused::default();
    let again = crate::pipeline::along_outlines(|| {
        brep_boolean(solid_a, solid_b, op, segments, &mut refused)
    })
    .ok()?;
    crate::split::take_refused_beside_hole();
    if refused.sphere || refused.facets || has_loose_seams(&again) {
        return None;
    }
    let mesh = again.to_mesh(segments);
    let volume = closed_volume(&mesh)?;
    let before = crate::validate::mesh_signed_volume(first_mesh);
    let same = (volume - before).abs() <= SAME_VOLUME * before.abs()
        && mesh_surface_deviation(first_mesh, &mesh).is_some_and(|apart| apart <= SAME_SURFACE);
    same.then_some((again, mesh))
}

/// What [`recut_beside_holes`] found out about the first result.
enum Recut {
    /// It stands.
    Keep,
    /// The result with the refused cuts carried out is the right one.
    Take(BooleanResult, TriangleMesh),
    /// It is wrong and there is no other analytic one: the mesh boolean.
    Mesh(BooleanResult),
}

/// The boolean again with the cuts carried out that were refused for running
/// close beside a hole.
///
/// A refused cut leaves its face whole, and the result can close all the same,
/// a piece short. Carried out, it can go wrong elsewhere. A first result that is
/// open is replaced only by a second that closes and matches the mesh boolean;
/// otherwise it is left to the checks after this one. A closed one stands if
/// the second closes too and is the same solid. Otherwise the mesh boolean of
/// the same operands decides. A result matches it if their volumes agree within
/// [`SAME_VOLUME`] and their surfaces nowhere lie further apart than
/// [`SAME_SURFACE`].
///
/// - Both close: the one that matches is right; if both do, the one closer in
///   volume.
/// - The second stays open: the first stands if it matches. If not, the mesh
///   boolean is the result.
///
/// Two results of which neither matches, a mesh boolean that fails or stays
/// open, and work past the limits below are [`BooleanError::Unsettled`].
///
/// The limits count work, not time, so that a busy machine gives the same
/// answer as an idle one.
fn recut_beside_holes(
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    segments: u32,
    quadrics: &QuadricCtx,
    result_mesh: &TriangleMesh,
) -> Result<Recut, BooleanError> {
    /// Triangles of both operands the mesh boolean may take on.
    const MOST_TRIANGLES: usize = 20_000;
    let first = closed_volume(result_mesh);
    // Test hook: no drawing is known that runs into a limit, or where the
    // second try alone stays open and the first is wrong.
    let forced = std::env::var("VCAD_FORCE_UNSETTLED").unwrap_or_default();
    let faces = solid_a.topology.faces.len() + solid_b.topology.faces.len();
    let most_faces = if forced == "faces" {
        0
    } else {
        1000 + 4 * faces
    };
    let mut refused = Refused::default();
    let again = crate::split::carrying_out_cuts_beside_holes(most_faces, || {
        brep_boolean(solid_a, solid_b, op, segments, &mut refused)
    });
    // What there is to say where nothing more can be found out.
    let unsettled = || match first {
        Some(_) => Err(BooleanError::Unsettled),
        None => Ok(Recut::Keep),
    };
    let Some(again) = again else {
        return unsettled();
    };
    let again = again
        .ok()
        .filter(|_| !refused.sphere && !refused.facets)
        .and_then(|again| {
            let mesh = again.to_mesh(segments);
            closed_volume(&mesh)
                .filter(|_| forced != "open")
                .map(|volume| (again, mesh, volume))
        });
    if first.is_none() && again.is_none() {
        return Ok(Recut::Keep);
    }
    if let (Some(first), Some((_, again_mesh, second))) = (first, &again) {
        if (second - first).abs() <= 1e-6 * first.abs()
            && mesh_surface_deviation(result_mesh, again_mesh).is_some_and(|d| d <= SAME_SURFACE)
        {
            return Ok(Recut::Keep);
        }
    }
    let [mesh_a, mesh_b] = [solid_a, solid_b].map(|solid| {
        let mut mesh = tessellate_brep(solid, segments);
        crate::mesh::remove_interior_membranes(&mut mesh);
        mesh
    });
    let triangles = (mesh_a.indices.len() + mesh_b.indices.len()) / 3;
    if forced == "mesh" || triangles > MOST_TRIANGLES {
        return unsettled();
    }
    let Ok(referee) = closed_mesh_fallback(&mesh_a, &mesh_b, op, quadrics, segments, false) else {
        return unsettled();
    };
    let referee_mesh = referee.to_mesh(segments);
    let Some(volume) = closed_volume(&referee_mesh) else {
        return unsettled();
    };
    // How far off in volume, if it matches.
    let matches = |mesh: &TriangleMesh, own: f64| {
        let off = (own - volume).abs();
        let apart = mesh_surface_deviation(mesh, &referee_mesh).unwrap_or(f64::INFINITY);
        if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
            eprintln!(
                "vcad boolean: {op:?} beside a hole: {own:.3} mm³ against the mesh boolean's \
                 {volume:.3}, surfaces up to {apart:.4} mm apart"
            );
        }
        (off <= SAME_VOLUME * volume.abs() && apart <= SAME_SURFACE).then_some(off)
    };
    let open = first.is_none();
    let first = first.and_then(|first| matches(result_mesh, first));
    let Some((again, again_mesh, second)) = again else {
        return Ok(match first {
            Some(_) => Recut::Keep,
            None => Recut::Mesh(referee),
        });
    };
    match (first, matches(&again_mesh, second)) {
        (None, None) if open => Ok(Recut::Keep),
        (None, None) => Err(BooleanError::Unsettled),
        (Some(first), Some(second)) if second < first => Ok(Recut::Take(again, again_mesh)),
        (None, Some(_)) => Ok(Recut::Take(again, again_mesh)),
        (Some(_), _) => Ok(Recut::Keep),
    }
}

/// Whether two parts, one of them finely faceted, are worth cutting exactly:
/// neither has thousands of faces, and few faces of one lie near faces of the
/// other.
///
/// A swept tool cutting a corner off a machined part is such a case, and so is
/// joining it with the next tool: once either is triangles, so is the part.
/// The time goes with the pairs of faces, and each pair costs more in a larger
/// part, so the limit is on both together. And where hundreds of lines cross one
/// flat face, as with two outlines of hundreds of corners on one plane, they cut
/// it into thousands of pieces, which takes minutes and comes to nothing.
///
/// `MOST_ON_ONE` was measured on real parts: at most 226 on one face in those
/// that become exact, 360 and 376 in the two that end as triangles either way.
///
/// The error is the reason to go to triangles.
fn facets_meet_few_faces(a: &BRepSolid, b: &BRepSolid, segments: u32) -> Result<(), DegradeReason> {
    const MOST_FACES: usize = 4000;
    const MOST_PAIRS: usize = 2000;
    const MOST_WORK: usize = 2_500_000;
    const MOST_ON_ONE: usize = 300;
    let faces = a.topology.faces.len().max(b.topology.faces.len());
    if faces > MOST_FACES {
        return Err(DegradeReason::FacetedOperand);
    }
    // Counted the way the pipeline does, with full circles as polylines: the
    // box around a round face with a single corner is no box at all.
    let (mut a, mut b) = (a.clone(), b.clone());
    crate::freeze::freeze_circle_loops(&mut a, segments);
    crate::freeze::freeze_circle_loops(&mut b, segments);
    let pairs = bbox::find_candidate_face_pairs(&a, &b);
    if pairs.len() > MOST_PAIRS || pairs.len() * faces > MOST_WORK {
        return Err(DegradeReason::FacetedOperand);
    }
    let mut on_one = vcad_kernel_math::hash::HashMap::<_, usize>::default();
    for (fa, fb) in pairs {
        for face in [(true, fa), (false, fb)] {
            *on_one.entry(face).or_insert(0) += 1;
        }
    }
    match on_one.into_values().max() {
        Some(lines) if lines > MOST_ON_ONE => Err(DegradeReason::CrowdedFace { lines }),
        _ => Ok(()),
    }
}

fn boolean_op_reported_untimed(
    solid_a: &BRepSolid,
    solid_b: &BRepSolid,
    op: BooleanOp,
    segments: u32,
) -> Result<(BooleanResult, BooleanReport), BooleanError> {
    // A countersink a hair beside its hole's axis is on it.
    let moved = crate::snap::share_axes(solid_a, solid_b);
    let solid_b = moved.as_ref().unwrap_or(solid_b);

    // Analytic surfaces of both operands, kept so the mesh fallback's
    // result can be re-projected onto them (defect D: BSP splitting and
    // seam healing leave quadric-face vertices up to ~0.6 mm off-surface,
    // which is bigger than a printed part's entire fit budget).
    let quadrics = QuadricCtx::collect(solid_a, solid_b);

    // Check if solids overlap at all
    let aabb_a = bbox::solid_aabb(solid_a);
    let aabb_b = bbox::solid_aabb(solid_b);

    if !aabb_a.overlaps(&aabb_b) {
        // No overlap — shortcut
        let result = non_overlapping_boolean(solid_a, solid_b, op, segments);
        let report = BooleanReport::analytic(op).with_result(&result);
        return Ok((result, report));
    }

    // Triangle-soup operands (a prior mesh-fallback result, chained): the
    // BRep pipeline gains nothing from thousands of anonymous planar
    // triangle faces and its face-pair stages blow up quadratically — a
    // two-cut chain through a spherical pocket used to produce 246k
    // triangles in 21 s. Go straight to the mesh boolean.
    let exact_only = EXACT_ONLY.with(std::cell::Cell::get);
    if crate::mesh::is_triangle_soup(solid_a) || crate::mesh::is_triangle_soup(solid_b) {
        if exact_only {
            return Err(BooleanError::NotExact);
        }
        let mesh_a = tessellate_brep(solid_a, segments);
        let mesh_b = tessellate_brep(solid_b, segments);
        let result = mesh_fallback(&mesh_a, &mesh_b, op, &quadrics, false)?;
        let report = BooleanReport::degraded(op, DegradeReason::SoupOperand).with_result(&result);
        return Ok((result, report));
    }

    // Dense faceted operands (a loft of dense polyline sections): nothing
    // analytic to keep, and the face-pair stages are what cost minutes.
    // Unrefined, like the soup path: the membrane/watertightness passes
    // are quadratic-ish in triangle count and were the next ~60 s on the
    // field file, while the BSP result on clean planar input is closed.
    // Not where only a small patch of the facets is near the other part: that
    // is quick, and the part stays exact.
    let on_triangles = |reason| {
        if exact_only {
            return Err(BooleanError::NotExact);
        }
        let mesh_a = tessellate_brep(solid_a, segments);
        let mesh_b = tessellate_brep(solid_b, segments);
        let result = mesh_fallback(&mesh_a, &mesh_b, op, &quadrics, false)?;
        let report = BooleanReport::degraded(op, reason).with_result(&result);
        Ok((result, report))
    };
    if crate::mesh::is_dense_faceted(solid_a) || crate::mesh::is_dense_faceted(solid_b) {
        if let Err(reason) = facets_meet_few_faces(solid_a, solid_b, segments) {
            return on_triangles(reason);
        }
    }

    // Flag arrangements the splitters provably cannot represent. This is a
    // capability declaration, not a verdict: the B-rep pipeline often
    // copes anyway (a crossing may be resolved through other, analytic
    // face pairs), so a flag alone must not condemn the result — measured,
    // a flagged sphere × cylinder case came out within 2.3% of truth, and
    // swapping it for the coarse fallback would have been the regression.
    let flagged =
        crate::unrepresentable::arrangement_is_unrepresentable(solid_a, solid_b, segments);

    // `sphere_unrepresentable` reports the one unsound path the pipeline
    // can only detect from the inside: a spherical face cut by intersecting
    // circles, which the cap splitter cannot partition.
    let mut refused = Refused::default();
    crate::split::take_refused_beside_hole();
    let mut result = brep_boolean(solid_a, solid_b, op, segments, &mut refused)?;
    if refused.facets {
        return on_triangles(DegradeReason::FacetedOperand);
    }
    let sphere_unrepresentable = refused.sphere;
    let mut result_mesh = result.to_mesh(segments);
    if crate::split::take_refused_beside_hole() && !sphere_unrepresentable {
        match recut_beside_holes(solid_a, solid_b, op, segments, &quadrics, &result_mesh)? {
            Recut::Keep => {}
            Recut::Take(again, again_mesh) => (result, result_mesh) = (again, again_mesh),
            Recut::Mesh(result) => {
                let report = BooleanReport::degraded(op, DegradeReason::VolumeDisagreement)
                    .with_result(&result);
                return Ok((result, report));
            }
        }
    }

    if refused.few_facets && has_loose_seams(&result) {
        if let Some(again) = recut_along_outlines(solid_a, solid_b, op, segments, &result_mesh) {
            (result, result_mesh) = again;
        }
    }

    // Sound unconditionally: a bounded solid always has positive volume.
    let inverted = validate_boolean_result(&result_mesh).is_err();

    // Tessellate each operand at most once. Every path below that needs the
    // operand meshes — the volume checks, the fallback, the watertightness
    // swap — shares these.
    //
    // Difference always pays for them: its no-op guard below is the only
    // thing standing between a silently-skipped cut and a plausible mesh of
    // the wrong solid, and that guard needs both operand meshes. The cost is
    // two tessellations against a pipeline that has already run SSI,
    // splitting, classification and sewing — and the guard's expensive half
    // (the probe grid) still only runs when the cheap volume test trips.
    // Wide cracks are decided here, before the operand gate, because a
    // wide-cracked UNION needs its operand meshes too: the tool side of a
    // later difference is often exactly such a union, and keeping its
    // broken analytic result poisons everything downstream.
    let wide_cracks = max_open_edge_gap(&result_mesh) > WIDE_CRACK_GAP;
    //
    // Union pays for them too: its volume bound (`union_volume_out_of_bounds`)
    // is the one sound post-hoc check a union has, and the failure it catches
    // is silent — a grossly wrong solid that still reports `Analytic`.
    let equal_bars = crate::unrepresentable::equal_bars_cross(solid_a, solid_b);
    let operands = (flagged
        || equal_bars
        || sphere_unrepresentable
        || inverted
        || wide_cracks
        || op == BooleanOp::Difference
        || op == BooleanOp::Union
        || op == BooleanOp::Intersection)
        .then(|| {
            let mut a = tessellate_brep(solid_a, segments);
            let mut b = tessellate_brep(solid_b, segments);
            // An operand can arrive carrying interior membranes (an earlier
            // boolean keeping a wall through solid material); they corrupt
            // every parity-based consumer of these meshes — the Monte-Carlo
            // volume oracle as much as the fallback's classifier.
            crate::mesh::remove_interior_membranes(&mut a);
            crate::mesh::remove_interior_membranes(&mut b);
            (a, b)
        });

    // The sphere gate is a capability flag like the others, not a verdict.
    // It fires whenever a spherical face *would* need splitting by
    // intersecting circles, and the pipeline then returns the operands
    // unchanged — which is correct whenever the cut removes nothing anyway,
    // and a silent no-op when it does not. The volume check tells the two
    // apart, so a flagged-but-correct result keeps its analytic surfaces.
    // Which condition condemned the B-rep result, for the report. `None`
    // means nothing did.
    let mut broken_reason: Option<DegradeReason> = if inverted {
        Some(DegradeReason::InvertedVolume)
    } else {
        match &operands {
            Some((mesh_a, mesh_b)) if flagged || sphere_unrepresentable => {
                crate::validate::volume_disagrees_grossly(&result_mesh, mesh_a, mesh_b, op)
                    .then_some(if sphere_unrepresentable {
                        DegradeReason::SphereArrangement
                    } else {
                        DegradeReason::VolumeDisagreement
                    })
            }
            _ => None,
        }
    };
    // A union outside its volume bound is the wrong solid, flagged or not.
    if broken_reason.is_none() && op == BooleanOp::Union {
        if let Some((mesh_a, mesh_b)) = &operands {
            if crate::validate::union_volume_out_of_bounds(&result_mesh, mesh_a, mesh_b) {
                broken_reason = Some(DegradeReason::VolumeDisagreement);
            }
        }
    }
    // Nor is one of operands that were left as they were although they meet.
    let mut uncut = false;
    if broken_reason.is_none() {
        if let Some((mesh_a, mesh_b)) = &operands {
            if crate::validate::operands_left_uncut(&result_mesh, mesh_a, mesh_b, op, segments) {
                uncut = true;
                broken_reason = Some(if sphere_unrepresentable {
                    DegradeReason::SphereArrangement
                } else {
                    DegradeReason::VolumeDisagreement
                });
            }
        }
    }
    let mut broken = broken_reason.is_some();

    // Fail closed on a Difference that removed nothing at all from a
    // subtrahend it demonstrably overlaps. This is sound where a general
    // volume oracle is not (see `validate::difference_removed_nothing`), and
    // it is the guard that would have caught both 2026-08-11 field reports
    // at the moment they were produced rather than in a print.
    if !broken && op == BooleanOp::Difference {
        if let Some((mesh_a, mesh_b)) = &operands {
            if crate::validate::difference_removed_nothing(&result_mesh, mesh_a, mesh_b)
                || crate::validate::difference_lost_the_cut(&result_mesh, mesh_a, mesh_b, segments)
            {
                crate::recut_log::difference_recut();
                broken = true;
                broken_reason = Some(DegradeReason::DifferenceRemovedNothing);
            }
        }
    }

    // Opt-in structural report. Deliberately not on by default: measured on
    // known-good results a thin-blade intersection scores 3 unpaired edges
    // and a sheet-metal fold union 64, so an unconditional warning would cry
    // wolf on correct geometry (see `mesh_report`). It stays available for
    // exactly the kind of investigation that produced these fixes.
    if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
        let report = crate::mesh_report(&result_mesh);
        if report.open_edges > 0 {
            eprintln!(
                "vcad boolean: {op:?} result is not closed — {} unpaired directed edges \
                 across {} triangles (volume {:.3})",
                report.open_edges, report.triangles, report.signed_volume
            );
        }
    }

    // Cheap structural stat carried on every report so a caller can see a
    // cracked-but-analytic result without re-tessellating. One hashed pass
    // over a mesh the pipeline already built.
    let result_structure = crate::mesh_report(&result_mesh);
    let result_open_edges = result_structure.open_edges;
    let result_overused_edges = result_structure.overused_edges;
    // Analytic outcome, shared by the four "keep the B-rep" returns below.
    let keep = |result: BooleanResult| {
        let report = BooleanReport {
            flagged_unrepresentable: flagged || sphere_unrepresentable,
            open_edges: result_open_edges,
            overused_edges: result_overused_edges,
            ..BooleanReport::analytic(op)
        }
        .with_result(&result);
        (result, report)
    };

    // Test hook for the loud path downstream of the missed-cut probe
    // (`LossKind::BooleanMissedCut` → eval/render warnings, never cached).
    // Real missed cuts are kernel bugs that get fixed, so a geometric
    // fixture for them goes stale (the #1220 adapter did once #1230 landed);
    // this condemns every difference's analytic result unconditionally.
    if op == BooleanOp::Difference && std::env::var_os("VCAD_FORCE_MISSED_CUT").is_some() {
        let (result, mut report) = keep(result);
        report.missed_cut = true;
        return Ok((result, report));
    }

    if broken {
        let Some((mesh_a, mesh_b)) = &operands else {
            // Nothing to re-cut with — the condemned B-rep is all there is.
            // Report it as flagged so the caller can see the result was not
            // trusted even though it kept its surfaces.
            return Ok(keep(result));
        };
        if exact_only {
            return Err(BooleanError::NotExact);
        }
        let alt = closed_mesh_fallback(mesh_a, mesh_b, op, &quadrics, segments, uncut);
        // Callers make the uncut target of an error. Where that is proven to
        // miss the cut, whether the mesh cut failed or lost it as well, say so
        // with an error of its own. `VCAD_FORCE_LOST_CUT` is the test hook:
        // a real case would be a kernel bug, and gone once it is repaired.
        if op == BooleanOp::Difference {
            let lost =
                |mesh| crate::validate::difference_lost_the_cut(mesh, mesh_a, mesh_b, segments);
            let forced = std::env::var_os("VCAD_FORCE_LOST_CUT").is_some();
            let none_left = match &alt {
                Ok(alt) if !forced => lost(&alt.to_mesh(segments)),
                _ => lost(mesh_a),
            };
            if none_left {
                return Err(BooleanError::LostCut);
            }
        }
        let alt = alt?;
        let reason = broken_reason.unwrap_or(DegradeReason::VolumeDisagreement);
        let mut report = BooleanReport::degraded(op, reason).with_result(&alt);
        report.flagged_unrepresentable = flagged || sphere_unrepresentable;
        return Ok((alt, report));
    }

    // The result is trustworthy, but it may still be *cracked*: the splitters
    // routinely leave hairline seams where they conform curved faces. That is
    // not a correctness failure — which is exactly why it must not gate a
    // boolean (see `validate`) — but a watertight result is strictly more
    // useful downstream (STL for printing, STEP, ray tracing), and the mesh
    // fallback heals its own seams.
    //
    // The swap is offered only on arrangements already declared
    // unrepresentable. Tying it to the capability flag rather than to a
    // crack-size threshold is what keeps analytic surfaces where they are
    // worth having: a thin blade cut from a cylinder leaves 3 hairline
    // seam edges, and its faces are still true cylindrical bands the
    // tessellator needs — trading those for triangle soup to close 3 edges
    // is a bad deal. On a flagged arrangement the splitters were already
    // working outside what they can represent, so the analytic surfaces are
    // not reliable in the first place.
    //
    // Even then the fallback is taken only if it is watertight *and* agrees
    // on volume. Agreement is what makes this safe: it establishes the two
    // represent the same solid, so the swap trades analytic surfaces for
    // watertightness and nothing else.
    //
    // Eligibility is asked of the CAPABILITY FLAGS, never of whether the
    // operand meshes happen to be in hand — Difference now tessellates them
    // unconditionally for its no-op guard above, and reading `operands` as
    // the gate silently offered this swap to every ordinary difference. It
    // took `torr_boolean_catalogue::b1` immediately: a blade cut from a
    // cylinder has a few hairline seams, the mesh fallback is watertight and
    // agrees on volume, so the analytic r45 wall was traded for coarse
    // triangle soup and the volume fell 529 mm³ short of analytic truth.
    //
    // Over-used edges do NOT open the swap, though they are now measured
    // and reported (`BooleanReport::overused_edges`). Making them a
    // trigger was tried and reverted: the populations overlap exactly the
    // way they do for open edges. Measured over this crate's own catalogue,
    // known-good results score up to 13 over-used edges — b1's blade cut
    // scores 1 — while the doubled-surface defects that motivated the
    // measurement scored 11 and 14. No count separates them, so a
    // count-triggered swap traded b1's analytic r45 wall for coarse soup
    // and lost 505 mm³. The measurement's job is to make doubled surface
    // VISIBLE (`open_edges` is a net directed count and cancels on it);
    // repairing it belongs at its root, in the splitters.
    // One more eligibility trigger, measured rather than flagged: WIDE
    // cracks. Counts cannot separate good from bad results (see above),
    // but crack *width* can — a hairline seam's two rails are coincident
    // to machine precision (b1's blade cut measures well under a micron),
    // while a splitter that trimmed two adjacent faces to different
    // polylines leaves rails 0.3–1.25 mm apart (the shell-ring
    // multi-tool reproducer: a bore crossed by a groove cylinder AND slot
    // side planes, where the band trim snapped to its arc grid). Material
    // is genuinely missing from the skin at that scale, so the analytic
    // surfaces are not worth keeping. The swap still demands the fallback
    // be watertight and agree on volume before it is taken.
    // A partially skipped cut hides from every crack metric: the shell-ring
    // reproducer's chained form dropped one slot of a three-slot pattern
    // with a gap reading of just 0.159 mm — indistinguishable from the
    // cone×cylinder overlaps whose analytic surfaces are worth keeping.
    // But it cannot hide from a probe of the region the cut was supposed
    // to empty: sample tool ∩ subject, and a missed feature shows up as a
    // solid block of "removed" material still present in the result. Only
    // consulted when the result already shows structural damage — a clean
    // result is not re-litigated.
    let missed_cut = op == BooleanOp::Difference
        && (result_open_edges > 0 || result_structure.overused_edges > 0)
        && !wide_cracks
        && operands
            .as_ref()
            .is_some_and(|(a, b)| difference_left_tool_material(&result_mesh, a, b));
    // A difference that carries doubled surface at scale is offering flap
    // membranes to every downstream boolean — the shell-ring chained form
    // kept such a result (6 open, 5 over-used edges) whose flaps made the
    // next stage's fallback seal a slot shut. Offer it to the swap. The
    // floor sits above the catalogue's known-good differences (b1's blade
    // cut scores 3 open, 1 over-used, and must keep its analytic wall).
    let doubled_difference = op == BooleanOp::Difference
        && result_open_edges >= 4
        && result_structure.overused_edges >= 3;
    // Two equal round bars crossing at right angles come out exact, but where
    // their outlines meet a hairline can stay open. Such a pair is offered to
    // the swap as soon as it isn't closed.
    let open_bars = equal_bars && result_open_edges > 0;
    // Neither count nor width alone tells a torn result from a good one with
    // hairline seams, but dozens of open edges whose rails stand visibly apart
    // are no seam: a wall whose cut could not be carried out ends up like that.
    let torn = result_open_edges >= TORN_EDGES && max_open_edge_gap(&result_mesh) > TORN_GAP;
    if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
        eprintln!(
            "vcad boolean: {op:?} swap gate: flagged={flagged} sphere={sphere_unrepresentable} \
             inverted={inverted} wide_cracks={wide_cracks} (gap {:.6}) missed_cut={missed_cut} \
             doubled={doubled_difference} torn={torn} open={result_open_edges} over={}",
            max_open_edge_gap(&result_mesh),
            result_structure.overused_edges
        );
    }
    // A cracked UNION gets a referee. Its volume bound is loose from below
    // (a union that drops a whole operand still passes it), and the failure
    // it misses is real: unioning a twelve-lump operand into a ring with
    // coplanar caps kept an "analytic" result with 1358 open edges that had
    // lost the cap over every overlap region — 1.2% of the volume, no flag
    // raised. The mesh boolean of the same operands is the referee: when it
    // comes back WATERTIGHT it is a valid solid with an exact volume for
    // these tessellations, so an analytic result that is open AND more than
    // `union_referee_slack` away from it is the one that is wrong. Agreement
    // keeps the analytic surfaces, as everywhere else in this function.
    if op == BooleanOp::Union
        && result_open_edges > 0
        && !(flagged || sphere_unrepresentable || inverted || wide_cracks)
        && std::env::var_os("VCAD_NO_UNION_REFEREE").is_none()
    {
        if let Some((mesh_a, mesh_b)) = &operands {
            if let Ok(alt) = mesh_fallback(mesh_a, mesh_b, op, &quadrics, true) {
                let alt_mesh = alt.to_mesh(segments);
                let alt_report = crate::mesh_report(&alt_mesh);
                let brep_vol = crate::validate::mesh_signed_volume(&result_mesh).abs();
                let alt_vol = alt_report.signed_volume.abs();
                // "Watertight" here means at least twenty times cleaner than
                // the result it overrules, not perfectly closed: the same
                // stator union comes back from the mesh boolean with 0 open
                // edges on most runs and 12 on some (against the analytic
                // result's 1309), and demanding exactly zero made the verdict
                // — and with it the part's fidelity and volume — flip from
                // run to run.
                let watertight = alt_report.triangles > 0
                    && alt_report.open_edges.saturating_mul(20) <= result_open_edges
                    && alt_mesh.boundary_edges().len().saturating_mul(20) <= result_open_edges;
                if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
                    eprintln!(
                        "vcad boolean: union referee: analytic {brep_vol:.1} (open {result_open_edges}) \
                         vs mesh {alt_vol:.1} (open {}, raw boundary {})",
                        alt_report.open_edges,
                        alt_mesh.boundary_edges().len()
                    );
                }
                if watertight
                    && (alt_vol - brep_vol).abs() > union_referee_slack(segments) * alt_vol
                    && !crate::validate::union_volume_out_of_bounds(&alt_mesh, mesh_a, mesh_b)
                {
                    let mut report = BooleanReport::degraded(op, DegradeReason::VolumeDisagreement)
                        .with_result(&alt);
                    report.overused_edges = alt_report.overused_edges;
                    return Ok((alt, report));
                }
            }
        }
    }

    if !(flagged
        || sphere_unrepresentable
        || inverted
        || wide_cracks
        || missed_cut
        || doubled_difference
        || open_bars
        || torn)
    {
        return Ok(keep(result));
    }
    let Some((mesh_a, mesh_b)) = &operands else {
        return Ok(keep(result));
    };
    if result_open_edges == 0 && result_structure.overused_edges == 0 {
        return Ok(keep(result));
    }
    if exact_only {
        return Err(BooleanError::NotExact);
    }
    // A result the missed-cut probe condemned is the wrong solid. Whatever
    // happens below, if it is kept it must say so.
    let keep = |result: BooleanResult| {
        let (result, mut report) = keep(result);
        report.missed_cut = missed_cut;
        (result, report)
    };
    // Two plain bars are closed meshes that cross cleanly: the conforming cut
    // closes them where the refined one can leave a few edges open.
    let alt = if open_bars {
        mesh_fallback(mesh_a, mesh_b, op, &quadrics, false)
    } else {
        closed_mesh_fallback(mesh_a, mesh_b, op, &quadrics, segments, false)
    };
    let Ok(alt) = alt else {
        return Ok(keep(result));
    };
    let alt_mesh = alt.to_mesh(segments);
    let alt_report = crate::mesh_report(&alt_mesh);
    let brep_vol = crate::validate::mesh_signed_volume(&result_mesh).abs();
    let alt_vol = alt_report.signed_volume.abs();
    // Agreement with the analytic result is only meaningful while that
    // result's own volume is meaningful. A doubled-sheet defect (the very
    // thing a wide-cracked result tends to carry) double-counts whatever
    // it encloses, so on the shell-ring reproducer the analytic mesh read
    // 89 cm³ against a true 43 cm³ — and the correct fallback was refused
    // for failing to match a garbage number. Fall back to the
    // operand-implied Monte-Carlo prediction: it asks the operands, not
    // the broken result, what the volume should be.
    let agree = (alt_vol - brep_vol).abs() <= 0.10 * brep_vol.max(alt_vol)
        || !crate::validate::volume_disagrees_grossly(&alt_mesh, mesh_a, mesh_b, op);
    // The fallback is taken only if it is watertight and agrees on volume.
    // Note what is NOT required: that it be manifold. Adding that cost
    // five torture cases (chain-00/08/10, rand-072, rand-220), which pass
    // precisely BECAUSE they take this swap — a fallback that closes every
    // crack while carrying a few over-used edges is still strictly better
    // than the cracked B-rep it replaces.
    // Watertightness is demanded on BOTH metrics: the net directed count
    // (which a doubled sheet can fool) and raw index-level boundary edges
    // (what downstream validity oracles — the torture track's included —
    // actually count). A fallback that only closes one of them is not an
    // upgrade.
    let alt_usable = alt_report.triangles > 0 && agree && alt_mesh.boundary_edges().is_empty();
    if alt_usable && alt_report.open_edges == 0 {
        let mut report =
            BooleanReport::degraded(op, DegradeReason::WatertightnessSwap).with_result(&alt);
        report.flagged_unrepresentable = true;
        report.overused_edges = alt_report.overused_edges;
        return Ok((alt, report));
    }
    // A missed cut is not a crack to be traded against watertightness: the
    // probe has PROVEN the analytic result is the wrong solid. Demanding a
    // perfectly closed fallback before replacing it is what shipped the
    // wheel-adapter channel uncut (analytic 127 733 mm³ with 198 open
    // edges, kept over a mesh result of 124 383 mm³ — the true volume —
    // because the mesh had 53 open edges). The bar for the replacement is
    // that it be the RIGHT solid and no worse a skin: it agrees on volume,
    // it empties the region the analytic result left full, and it is
    // strictly cleaner on both open-edge metrics. `VCAD_NO_MISSED_CUT_SWAP`
    // disables the replacement (the condemned result is then kept, and
    // reported via `BooleanReport::missed_cut`).
    if missed_cut
        && std::env::var_os("VCAD_NO_MISSED_CUT_SWAP").is_none()
        && alt_report.triangles > 0
        && agree
        && alt_report.open_edges < result_open_edges
        && alt_mesh.boundary_edges().len() < result_open_edges
        && !difference_left_tool_material(&alt_mesh, mesh_a, mesh_b)
    {
        let mut report = BooleanReport::degraded(op, DegradeReason::MissedCut).with_result(&alt);
        report.flagged_unrepresentable = flagged || sphere_unrepresentable;
        report.open_edges = alt_report.open_edges;
        report.overused_edges = alt_report.overused_edges;
        return Ok((alt, report));
    }
    Ok(keep(result))
}

/// Export-boundary mesh repair: run the watertightness pipeline, then pull
/// every vertex the repair may have moved back onto the analytic carriers
/// the solid still knows about (a triangle-soup fallback result stashes
/// its operands' quadrics in its geometry store precisely for this).
/// Without the re-projection, a repair chasing a slit across a curved seam
/// flattens it — measured 0.36 mm off a R25 sphere at 32 segments.
pub fn repair_export_mesh(brep: &BRepSolid, mesh: &mut TriangleMesh) {
    vcad_kernel_tessellate::repair_watertightness(mesh);
    // Re-projection is for triangle-soup fallback results only: they
    // stash their operands' quadric carriers precisely so a repair here
    // can be pulled back on-surface. An ANALYTIC B-rep's surface list
    // covers the whole model, and projecting its tessellation against
    // all of it "corrects" legitimate vertices near unrelated carriers
    // (measured: a sheet-metal fold losing 46 mm³ of its relief notch).
    if crate::mesh::is_triangle_soup(brep) {
        QuadricCtx::collect(brep, brep).project_mesh(mesh);
    }
    vcad_kernel_tessellate::flip_coplanar_slivers(mesh);
}

/// Rail separation (mm) above which a crack counts as a genuine gap
/// rather than a hairline seam. Measured across the torture corpus:
/// hairline rails coincide to well under a micron, a cone×cylinder
/// generic overlap that is worth keeping analytic peaks at 0.134 mm, and
/// the real trim mismatches this trigger exists for (the shell-ring
/// multi-tool reproducer) measure 2.9–4.0 mm. The threshold sits an
/// order of magnitude clear of both neighbours.
const WIDE_CRACK_GAP: f64 = 0.5;

/// Fewest open edges, and least distance (mm) between their rails, of a result
/// that is torn rather than seamed.
const TORN_EDGES: usize = 32;
/// See [`TORN_EDGES`].
const TORN_GAP: f64 = 0.05;

/// Width of the crack in this mesh, if it is a genuine gap (over 0.5 mm)
/// and not a hairline seam. Measure the mesh as tessellated: a repair for
/// export closes a gap whether or not material is missing there.
pub fn wide_crack(mesh: &TriangleMesh) -> Option<f64> {
    Some(max_open_edge_gap(mesh)).filter(|gap| *gap > WIDE_CRACK_GAP)
}

/// The typical gap between an open edge and the rest of the open-edge set.
///
/// For each unpaired (net directed count ≠ 0) edge, measure the distance
/// from its midpoint to the nearest other open edge; return the MEDIAN of
/// those samples. A hairline crack's two rails are nearly coincident, so
/// every open edge has a close partner and the median stays tiny. An open
/// edge with no partner within [`ISOLATED_OPEN_EDGE`] is a pinhole, not a
/// slit, and contributes nothing — a slit always has two rails.
///
/// The median, not the maximum. A maximum lets ONE stray edge condemn an
/// otherwise-clean result, and that is not hypothetical: a disc with two
/// milled pockets comes out of the splitters with three unpaired edges —
/// two coincident seam rails and one lone T-junction 2.0 mm away. The
/// maximum read 2.0 mm, tripped the wide-crack gate, and traded 23
/// analytic faces for 2 010 facets; every later pocket then inherited the
/// soup, so a 20-pocket rotor exported 190 468 planes. The defect this
/// gate exists for (the shell-ring multi-tool trim mismatch) is a genuine
/// HOLE: its rails are many and all far apart, so its median is as wide
/// as its maximum was.
///
/// Fewer than [`MIN_CRACK_RAILS`] open edges cannot establish a hole at
/// all — a slit is bounded by two rails of at least two edges each — so
/// such a set reports no gap.
fn max_open_edge_gap(mesh: &TriangleMesh) -> f64 {
    const ISOLATED_OPEN_EDGE: f64 = 5.0;
    let quantum = 1e-5;
    let vkey = |vi: usize| -> [i64; 3] {
        [
            (mesh.vertices[vi * 3] as f64 / quantum).round() as i64,
            (mesh.vertices[vi * 3 + 1] as f64 / quantum).round() as i64,
            (mesh.vertices[vi * 3 + 2] as f64 / quantum).round() as i64,
        ]
    };
    let mut net: vcad_kernel_math::hash::HashMap<([i64; 3], [i64; 3]), i64> =
        vcad_kernel_math::hash::HashMap::default();
    for t in 0..mesh.indices.len() / 3 {
        for k in 0..3 {
            let x = vkey(mesh.indices[t * 3 + k] as usize);
            let y = vkey(mesh.indices[t * 3 + (k + 1) % 3] as usize);
            if x == y {
                continue;
            }
            if x < y {
                *net.entry((x, y)).or_default() += 1;
            } else {
                *net.entry((y, x)).or_default() -= 1;
            }
        }
    }
    let open: Vec<([f64; 3], [f64; 3])> = net
        .iter()
        .filter(|&(_, &n)| n != 0)
        .map(|(&(a, b), _)| {
            let p = |k: [i64; 3]| {
                [
                    k[0] as f64 * quantum,
                    k[1] as f64 * quantum,
                    k[2] as f64 * quantum,
                ]
            };
            (p(a), p(b))
        })
        .collect();
    let seg_dist = |p: [f64; 3], a: [f64; 3], b: [f64; 3]| -> f64 {
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let l2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
        let t = if l2 > 0.0 {
            (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1] + (p[2] - a[2]) * ab[2]) / l2)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let q = [a[0] + t * ab[0], a[1] + t * ab[1], a[2] + t * ab[2]];
        ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2) + (q[2] - p[2]).powi(2)).sqrt()
    };
    if open.len() < MIN_CRACK_RAILS {
        return 0.0;
    }
    let mut gaps: Vec<f64> = Vec::with_capacity(open.len());
    for (i, &(a, b)) in open.iter().enumerate() {
        let mid = [
            (a[0] + b[0]) / 2.0,
            (a[1] + b[1]) / 2.0,
            (a[2] + b[2]) / 2.0,
        ];
        let mut nearest = f64::INFINITY;
        for (j, &(c, d)) in open.iter().enumerate() {
            if i != j {
                nearest = nearest.min(seg_dist(mid, c, d));
            }
        }
        if nearest.is_finite() && nearest <= ISOLATED_OPEN_EDGE {
            gaps.push(nearest);
        }
    }
    if gaps.is_empty() {
        return 0.0;
    }
    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    gaps[gaps.len() / 2]
}

/// Fewest open edges that can bound a genuine slit: two rails, two edges
/// each. Below this the set is pinholes and T-junctions, which say nothing
/// about missing material.
const MIN_CRACK_RAILS: usize = 4;

/// Fraction of tool∩subject sample points still inside a difference's
/// result above which the cut is judged partially skipped.
///
/// Sample points sit on a grid over the box the tool and the subject share,
/// so a missed feature is a large share of them (one dropped slot of a
/// three-slot pattern is a third of the removed region), while hairline
/// boundary noise on a correct result touches only grid points grazing the
/// surface. Over the tool's whole box, a tool that only grazes the subject
/// put too few points into the overlap to be judged at all.
const MISSED_CUT_FRACTION: f64 = 0.10;

/// Does `result` (of `subject − tool`) still contain material deep inside
/// the region the tool overlaps the subject?
fn difference_left_tool_material(
    result: &TriangleMesh,
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
) -> bool {
    let bounds = |m: &TriangleMesh, k: usize| {
        (m.vertices.iter().skip(k).step_by(3))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(f64::from(v)), hi.max(f64::from(v)))
            })
    };
    let (mut lo, mut hi) = ([0.0; 3], [0.0; 3]);
    for k in 0..3 {
        let (a, b) = (bounds(mesh_a, k), bounds(mesh_b, k));
        (lo[k], hi[k]) = (a.0.max(b.0), a.1.min(b.1));
        if lo[k] >= hi[k] {
            return false; // the boxes don't overlap, or a mesh is empty
        }
    }
    let idx_a = crate::mesh::MeshRayIndex::new(mesh_a);
    let idx_b = crate::mesh::MeshRayIndex::new(mesh_b);
    let idx_r = crate::mesh::MeshRayIndex::new(result);
    const N: usize = 14;
    let mut expected_removed = 0usize;
    let mut still_present = 0usize;
    for i in 0..N {
        for j in 0..N {
            for k in 0..N {
                let f = |t: usize| (t as f64 + 0.5) / N as f64;
                let p = Point3::new(
                    lo[0] + (hi[0] - lo[0]) * f(i),
                    lo[1] + (hi[1] - lo[1]) * f(j),
                    lo[2] + (hi[2] - lo[2]) * f(k),
                );
                if idx_a.contains(&p) && idx_b.contains(&p) {
                    expected_removed += 1;
                    if idx_r.contains(&p) {
                        still_present += 1;
                    }
                }
            }
        }
    }
    if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
        eprintln!(
            "vcad boolean: missed-cut probe: expected_removed={expected_removed} \
             still_present={still_present}"
        );
    }
    expected_removed >= 20 && (still_present as f64) > MISSED_CUT_FRACTION * expected_removed as f64
}

/// [`mesh_fallback`] of two operands that are not soup, closed if either mesh
/// boolean closes it: the refined one leaves a few edges open now and then
/// where the conforming one, which cuts only where the operands cross, does
/// not. The same where the refined one closes, but with edges that have more
/// than two faces: the next cut of a chain can't take such an operand as it is
/// and shatters it. Without a better one the refined result stands.
///
/// `conforming_first` takes the conforming one wherever it closes. It moves no
/// vertex, while the refined one puts vertices back onto the round surfaces and
/// can dent a flat face that runs almost along a ball there.
fn closed_mesh_fallback(
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    op: BooleanOp,
    quadrics: &QuadricCtx,
    segments: u32,
    conforming_first: bool,
) -> Result<BooleanResult, BooleanError> {
    // How many edges have more than two faces, for a closed result.
    let closed = |r: &Result<BooleanResult, BooleanError>| {
        let mesh = r.as_ref().ok()?.to_mesh(segments);
        let report = crate::mesh_report(&mesh);
        (!mesh.indices.is_empty() && mesh.boundary_edges().is_empty() && report.open_edges == 0)
            .then_some(report.overused_edges)
    };
    let plain = || mesh_fallback(mesh_a, mesh_b, op, quadrics, false);
    if conforming_first {
        let conforming = plain();
        if closed(&conforming) == Some(0) {
            return conforming;
        }
    }
    let refined = mesh_fallback(mesh_a, mesh_b, op, quadrics, true);
    let refined_overused = closed(&refined);
    if refined_overused == Some(0) {
        return refined;
    }
    let conforming = plain();
    match closed(&conforming) {
        Some(0) => conforming,
        Some(_) if refined_overused.is_none() => conforming,
        _ => refined,
    }
}

/// The conforming boolean of two operands of which one isn't a closed
/// manifold yet. An earlier fallback's result closes only once its seams are
/// repaired, which every export does last; a cut into it before that has
/// nothing closed to cut. `None` if the repair changes the shape of an operand,
/// or nothing at all.
fn conformed_after_repair(
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    op: BooleanOp,
) -> Option<TriangleMesh> {
    let volume = crate::validate::mesh_signed_volume;
    let mut changed = false;
    let mut repaired = |mesh: &TriangleMesh| {
        let mut fixed = mesh.clone();
        vcad_kernel_tessellate::repair_watertightness(&mut fixed);
        if fixed.indices == mesh.indices && fixed.vertices == mesh.vertices {
            return Some(fixed);
        }
        changed = true;
        let (new, old) = (volume(&fixed), volume(mesh));
        ((new - old).abs() <= SAME_VOLUME * old.abs()
            && mesh_surface_deviation(mesh, &fixed).is_some_and(|apart| apart <= SAME_SURFACE))
        .then_some(fixed)
    };
    let (a, b) = (repaired(mesh_a)?, repaired(mesh_b)?);
    if !changed {
        return None;
    }
    crate::mesh::conform::conforming_csg(&a, &b, op)
}

/// Mesh-CSG fallback: combine the operand tessellations with the BSP
/// boolean and wrap the result as a triangle-soup B-rep. The fallback is
/// itself held to the validity oracle — if even the mesh boolean cannot
/// produce a sound result, fail closed with [`BooleanError::InvalidResult`]
/// rather than returning a wrong solid.
fn mesh_fallback(
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    op: BooleanOp,
    quadrics: &QuadricCtx,
    refine: bool,
) -> Result<BooleanResult, BooleanError> {
    crate::timing::timed(crate::timing::Kind::Fallback, || {
        mesh_fallback_untimed(mesh_a, mesh_b, op, quadrics, refine)
    })
}

fn mesh_fallback_untimed(
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    op: BooleanOp,
    quadrics: &QuadricCtx,
    refine: bool,
) -> Result<BooleanResult, BooleanError> {
    // Soup operands (`refine == false`: a hull, an imported mesh, an
    // earlier fallback's result) get the conforming boolean first: closed
    // manifolds in, a closed manifold out, cut only where the operands
    // cross. The BSP boolean below shatters such operands along whole
    // carrier planes and a chain of them compounds — the open-fusor cathode
    // grid came out at 150 000 triangles and 37 000 non-manifold edges. It
    // remains the fallback for what the conforming boolean declines (an
    // operand that is not itself closed).
    //
    // First-generation fallbacks (`refine == true`) keep the BSP boolean
    // and its repair pipeline: measured on the torture track, routing them
    // here too fixed one case (chain-17) and broke two
    // (sliv-cube-overlap-t2-i, tan-cyl-inscribed-u) whose near-coincident
    // operand vertices the soup wrapper then welds.
    //
    // An operand that is not closed is repaired and cut the same way before
    // that, or the triangles double with every cut of a chain.
    let conformed = (!refine && std::env::var_os("VCAD_NO_CONFORMING_BOOLEAN").is_none())
        .then(|| {
            crate::mesh::conform::conforming_csg(mesh_a, mesh_b, op)
                .or_else(|| conformed_after_repair(mesh_a, mesh_b, op))
        })
        .flatten()
        .filter(|m| validate_boolean_result(m).is_ok());
    let mut out = match conformed {
        // Its vertices are the operands' own plus points on their facets:
        // nothing was displaced, so there is nothing to re-project.
        Some(out) => out,
        None => {
            let mut out = crate::mesh::csg::mesh_csg(mesh_a, mesh_b, op);
            // First projection runs on the pristine topology: the constraint
            // each vertex lives under is read off its incident triangle
            // normals, so it must be decided before any repair deletes or
            // moves anything.
            quadrics.project_mesh(&mut out);
            out
        }
    };
    if refine {
        // Kept "In" fragments can include an operand's interior structure
        // — strip membranes from the result as well; then close what the
        // splitters and classification left open or doubled. This runs
        // only on FIRST-generation fallbacks: on chained triangle-soup
        // input the parity and patch analyses these passes rest on are
        // unreliable, and letting them "repair" a soup chain measurably
        // added volume (a chained pocket-and-slot part read 4% high).
        //
        // One strip, then ONE repair. `remove_interior_membranes` would run
        // a full repair of its own whenever the strip removed anything, and
        // the explicit repair below then ran a second full one over its
        // output — the repair already strips on every round. Measured on a
        // DN40 tee's tube − bores fallback the second repair changed
        // nothing (49 708 triangles, 63 boundary edges either way) and cost
        // 2 s of the fallback's 5.
        let unrefined = out.clone();
        let unrefined_boundary = out.boundary_edges().len();
        crate::mesh::strip_membranes_once(&mut out);
        vcad_kernel_tessellate::repair_watertightness(&mut out);
        // Second projection pulls anything the repair moved back onto its
        // carrier. Vertices the repair did not move are already
        // on-surface, so a changed pinning decision cannot displace them.
        quadrics.project_mesh(&mut out);
        // Same exit invariant as the repair pipeline itself, held at THIS
        // level because the passes between the projections interact: the
        // refinement must not hand back more raw boundary edges than the
        // plain fallback had.
        if out.boundary_edges().len() > unrefined_boundary {
            out = unrefined;
        }
    }
    validate_boolean_result(&out).map_err(BooleanError::InvalidResult)?;
    let mut brep = crate::mesh::mesh_to_brep(&out);
    // Carry the operands' quadric carriers forward in the result's geometry
    // store (no face references them; they are dormant). A later boolean
    // whose operand is this triangle soup can then still recognize sphere
    // and cylinder vertices and re-project them — without this, the first
    // fallback in a chain is the LAST time the surfaces are known, and
    // every subsequent cut re-shatters the quadric regions unrepaired.
    quadrics.stash_into(&mut brep.geometry);
    Ok(BooleanResult::BRep(Box::new(brep)))
}

/// A ring or cone some operand has a face on.
#[derive(Clone, Copy, PartialEq)]
enum RoundCarrier {
    /// Centre, axis, radius to the middle of the tube, radius of the tube.
    Ring(Point3, Vec3, f64, f64),
    /// Tip, axis from the tip to the base, half angle.
    Cone(Point3, Vec3, f64),
}

impl RoundCarrier {
    fn of(surface: &dyn vcad_kernel_geom::Surface) -> Option<Self> {
        let any = surface.as_any();
        if let Some(t) = any.downcast_ref::<vcad_kernel_geom::TorusSurface>() {
            let axis = t.axis.into_inner();
            return Some(Self::Ring(t.center, axis, t.major_radius, t.minor_radius));
        }
        let c = any.downcast_ref::<vcad_kernel_geom::ConeSurface>()?;
        Some(Self::Cone(c.apex, c.axis.into_inner(), c.half_angle))
    }

    fn surface(&self) -> Box<dyn vcad_kernel_geom::Surface> {
        match *self {
            Self::Ring(center, axis, major, minor) => {
                let mut t = vcad_kernel_geom::TorusSurface::new(major, minor);
                let plane = vcad_kernel_geom::Plane::from_normal(center, axis);
                (t.center, t.axis, t.ref_dir) = (center, plane.normal_dir, plane.x_dir);
                Box::new(t)
            }
            Self::Cone(apex, axis, half_angle) => {
                let mut c = vcad_kernel_geom::ConeSurface::new(half_angle);
                let plane = vcad_kernel_geom::Plane::from_normal(apex, axis);
                (c.apex, c.axis, c.ref_dir) = (apex, plane.normal_dir, plane.x_dir);
                Box::new(c)
            }
        }
    }

    /// Distance from `v` to the surface, and the surface's normal there.
    fn near(&self, v: &Point3) -> Option<(f64, Vec3)> {
        let (Self::Ring(from, axis, ..) | Self::Cone(from, axis, _)) = *self;
        let d = *v - from;
        let height = d.dot(axis);
        let out = d - axis * height;
        let radius = out.norm();
        if radius < 1e-9 {
            return None;
        }
        let out = out / radius;
        match *self {
            Self::Ring(.., major, minor) => {
                let (x, tube) = (radius - major, (radius - major).hypot(height));
                let normal = (out * x + axis * height) / tube;
                (tube > 1e-9).then(|| ((tube - minor).abs(), normal))
            }
            Self::Cone(.., half) => {
                let normal = out * half.cos() - axis * half.sin();
                (height > 0.0).then(|| (d.dot(normal).abs(), normal))
            }
        }
    }
}

/// Analytic quadric carriers of the two operands, used to push the mesh
/// fallback's vertices back onto the surfaces they came from.
///
/// The mesh boolean works on tessellations: operand triangles get split by
/// the other operand's carrier planes and the seams re-welded, so vertices
/// that belong to a sphere end up on chords, midpoints, and snapped seam
/// positions — measured up to ~0.6 mm off a R25 sphere, versus a 0.03 mm
/// chord sag. Planes and cylinders come through exact; spheres do not.
///
/// The repair is conservative by construction:
///  - a vertex is only moved if some quadric is within `BAND` of it, the
///    move is small, and exactly ONE quadric claims it (seam vertices
///    between two quadrics are left alone);
///  - a vertex lying on one operand plane is projected ALONG that plane
///    (onto the plane∩sphere circle), so planar faces stay planar;
///  - a vertex on two or more planes (a box edge) is never moved.
struct QuadricCtx {
    spheres: Vec<(Point3, f64)>,
    cylinders: Vec<(Point3, Vec3, f64)>,
    /// Rings and cones: never a target, but a vertex of one that passes near
    /// a sphere or cylinder must not be dragged onto that.
    others: Vec<RoundCarrier>,
    planes: Vec<(Point3, Vec3)>,
}

impl QuadricCtx {
    /// Distance band within which a vertex is considered to belong to a
    /// quadric. Must exceed the worst observed off-surface error (~0.6 mm)
    /// with margin, while staying below feature scale.
    const BAND: f64 = 0.75;
    /// In-plane snap band for plane-constrained projection. Wider than
    /// `BAND` because a plane at height h from the sphere center amplifies
    /// radial error by 1/sin(phi): a 0.62 mm radial error at h = 19.8 on a
    /// R25 sphere shows up as 0.93 mm in the plane.
    const INPLANE_BAND: f64 = 1.3;
    /// Vertices within this of the surface are already correct — leave
    /// them; only genuinely displaced vertices are snapped. This is what
    /// keeps legitimate geometry that merely passes near a quadric safe.
    const GOOD_EPS: f64 = 0.02;

    fn collect(a: &BRepSolid, b: &BRepSolid) -> Self {
        let mut ctx = QuadricCtx {
            spheres: Vec::new(),
            cylinders: Vec::new(),
            others: Vec::new(),
            planes: Vec::new(),
        };
        let mut plane_keys: vcad_kernel_math::hash::HashSet<(i64, i64, i64, i64)> =
            vcad_kernel_math::hash::HashSet::default();
        for solid in [a, b] {
            for surface in &solid.geometry.surfaces {
                let any = surface.as_any();
                if let Some(s) = any.downcast_ref::<vcad_kernel_geom::SphereSurface>() {
                    let r = s.radius.abs();
                    if r > 1e-9
                        && !ctx
                            .spheres
                            .iter()
                            .any(|(c, cr)| (*c - s.center).norm() < 1e-6 && (cr - r).abs() < 1e-6)
                    {
                        ctx.spheres.push((s.center, r));
                    }
                } else if let Some(c) = any.downcast_ref::<vcad_kernel_geom::CylinderSurface>() {
                    let r = c.radius.abs();
                    let axis = c.axis.into_inner();
                    if r > 1e-9
                        && !ctx.cylinders.iter().any(|(cc, ca, cr)| {
                            (cr - r).abs() < 1e-6 && ca.cross(axis).norm() < 1e-6 && {
                                let d = *cc - c.center;
                                (d - axis * d.dot(axis)).norm() < 1e-6
                            }
                        })
                    {
                        ctx.cylinders.push((c.center, axis, r));
                    }
                } else if let Some(other) = RoundCarrier::of(surface.as_ref()) {
                    if !ctx.others.contains(&other) {
                        ctx.others.push(other);
                    }
                } else if let Some(p) = any.downcast_ref::<vcad_kernel_geom::Plane>() {
                    // Dedupe coincident carriers: a triangle-soup operand
                    // contributes one Plane per triangle, and thousands of
                    // copies of the same carrier would pin every vertex as
                    // "on two planes". Canonical key: normal with its
                    // largest component made positive, plus signed offset.
                    let mut n = p.normal_dir.into_inner();
                    let amax = n.x.abs().max(n.y.abs()).max(n.z.abs());
                    let flip = if n.x.abs() == amax {
                        n.x < 0.0
                    } else if n.y.abs() == amax {
                        n.y < 0.0
                    } else {
                        n.z < 0.0
                    };
                    if flip {
                        n = -n;
                    }
                    let o = p.origin;
                    let d = (o - Point3::origin()).dot(n);
                    let key = (
                        (n.x * 1e6).round() as i64,
                        (n.y * 1e6).round() as i64,
                        (n.z * 1e6).round() as i64,
                        (d * 1e4).round() as i64,
                    );
                    if plane_keys.insert(key) {
                        ctx.planes.push((o, n));
                    }
                }
            }
        }
        ctx
    }

    /// Append this context's quadrics as dormant surfaces on a geometry
    /// store, so `collect` on a chained boolean rediscovers them.
    fn stash_into(&self, geom: &mut vcad_kernel_geom::GeometryStore) {
        for (c, r) in &self.spheres {
            let mut s = vcad_kernel_geom::SphereSurface::new(*r);
            s.center = *c;
            geom.add_surface(Box::new(s));
        }
        for (c, axis, r) in &self.cylinders {
            let mut cy = vcad_kernel_geom::CylinderSurface::new(*r);
            cy.center = *c;
            cy.axis = vcad_kernel_math::Dir3::new_normalize(*axis);
            geom.add_surface(Box::new(cy));
        }
        for other in &self.others {
            geom.add_surface(other.surface());
        }
    }

    /// Does this vertex belong to a ring or cone rather than to the sphere
    /// or cylinder it is `error` away from? It has to be nearer to it, and
    /// one of the facets around it has to run along it.
    fn is_on_another(&self, v: &Point3, error: f64, facet_normals: &[Vec3]) -> bool {
        const ALONG: f64 = 0.95;
        self.others.iter().any(|other| {
            other.near(v).is_some_and(|(apart, normal)| {
                apart < error && facet_normals.iter().any(|n| n.dot(normal).abs() > ALONG)
            })
        })
    }

    fn project_mesh(&self, mesh: &mut TriangleMesh) {
        let dbg = std::env::var_os("VCAD_PROJ_DEBUG").is_some();
        if self.spheres.is_empty() && self.cylinders.is_empty() {
            return;
        }
        // Per-vertex incident triangle normals. The constraint a vertex
        // lives under is decided LOCALLY: an incident face whose normal a
        // nearby quadric cannot explain is a planar feature the vertex
        // must stay on. Global plane lists cannot do this — a tessellated
        // sphere contributes one facet carrier per triangle and pins
        // everything.
        let nv = mesh.vertices.len() / 3;
        let mut inc: Vec<Vec<Vec3>> = vec![Vec::new(); nv];
        for t in mesh.indices.as_chunks::<3>().0 {
            let g = |k: u32| {
                Point3::new(
                    mesh.vertices[(k as usize) * 3] as f64,
                    mesh.vertices[(k as usize) * 3 + 1] as f64,
                    mesh.vertices[(k as usize) * 3 + 2] as f64,
                )
            };
            let (a, b, c) = (g(t[0]), g(t[1]), g(t[2]));
            let n = (b - a).cross(c - a);
            let l = n.norm();
            if l < 1e-12 {
                continue;
            }
            let n = n / l;
            for &k in t {
                let bucket = &mut inc[k as usize];
                if !bucket.iter().any(|m| m.dot(n).abs() > 0.996) {
                    bucket.push(n);
                }
            }
        }
        let mut moved = 0usize;
        for (vi, chunk) in mesh.vertices.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let v = Point3::new(chunk[0] as f64, chunk[1] as f64, chunk[2] as f64);
            // Split incident normals into quadric-explained and planar.
            let mut planar: Vec<Vec3> = Vec::new();
            for n in &inc[vi] {
                if !self.normal_explained(&v, n) && !planar.iter().any(|m| m.dot(n).abs() > 0.996) {
                    planar.push(*n);
                }
            }
            if planar.len() >= 2 {
                continue; // feature edge or corner: pinned
            }
            let mean_n = {
                let mut m = Vec3::zeros();
                for n in &inc[vi] {
                    // Orient consistently before averaging: flip toward the
                    // first normal so opposite-facing duplicates don't cancel.
                    let r = inc[vi][0];
                    m += if n.dot(r) < 0.0 { -*n } else { *n };
                }
                let l = m.norm();
                if l > 1e-9 {
                    Some(m / l)
                } else {
                    None
                }
            };
            if let Some(p) = self.project_point(&v, planar.first(), mean_n.as_ref(), &inc[vi]) {
                moved += 1;
                chunk[0] = p.x as f32;
                chunk[1] = p.y as f32;
                chunk[2] = p.z as f32;
            }
        }
        if dbg {
            eprintln!(
                "[proj] spheres={} cyls={} moved={} of {}",
                self.spheres.len(),
                self.cylinders.len(),
                moved,
                nv
            );
        }
    }

    /// Can any nearby quadric's surface normal at `v` explain the incident
    /// facet normal `n`? Facet normals of a tessellated quadric lag the true
    /// normal by up to the facet's angular pitch; 25 degrees of slack covers
    /// coarse tessellations without absorbing genuinely planar features.
    fn normal_explained(&self, v: &Point3, n: &Vec3) -> bool {
        const COS_SLACK: f64 = 0.90; // ~25 degrees
        for (c, r) in &self.spheres {
            let d = *v - *c;
            let dist = d.norm();
            if (dist - r).abs() < Self::BAND && dist > 1e-9 && (d / dist).dot(n).abs() > COS_SLACK {
                return true;
            }
        }
        for (c, axis, r) in &self.cylinders {
            let d = *v - *c;
            let radial = d - *axis * d.dot(*axis);
            let dist = radial.norm();
            if (dist - r).abs() < Self::BAND
                && dist > 1e-9
                && (radial / dist).dot(n).abs() > COS_SLACK
            {
                return true;
            }
        }
        false
    }

    fn project_point(
        &self,
        v: &Point3,
        plane_n: Option<&Vec3>,
        mean_n: Option<&Vec3>,
        facet_normals: &[Vec3],
    ) -> Option<Point3> {
        // A single planar constraint from the caller: the vertex lies on a
        // planar feature through v with this normal, and must stay in it.
        let on_planes: Vec<(Point3, Vec3)> = plane_n.map(|n| (*v, *n)).into_iter().collect();

        // Classify against every quadric: `good` = already on it,
        // `bad` = near it but displaced.
        let mut sph_good: Vec<usize> = Vec::new();
        let mut sph_bad: Vec<usize> = Vec::new();
        for (i, (c, r)) in self.spheres.iter().enumerate() {
            let e = ((*v - *c).norm() - r).abs();
            if e <= Self::GOOD_EPS {
                sph_good.push(i);
            } else if e < Self::BAND {
                sph_bad.push(i);
            }
        }
        let mut cyl_good: Vec<usize> = Vec::new();
        let mut cyl_bad: Vec<usize> = Vec::new();
        for (i, (c, axis, r)) in self.cylinders.iter().enumerate() {
            let d = *v - *c;
            let radial = d - *axis * d.dot(*axis);
            let e = (radial.norm() - r).abs();
            if e <= Self::GOOD_EPS {
                cyl_good.push(i);
            } else if e < Self::BAND {
                cyl_bad.push(i);
            }
        }

        let bads = sph_bad.len() + cyl_bad.len();
        if bads == 0 {
            return None; // on-surface or far from everything
        }
        let from_spheres = sph_bad.iter().map(|&i| {
            let (c, r) = self.spheres[i];
            ((*v - c).norm() - r).abs()
        });
        let from_cylinders = cyl_bad.iter().map(|&i| {
            let (c, axis, r) = self.cylinders[i];
            let d = *v - c;
            ((d - axis * d.dot(axis)).norm() - r).abs()
        });
        let error = from_spheres.chain(from_cylinders).fold(f64::MAX, f64::min);
        if self.is_on_another(v, error, facet_normals) {
            return None;
        }

        // Seam cases: displaced from a sphere while on (or also displaced
        // from) a cylinder whose axis passes through the sphere center —
        // the intersection is an exact circle; snap onto it. This keeps
        // the vertex on the cylinder too.
        if on_planes.is_empty() && sph_bad.len() == 1 && (cyl_good.len() + cyl_bad.len()) == 1 {
            let ci = *cyl_good.first().or(cyl_bad.first()).unwrap();
            let (sc, sr) = self.spheres[sph_bad[0]];
            let (cc, axis, cr) = self.cylinders[ci];
            if let Some(p) = Self::seam_circle(v, &sc, sr, &cc, &axis, cr) {
                return Some(p).filter(|p| (*p - *v).norm() < Self::INPLANE_BAND);
            }
            // Osculating pair (equal radii, axis through the sphere center):
            // no seam circle exists — the composite surface hands off from
            // sphere to cylinder AT the tangency plane, and near it the two
            // agree to second order, so the projector used to stand down and
            // leave the whole band unrepaired. The vertex's own facets say
            // which surface it belongs to: sphere normals carry an axial
            // component (t/R at axial offset t), cylinder normals carry none.
            let co = sc - cc;
            let axis_through_center = (co - axis * co.dot(axis)).norm() < 1e-6;
            if axis_through_center && (sr - cr).abs() < 0.5 {
                if let Some(n) = mean_n {
                    let d = *v - sc;
                    let t = d.dot(axis);
                    let expected_axial = (t / sr).abs().min(1.0);
                    let axial = n.dot(axis).abs();
                    // Choose whichever surface predicts the observed facet
                    // orientation better: a sphere at this axial offset would
                    // show |n·axis| ~ t/R; a cylinder shows ~0.
                    let p = if (axial - expected_axial).abs() < axial {
                        let dist = d.norm();
                        if dist < 1e-9 {
                            return None;
                        }
                        sc + d * (sr / dist)
                    } else {
                        let radial = d - axis * t;
                        let rl = radial.norm();
                        if rl < 1e-9 {
                            return None;
                        }
                        *v - radial + radial * (cr / rl)
                    };
                    return Some(p).filter(|p| (*p - *v).norm() < Self::INPLANE_BAND);
                }
            }
            return None;
        }
        if on_planes.is_empty() && cyl_bad.len() == 1 && sph_good.len() == 1 && sph_bad.is_empty() {
            let (sc, sr) = self.spheres[sph_good[0]];
            let (cc, axis, cr) = self.cylinders[cyl_bad[0]];
            if let Some(p) = Self::seam_circle(v, &sc, sr, &cc, &axis, cr) {
                return Some(p).filter(|p| (*p - *v).norm() < Self::INPLANE_BAND);
            }
            return None;
        }
        if !sph_good.is_empty() || !cyl_good.is_empty() {
            return None; // already on some quadric; no clean target
        }
        if bads >= 2 {
            return None; // multi-quadric displacement with no analytic seam
        }

        // Single displaced quadric.
        if let Some(&i) = sph_bad.first() {
            let (c, r) = self.spheres[i];
            let d = *v - c;
            let dist = d.norm();
            if dist < 1e-9 {
                return None;
            }
            let p = if let Some((o, n)) = on_planes.first() {
                // Stay in the plane: project onto the plane∩sphere circle.
                let h = (c - *o).dot(*n);
                let rc2 = r * r - h * h;
                if rc2 <= 1e-12 {
                    return None;
                }
                let rc = rc2.sqrt();
                let cc = c - *n * h;
                let mut u = *v - cc;
                u -= *n * u.dot(*n);
                let ul = u.norm();
                if ul < 1e-9 || (ul - rc).abs() >= Self::INPLANE_BAND {
                    return None;
                }
                cc + u * (rc / ul)
            } else {
                c + d * (r / dist)
            };
            return Some(p).filter(|p| (*p - *v).norm() < Self::INPLANE_BAND);
        }
        if let Some(&i) = cyl_bad.first() {
            let (c, axis, r) = self.cylinders[i];
            let d = *v - c;
            let radial = d - axis * d.dot(axis);
            let dist = radial.norm();
            if dist < 1e-9 || !on_planes.is_empty() {
                return None; // plane-constrained cylinder: skip
            }
            if dist > r || !Self::on_cylinder_wall(&d, &axis, r, facet_normals) {
                return None; // corner of another wall near the endless carrier
            }
            let p = *v - radial + radial * (r / dist);
            return Some(p).filter(|p| (*p - *v).norm() < Self::INPLANE_BAND);
        }
        None
    }

    /// Does one of the facets around a vertex belong to the wall of this
    /// cylinder? `d` is the vertex relative to a point on the axis.
    ///
    /// The carrier is stored without its ends, so "close to the cylinder"
    /// is not enough: the corner of any other wall that passes near the
    /// extension of a hole would be dragged onto it (up to 0.7 mm). A wall
    /// facet is recognizable: it runs parallel to the axis and is a chord of
    /// the circle, so its plane passes the axis closer than `r`, by at most
    /// the chord's sag. A flat wall tangent to the cylinder passes at `r`.
    fn on_cylinder_wall(d: &Vec3, axis: &Vec3, r: f64, facet_normals: &[Vec3]) -> bool {
        /// Relative sag of the coarsest wall, 32 segments, with a margin.
        const WALL_SAG: f64 = 0.0055;
        /// Mesh cuts leave thin wall facets slightly tilted: allowed lean
        /// against the axis, and the sag such a facet can show.
        const MAX_LEAN: f64 = 0.1;
        const MAX_FACET_SAG: f64 = 0.013;
        /// Below this the facet is tangent, not a chord.
        const MIN_SAG: f64 = 1e-4;
        let dist = (*d - *axis * d.dot(*axis)).norm();
        dist >= r * (1.0 - WALL_SAG)
            && facet_normals.iter().any(|n| {
                let sag = 1.0 - d.dot(*n).abs() / r;
                n.dot(*axis).abs() < MAX_LEAN && (MIN_SAG..MAX_FACET_SAG).contains(&sag)
            })
    }

    /// Intersection circle of a sphere and a cylinder whose axis passes
    /// through the sphere center; projection of `v` onto it, or None when
    /// the configuration is not that special case.
    fn seam_circle(
        v: &Point3,
        sc: &Point3,
        sr: f64,
        cc: &Point3,
        axis: &Vec3,
        cr: f64,
    ) -> Option<Point3> {
        let co = *sc - *cc;
        let off = co - *axis * co.dot(*axis);
        if off.norm() > 1e-6 || sr * sr <= cr * cr {
            return None;
        }
        let h = (sr * sr - cr * cr).sqrt();
        let d = *v - *sc;
        let t = d.dot(*axis);
        let radial = d - *axis * t;
        let rl = radial.norm();
        if rl < 1e-9 {
            return None;
        }
        let t_seam = if t >= 0.0 { h } else { -h };
        Some(*sc + *axis * t_seam + radial * (cr / rl))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Closed box from `lo` to `hi`.
    fn block(lo: [f32; 3], hi: [f32; 3]) -> TriangleMesh {
        let mut m = TriangleMesh::new();
        for i in 0..8 {
            (m.vertices).extend((0..3).map(|k| if i >> k & 1 == 0 { lo[k] } else { hi[k] }));
        }
        m.indices = vec![
            0, 2, 3, 0, 3, 1, 4, 5, 7, 4, 7, 6, 0, 1, 5, 0, 5, 4, //
            2, 6, 7, 2, 7, 3, 0, 4, 6, 0, 6, 2, 1, 3, 7, 1, 7, 5,
        ];
        m
    }

    /// A tool 200 mm long that shaves 0.05 mm off a block 10 mm wide.
    #[test]
    fn leftover_material_is_seen_when_the_tool_only_grazes() {
        let part = block([0.0; 3], [10.0; 3]);
        let tool = block([9.95, -100.0, -1.0], [30.0, 100.0, 11.0]);
        let shaved = block([0.0; 3], [9.95, 10.0, 10.0]);
        assert!(difference_left_tool_material(&part, &part, &tool));
        assert!(!difference_left_tool_material(&shaved, &part, &tool));
    }

    #[test]
    fn a_tool_beside_the_part_leaves_nothing_behind() {
        let part = block([0.0; 3], [10.0; 3]);
        let tool = block([10.0, 0.0, 0.0], [20.0, 10.0, 10.0]);
        assert!(!difference_left_tool_material(&part, &part, &tool));
    }

    /// One triangle of a block, split at an edge its neighbour keeps whole,
    /// the new corner 0.01 mm beside that edge: the kind of seam an earlier
    /// cut leaves until the export repairs it. The next cut has to end closed.
    #[test]
    fn a_cut_into_triangles_with_an_unpaired_seam_is_closed() {
        let mut part = block([0.0; 3], [20.0, 10.0, 10.0]);
        let [a, b, c] = [part.indices[12], part.indices[13], part.indices[14]];
        let at = |v: u32| part.vertices[3 * v as usize..][..3].to_vec();
        let (pa, pb, pc) = (at(a), at(b), at(c));
        let middle: Vec<f32> = (0..3).map(|k| 0.5 * (pa[k] + pb[k])).collect();
        let to_c = (0..3)
            .map(|k| (pc[k] - middle[k]).powi(2))
            .sum::<f32>()
            .sqrt();
        let new = (part.vertices.len() / 3) as u32;
        (part.vertices).extend((0..3).map(|k| middle[k] + 0.01 * (pc[k] - middle[k]) / to_c));
        part.indices.splice(12..15, [a, new, c, new, b, c]);

        let tool = block([5.0, 3.0, -1.0], [9.0, 7.0, 11.0]);
        let quadrics = QuadricCtx {
            others: Vec::new(),
            spheres: vec![],
            cylinders: vec![],
            planes: vec![],
        };
        let cut = mesh_fallback(&part, &tool, BooleanOp::Difference, &quadrics, false)
            .unwrap()
            .to_mesh(32);
        assert_eq!(crate::mesh_report(&cut).open_edges, 0);
        let volume = crate::validate::mesh_signed_volume(&cut);
        assert!((volume - 1840.0).abs() < 0.5, "volume {volume}");
    }

    /// Who asks for an exact result only gets none of triangles, and doesn't wait
    /// for a mesh boolean: a cut of a triangle part, and one refused for its
    /// crowded face.
    #[test]
    fn only_an_exact_result_is_no_mesh_boolean() {
        let prism = vcad_kernel_primitives::make_prism;
        let part = crate::mesh::mesh_to_brep(&tessellate_brep(&prism(90, 20.0, 5.0), 32));
        let tool = prism(6, 5.0, 5.0);
        let crowded = (prism(400, 20.0, 5.0), prism(390, 21.0, 5.0));
        for (a, b) in [(&part, &tool), (&crowded.0, &crowded.1)] {
            let cut = || boolean_op_reported(a, b, BooleanOp::Difference, 32);
            assert!(matches!(exact_only(cut), Err(BooleanError::NotExact)));
            assert!(cut().is_ok());
        }
    }

    /// Two outlines on one plane: with 400 corners each, their lines would cut
    /// each other's flat face into thousands of pieces.
    #[test]
    fn hundreds_of_lines_on_one_face_are_not_cut_exactly() {
        let prism = vcad_kernel_primitives::make_prism;
        let few = facets_meet_few_faces(&prism(90, 20.0, 5.0), &prism(80, 21.0, 5.0), 32);
        assert_eq!(few, Ok(()));
        let (a, b) = (prism(400, 20.0, 5.0), prism(390, 21.0, 5.0));
        let (_, report) = boolean_op_reported(&a, &b, BooleanOp::Union, 32).unwrap();
        let reason = report.reason.expect("made on triangles");
        assert!(matches!(reason, DegradeReason::CrowdedFace { lines } if lines > 300));
        assert!(reason.to_string().contains("one face is crossed by"));
    }

    /// Wall r 20 around Z. Corners are given as (radius, angle in degrees),
    /// facets by the angle of their normal and their lean against the axis.
    fn on_wall(radius: f64, corner_deg: f64, facet_deg: f64, lean: f64) -> bool {
        let (c, f) = (corner_deg.to_radians(), facet_deg.to_radians());
        let d = Vec3::new(radius * c.cos(), radius * c.sin(), 7.0);
        let flat = (1.0 - lean * lean).sqrt();
        let n = Vec3::new(flat * f.cos(), flat * f.sin(), lean);
        QuadricCtx::on_cylinder_wall(&d, &Vec3::new(0.0, 0.0, 1.0), 20.0, &[n])
    }

    #[test]
    fn own_corners_of_a_cylinder_wall_are_recognized() {
        // 32 segments: the facet's normal is half a segment from its corner.
        let half = 180.0 / 32.0;
        assert!(on_wall(20.0, 0.0, half, 0.0));
        // Cut in the middle of the chord: as far inside as a corner can be.
        assert!(on_wall(20.0 * half.to_radians().cos(), half, half, 0.0));
        // Thin facet left by a mesh cut, leaning a little (sag still seen).
        assert!(on_wall(19.95, 0.0, 2.0, 0.005));
    }

    #[test]
    fn corners_of_flat_walls_near_a_cylinder_are_not_its_own() {
        // Flat wall tangent to the cylinder, corner beside the tangent line.
        let corner = Vec3::new(20.0, 3.0, 0.0);
        let r = corner.norm();
        assert!(!on_wall(r, 3f64.atan2(20.0).to_degrees(), 0.0, 0.0));
        // Flat wall across the cylinder, 0.5 mm inside.
        assert!(!on_wall(19.5, 0.0, 0.0, 0.0));
        // Face square to the axis, and a corner without any usable facet.
        assert!(!on_wall(20.0, 0.0, 0.0, 1.0));
        let d = Vec3::new(20.0, 0.0, 0.0);
        let axis = Vec3::new(0.0, 0.0, 1.0);
        assert!(!QuadricCtx::on_cylinder_wall(&d, &axis, 20.0, &[]));
    }
}
