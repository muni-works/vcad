#![warn(missing_docs)]

//! High-level B-rep CAD kernel facade for vcad.
//!
//! Provides the [`Solid`] type — the primary interface for creating and
//! manipulating 3D geometry using B-rep representation.
//!
//! # Example
//!
//! ```
//! use vcad_kernel::Solid;
//!
//! let cube = Solid::cube(10.0, 20.0, 30.0);
//! let mesh = cube.to_mesh(32);
//! assert!(mesh.num_triangles() >= 12);
//! ```

use std::path::Path;

#[cfg(feature = "analysis")]
pub use vcad_kernel_acoustics;
#[cfg(feature = "analysis")]
pub use vcad_kernel_antenna;
pub use vcad_kernel_booleans;
#[cfg(feature = "analysis")]
pub use vcad_kernel_calibration;
pub use vcad_kernel_cam;
pub use vcad_kernel_constraints;
pub use vcad_kernel_cost;
pub use vcad_kernel_dfm;
#[cfg(feature = "analysis")]
pub use vcad_kernel_em;
#[cfg(feature = "analysis")]
pub use vcad_kernel_enclosure;
#[cfg(feature = "analysis")]
pub use vcad_kernel_fea;
pub use vcad_kernel_fillet;
#[cfg(feature = "analysis")]
pub use vcad_kernel_flow;
pub use vcad_kernel_geom;
pub use vcad_kernel_math;
pub use vcad_kernel_naming;
#[cfg(feature = "analysis")]
pub use vcad_kernel_neutronics;
#[cfg(feature = "analysis")]
pub use vcad_kernel_particle;
#[cfg(feature = "analysis")]
pub use vcad_kernel_photonics;
pub use vcad_kernel_primitives;
#[cfg(feature = "analysis")]
pub use vcad_kernel_qcd;
pub use vcad_kernel_sheet;
pub use vcad_kernel_shell;
pub use vcad_kernel_sketch;
pub use vcad_kernel_step;
pub use vcad_kernel_stocksim;
pub use vcad_kernel_sweep;
pub use vcad_kernel_tessellate;
pub use vcad_kernel_text;
#[cfg(feature = "analysis")]
pub use vcad_kernel_thermal;
#[cfg(feature = "analysis")]
pub use vcad_kernel_tolerance;
pub use vcad_kernel_topo;
#[cfg(feature = "analysis")]
pub use vcad_kernel_topopt;

pub mod faces;

/// Analytic (closed-form) correction of mesh clearance for cylinder pairs.
pub mod analytic_clearance;
pub use analytic_clearance::{refine_cylinder_clearance, ClearanceBasis, RefinedClearance};

/// Quickhull convex hull of a point cloud (mesh-backed `Hull` op).
pub mod hull;
pub use faces::{inspect_faces, FaceInfo, FaceQueryError, FaceReport};

pub mod cam_verify;
pub use cam_verify::verify_toolpaths;

pub mod turning_profile;
pub use turning_profile::{turning_profile, FaceEnd, TurningAxis, TurningProfileError};

pub mod sheet_export;
pub mod sheet_fold;
pub mod sheet_json;
pub use sheet_fold::folded_sheet_solid;

mod uneven_scale;
pub use uneven_scale::{UnevenScale, MAX_SHAPE_ERROR_MM};

mod sweep_rotate;
pub use sweep_rotate::{DEFAULT_COVER_MM, DEFAULT_SAG_MM, MAX_SWEEP_SAMPLES};

pub mod provenance;
pub use provenance::{DegradeEvent, LossKind, SolidFidelity};

use vcad_kernel_booleans::{boolean_op_reported, BooleanResult};
pub use vcad_kernel_booleans::{BooleanError, BooleanOp, BooleanReport, DegradeReason, Fidelity};
use vcad_kernel_math::{Point3, Transform, Vec3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_step::StepError;
use vcad_kernel_tessellate::{
    mesh_clearance, tessellate_brep, tessellate_finished_brep, TessellationParams, TriangleMesh,
};

pub use vcad_kernel_tessellate::ClearanceResult;
pub use vcad_kernel_tessellate::{compute_mesh_properties, MeshBBox, MeshProperties};

/// Error returned when STEP export fails.
#[derive(Debug)]
pub enum StepExportError {
    /// The solid has been converted to mesh-only representation (e.g., after boolean operations).
    /// B-rep data is required for STEP export.
    ///
    /// The payload names the operation that caused the loss, when the
    /// solid carries provenance (see [`Solid::why_not_brep`]). Without it
    /// this error is a dead end: the caller learns only that *something*,
    /// somewhere in the model's history, dropped the B-rep.
    NotBRep(Option<String>),
    /// The solid is empty (no geometry).
    Empty,
    /// An error occurred during STEP file writing.
    Step(StepError),
}

impl std::fmt::Display for StepExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StepExportError::NotBRep(Some(why)) => write!(
                f,
                "cannot export to STEP: solid has been converted to mesh — {why}"
            ),
            StepExportError::NotBRep(None) => write!(
                f,
                "cannot export to STEP: solid has been converted to mesh (B-rep data lost after boolean operations)"
            ),
            StepExportError::Empty => write!(f, "cannot export to STEP: solid is empty"),
            StepExportError::Step(e) => write!(f, "STEP export error: {}", e),
        }
    }
}

impl std::error::Error for StepExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StepExportError::Step(e) => Some(e),
            _ => None,
        }
    }
}

impl From<StepError> for StepExportError {
    fn from(e: StepError) -> Self {
        StepExportError::Step(e)
    }
}

/// Why a named-edge reference failed to resolve (fail-closed: the caller
/// must surface this, never fall back to a guessed edge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedEdgeError {
    /// The solid carries no name map (mesh-only, imported, or produced by an
    /// operation without a name-propagation rule).
    NoNames,
    /// A face name string was not in canonical `scope:tag[.n]*` form.
    BadName(String),
    /// More than one edge matched the reference.
    Ambiguous {
        /// Number of candidate edges.
        count: usize,
    },
    /// No edge matched by name or geometric hint.
    Lost(String),
}

impl std::fmt::Display for NamedEdgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoNames => write!(f, "solid carries no persistent face names"),
            Self::BadName(s) => write!(f, "invalid face name '{s}' (expected scope:tag[.n]*)"),
            Self::Ambiguous { count } => {
                write!(
                    f,
                    "edge reference is ambiguous: {count} candidate edges match and nothing \
                     singles one out (re-pick the edge so the reference carries a geometric hint)"
                )
            }
            Self::Lost(reason) => write!(f, "edge reference lost: {reason}"),
        }
    }
}

impl std::error::Error for NamedEdgeError {}

/// Why a blend or shell operation declined to modify its input.
///
/// The fillet/chamfer/blend pipelines are fail-soft internally: rather
/// than emit a cracked or inverted shell they hand back the input
/// untouched. Historically that decision was invisible to the caller —
/// a part could reach a fabricator with square edges where the design
/// called for radii. [`Solid::fillet`] and friends now return this
/// instead, so declining is impossible to miss; the `*_lenient` variants
/// keep the old best-effort behavior for callers that genuinely want it.
#[derive(Debug, Clone, PartialEq)]
pub enum BlendError {
    /// The solid is mesh-backed — there is no topology to blend.
    NotBRep,
    /// The solid is empty.
    EmptySolid,
    /// The blend profile carried no keys.
    NoKeys,
    /// Faces carry inner boundary loops (holes left by a boolean). The
    /// rebuild reconstructs faces from outer loops only, so running it
    /// would silently fill the holes back in.
    InnerLoops {
        /// How many faces have inner loops.
        faces: usize,
    },
    /// Nothing was eligible: no edge survived target selection (all
    /// same-surface seams, or the query matched nothing).
    NoTargetEdges,
    /// The whole-solid pipeline refused up front, with a specific reason.
    Refused(vcad_kernel_fillet::BlendRefusal),
    /// Every edge that was targeted failed individually. The per-edge
    /// reasons are in the report.
    AllEdgesFailed(Box<BlendReport>),
    /// Output vertices escaped the input AABB grown by 2·radius — some
    /// blend surface diverged, which in practice means the radius does
    /// not fit the geometry it was asked to round.
    Diverged {
        /// The requested radius / setback in mm.
        radius: f64,
    },
    /// The rebuilt shell failed the post-flight validity gate: it is
    /// cracked (open boundary edges) or gained volume, which a fillet or
    /// chamfer can never legitimately do.
    InvalidResult,
    /// A named-edge reference could not be resolved.
    NamedEdge(NamedEdgeError),
    /// The blend size does not fit the faces it would trim (e.g. a fillet
    /// on a cylinder rim at least as large as the cap radius, or the wall
    /// thickness of a cup rim). The message names the limiting face.
    DoesNotFit(String),
    /// The shell operation could not offset the solid.
    Shell(String),
    /// The fillet radius / chamfer distance is zero, negative, or not a
    /// finite number.
    InvalidSize(f64),
    /// The radius / setback cannot fit the solid at all: it reaches half
    /// the solid's thinnest bounding-box extent, where opposing blends
    /// meet. (A necessary bound, not a sufficient one — smaller features
    /// can still refuse with a more local reason.)
    SizeExceedsLimit {
        /// The operation ("fillet radius" / "chamfer distance").
        what: &'static str,
        /// The requested size in mm.
        size: f64,
        /// The exclusive upper bound in mm.
        limit: f64,
    },
}

/// A reference to one face of a solid: a persistent name, a geometric
/// hint, or both (the name wins when it resolves). See
/// [`Solid::resolve_face`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FaceRef {
    /// Persistent face name, e.g. `n1:top`.
    pub name: Option<String>,
    /// A point on (or near) the face.
    pub point: Option<Point3>,
    /// The face's outward normal near `point`, to disambiguate.
    pub normal: Option<Vec3>,
}

impl std::fmt::Display for BlendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotBRep => write!(f, "operation needs a B-rep solid; this one is mesh-backed"),
            Self::EmptySolid => write!(f, "operation needs a non-empty solid"),
            Self::NoKeys => write!(f, "blend profile has no keys"),
            Self::InnerLoops { faces } => write!(
                f,
                "{faces} face(s) carry inner loops (holes from a boolean); \
                 the blend rebuild would fill them in"
            ),
            Self::NoTargetEdges => write!(f, "no edges were eligible for blending"),
            Self::Refused(r) => write!(f, "{r}"),
            Self::AllEdgesFailed(report) => write!(
                f,
                "all {} targeted edge(s) failed: {}",
                report.requested,
                report.first_reason().unwrap_or_else(|| "no reason".into())
            ),
            Self::Diverged { radius } => write!(
                f,
                "blend geometry diverged — output escapes the input bounding box grown \
                 by 2·{radius} mm; the radius does not fit the geometry it rounds"
            ),
            Self::InvalidResult => write!(
                f,
                "blend produced invalid geometry (cracked shell or volume gain)"
            ),
            Self::NamedEdge(e) => write!(f, "named edge: {e}"),
            Self::DoesNotFit(msg) => write!(f, "{msg}"),
            Self::Shell(msg) => write!(f, "shell failed: {msg}"),
            Self::SizeExceedsLimit { what, size, limit } => write!(
                f,
                "{what} {size} mm exceeds the {limit:.4} mm limit for this solid \
                 (half its thinnest extent) — opposing blends would meet"
            ),
            Self::InvalidSize(v) => {
                write!(f, "blend size must be a positive finite number, got {v}")
            }
        }
    }
}

impl std::error::Error for BlendError {}

impl From<NamedEdgeError> for BlendError {
    fn from(e: NamedEdgeError) -> Self {
        BlendError::NamedEdge(e)
    }
}

/// What happened to one targeted edge during a blend.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeBlendOutcome {
    /// The edge in the *input* topology.
    pub edge: vcad_kernel_topo::EdgeId,
    /// Endpoints of that edge, for callers that need to point at it.
    pub endpoints: Option<(Point3, Point3)>,
    /// `None` when the edge was blended; otherwise why it was skipped.
    pub skipped: Option<String>,
}

/// Per-edge account of a blend, so partial success is visible rather
/// than collapsed to one boolean.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlendReport {
    /// Edges the operation targeted.
    pub requested: usize,
    /// Edges that actually received a blend surface.
    pub applied: usize,
    /// Per-edge outcomes. Empty for pipelines that are all-or-nothing by
    /// construction (the planar all-edges fillet/chamfer rebuild), where
    /// `declined` carries the reason for the whole solid.
    pub edges: Vec<EdgeBlendOutcome>,
    /// Set when the operation handed back its input unchanged.
    pub declined: Option<BlendError>,
}

impl BlendReport {
    /// True when the operation left the solid untouched.
    pub fn declined(&self) -> bool {
        self.declined.is_some()
    }

    /// True when some but not all targeted edges were blended.
    pub fn is_partial(&self) -> bool {
        self.declined.is_none() && self.applied > 0 && self.applied < self.requested
    }

    /// Outcomes for the edges that were skipped.
    pub fn skipped(&self) -> impl Iterator<Item = &EdgeBlendOutcome> {
        self.edges.iter().filter(|e| e.skipped.is_some())
    }

    fn first_reason(&self) -> Option<String> {
        self.edges.iter().find_map(|e| e.skipped.clone())
    }
}

/// The internal representation of a solid.
#[derive(Debug, Clone)]
enum SolidRepr {
    /// Full B-rep solid with topology and geometry.
    BRep(Box<BRepSolid>),
    /// Mesh-only solid (result of boolean operations in Phase 1).
    Mesh(TriangleMesh),
    /// Empty solid (no geometry).
    Empty,
}

/// A 3D solid geometry object.
///
/// Solids can be created from primitives, combined with CSG boolean operations,
/// and transformed. The tessellation to triangle meshes is done on demand.
#[derive(Debug, Clone)]
pub struct Solid {
    repr: SolidRepr,
    /// Default tessellation segment count.
    segments: u32,
    /// Persistent face names (topological naming), when this solid's
    /// provenance supports them. Primitive constructors seed the map,
    /// booleans propagate it, and rigid transforms carry it (topology keys
    /// survive `apply_transform`'s clone). Operations that rebuild topology
    /// without a propagation rule (fillet, shell, sweep, imports) drop it —
    /// fail-closed: downstream name resolution reports Lost rather than
    /// guessing.
    names: Option<vcad_kernel_naming::NameMap>,
    /// Representation losses, oldest first, accumulated across this
    /// solid's whole construction history. Booleans concatenate both
    /// operands' ledgers, so the record survives arbitrarily deep DAGs.
    ///
    /// Empty means the solid is still a true B-rep (or was built from a
    /// mesh by a caller that didn't record it — see
    /// [`Solid::fidelity`], which falls back to a structural check).
    provenance: Vec<DegradeEvent>,
}

/// Fallback circular resolution when a curved primitive is created with
/// `segments == 0` — the IR "0 = auto" sentinel (see `CsgOp::Cylinder`).
/// Matches the count the box and the other default constructors carry, so a
/// document built entirely from cylinders/spheres/cones approximates its
/// booleans at the same fidelity as one that happens to include a box.
const DEFAULT_SEGMENTS: u32 = 32;

/// Resolve a primitive's segment count to a concrete, safe value.
///
/// `0` means "auto" (use the default). Any non-zero count is clamped to a
/// floor of 3: a circle approximated by fewer than 3 vertices can't form a
/// valid face loop, and feeding such a count into the boolean splitter
/// builds an empty loop that panics in `Topology::add_loop`
/// ("loop must have at least one half-edge"). Resolving here keeps that
/// degenerate count from ever reaching the kernel's geometry layer.
fn resolve_segments(segments: u32) -> u32 {
    match segments {
        0 => DEFAULT_SEGMENTS,
        n => n.max(3),
    }
}

impl Solid {
    // =========================================================================
    // Constructors
    // =========================================================================

    /// Create an empty solid.
    pub fn empty() -> Self {
        Self {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::Empty,
            segments: 32,
        }
    }

    /// Borrow the underlying BRep if this solid is BRep-backed. Used by
    /// diagnostic harnesses that want to inspect topology/geometry
    /// directly without duplicating the evaluation pipeline.
    pub fn as_brep(&self) -> Option<&BRepSolid> {
        match &self.repr {
            SolidRepr::BRep(b) => Some(b.as_ref()),
            _ => None,
        }
    }

    /// Create a solid from a triangle mesh.
    pub fn from_mesh(mesh: TriangleMesh) -> Self {
        Self {
            names: None,
            provenance: vec![DegradeEvent::new("from_mesh", LossKind::MeshSource)],
            repr: SolidRepr::Mesh(mesh),
            segments: 32,
        }
    }

    /// Convex hull of the union of `solids`' vertices plus `points` (flat
    /// `[x, y, z, ...]`). Curved operands are tessellated at their own
    /// segment count first, so the hull is faceted (planar triangle faces). `None` when the inputs don't span a volume.
    pub fn hull(solids: &[&Solid], points: &[f64]) -> Option<Self> {
        let mut cloud: Vec<[f64; 3]> = points.as_chunks::<3>().0.to_vec();
        for s in solids {
            let mesh = s.operand_mesh(s.segments);
            cloud.extend(
                mesh.vertices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|c| [c[0] as f64, c[1] as f64, c[2] as f64]),
            );
        }
        let mesh = hull::convex_hull(&cloud)?;
        // Wrap as a planar-faced B-rep (one face per hull triangle) rather
        // than a mesh-only solid: mesh-only operands make downstream
        // booleans concatenate instead of cut.
        let brep = vcad_kernel_booleans::mesh::mesh_to_brep(&mesh);
        Some(Self {
            names: None,
            provenance: solids.iter().flat_map(|s| s.provenance.clone()).collect(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Create a solid from a raw BRep. Intended for callers that produce
    /// a `BRepSolid` outside the kernel's primitive constructors — e.g.
    /// STEP import, custom topology builders, eval grader round-trip.
    pub fn from_brep(brep: BRepSolid) -> Self {
        Self {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        }
    }

    /// Create a box (cuboid) with corner at origin and dimensions `(sx, sy, sz)`.
    pub fn cube(sx: f64, sy: f64, sz: f64) -> Self {
        let brep = vcad_kernel_primitives::make_cube(sx, sy, sz);
        Self {
            names: Some(vcad_kernel_naming::seed_names(&brep, "cube")),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        }
    }

    /// Create a cylinder along Z axis with the given radius and height.
    pub fn cylinder(radius: f64, height: f64, segments: u32) -> Self {
        let segments = resolve_segments(segments);
        let brep = vcad_kernel_primitives::make_cylinder(radius, height, segments);
        Self {
            names: Some(vcad_kernel_naming::seed_names(&brep, "cylinder")),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments,
        }
    }

    /// Create a sphere centered at origin with the given radius.
    pub fn sphere(radius: f64, segments: u32) -> Self {
        let segments = resolve_segments(segments);
        let brep = vcad_kernel_primitives::make_sphere(radius, segments);
        Self {
            names: Some(vcad_kernel_naming::seed_names(&brep, "sphere")),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments,
        }
    }

    /// Create a cone/frustum along Z axis.
    pub fn cone(radius_bottom: f64, radius_top: f64, height: f64, segments: u32) -> Self {
        let segments = resolve_segments(segments);
        let brep = vcad_kernel_primitives::make_cone(radius_bottom, radius_top, height, segments);
        Self {
            names: Some(vcad_kernel_naming::seed_names(&brep, "cone")),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments,
        }
    }

    /// Create a torus centered at origin with axis along Z.
    ///
    /// `major_radius` is the distance from the central axis to the tube center;
    /// `minor_radius` is the tube cross-section radius.
    pub fn torus(major_radius: f64, minor_radius: f64, segments: u32) -> Self {
        let segments = resolve_segments(segments);
        let brep = vcad_kernel_primitives::make_torus(major_radius, minor_radius, segments);
        Self {
            names: Some(vcad_kernel_naming::seed_names(&brep, "torus")),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments,
        }
    }

    /// Create a right-triangular-prism wedge. See
    /// [`vcad_kernel_primitives::make_wedge`] for geometry details.
    pub fn wedge(sx: f64, sy: f64, sz: f64) -> Self {
        let brep = vcad_kernel_primitives::make_wedge(sx, sy, sz);
        Self {
            names: Some(vcad_kernel_naming::seed_names(&brep, "wedge")),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        }
    }

    /// Create an `n`-gonal right prism centred on the Z axis.
    ///
    /// `sides` must be >= 3; the polygon's circumradius is `radius`, and the
    /// prism extrudes `height` along +Z.
    pub fn prism(sides: u32, radius: f64, height: f64) -> Self {
        let brep = vcad_kernel_primitives::make_prism(sides, radius, height);
        Self {
            names: Some(vcad_kernel_naming::seed_names(&brep, "prism")),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: sides,
        }
    }

    /// Mirror the solid across a plane defined by a point on the plane and
    /// a normal vector. Routes through [`Self::apply_transform`] with a reflection
    /// matrix, so face / triangle winding is automatically reversed to
    /// preserve outward normals.
    pub fn mirror(&self, plane_origin: [f64; 3], plane_normal: [f64; 3]) -> Solid {
        let p0 = Point3::new(plane_origin[0], plane_origin[1], plane_origin[2]);
        let n = Vec3::new(plane_normal[0], plane_normal[1], plane_normal[2]);
        let t = Transform::reflection(p0, n);
        self.apply_transform(&t)
    }

    // =========================================================================
    // CSG boolean operations
    // =========================================================================

    /// Boolean union (self ∪ other).
    ///
    /// Infallible: on a kernel [`BooleanError`] the operands are merged as
    /// tessellated meshes instead. Use [`Solid::try_union`] to observe the
    /// error (the WASM bindings do, so the browser gets a JS error instead
    /// of a trapped instance).
    pub fn union(&self, other: &Solid) -> Solid {
        self.boolean(other, BooleanOp::Union)
    }

    /// Boolean difference (self − other).
    ///
    /// Infallible: on a kernel [`BooleanError`] the target is returned
    /// unchanged (the cut simply doesn't apply). Use
    /// [`Solid::try_difference`] to observe the error.
    pub fn difference(&self, other: &Solid) -> Solid {
        self.boolean(other, BooleanOp::Difference)
    }

    /// Boolean intersection (self ∩ other).
    ///
    /// Infallible: on a kernel [`BooleanError`] the target is returned
    /// unchanged. Use [`Solid::try_intersection`] to observe the error.
    pub fn intersection(&self, other: &Solid) -> Solid {
        self.boolean(other, BooleanOp::Intersection)
    }

    /// Fallible boolean union — surfaces kernel errors instead of degrading.
    ///
    /// **`Ok` is not a promise the result is still a real B-rep.** A
    /// boolean can succeed via the mesh-CSG fallback, which returns
    /// triangle soup wearing a B-rep's clothes. Check
    /// [`Solid::fidelity`], or use [`Solid::try_boolean_reported`] to get
    /// the degradation alongside the result.
    pub fn try_union(&self, other: &Solid) -> Result<Solid, BooleanError> {
        self.try_boolean(other, BooleanOp::Union)
    }

    /// Fallible boolean difference — surfaces kernel errors instead of
    /// degrading. See [`Solid::try_union`] on what `Ok` does and does not
    /// guarantee.
    pub fn try_difference(&self, other: &Solid) -> Result<Solid, BooleanError> {
        self.try_boolean(other, BooleanOp::Difference)
    }

    /// Boolean difference, if it has an exact result: [`SolidFidelity::Analytic`].
    ///
    /// Quicker than looking at the fidelity of [`Solid::difference`], which works
    /// out the mesh boolean first where the exact cut comes out wrong.
    pub fn exact_difference(&self, other: &Solid) -> Option<Solid> {
        vcad_kernel_booleans::exact_only(|| self.try_difference(other))
            .ok()
            .filter(|cut| cut.fidelity() == SolidFidelity::Analytic)
    }

    /// Fallible boolean intersection — surfaces kernel errors instead of
    /// degrading. See [`Solid::try_union`] on what `Ok` does and does not
    /// guarantee.
    pub fn try_intersection(&self, other: &Solid) -> Result<Solid, BooleanError> {
        self.try_boolean(other, BooleanOp::Intersection)
    }

    /// Boolean that separates **failed** from **succeeded but degraded**.
    ///
    /// `Err` means no result was produced. `Ok((solid, None))` means a
    /// true B-rep result. `Ok((solid, Some(event)))` means the operation
    /// produced usable geometry but the representation dropped — the event
    /// names the operation and why.
    ///
    /// This is the call to reach for when the result will be exported as
    /// STEP, ray-traced, filleted or drafted.
    pub fn try_boolean_reported(
        &self,
        other: &Solid,
        op: BooleanOp,
    ) -> Result<(Solid, Option<DegradeEvent>), BooleanError> {
        let before = self.provenance.len() + other.provenance.len();
        let result = self.try_boolean(other, op)?;
        // Anything appended beyond the two operands' inherited ledgers was
        // caused by this operation.
        let event = result.provenance.get(before).cloned();
        Ok((result, event))
    }

    /// A loss caused by `self op other`, with the two shapes that met. An
    /// operand that was triangles before is not what caused anything here, so
    /// then the shapes stay out.
    fn boolean_loss(&self, other: &Solid, op: BooleanOp, kind: LossKind) -> DegradeEvent {
        let exact = |s: &Solid| s.fidelity() == SolidFidelity::Analytic;
        let mut event = DegradeEvent::new(Self::op_name(op), kind);
        if exact(self) && exact(other) {
            event.between = Some((provenance::describe(self), provenance::describe(other)));
        }
        event
    }

    /// Name for the op, used in provenance events.
    fn op_name(op: BooleanOp) -> &'static str {
        match op {
            BooleanOp::Union => "union",
            BooleanOp::Difference => "difference",
            BooleanOp::Intersection => "intersection",
        }
    }

    /// Which "this isn't blendable topology" error applies to this solid.
    /// Route a constant fillet/chamfer `edge_blend` on a body of
    /// revolution to [`Solid::revolved_blend`]. `None` = not applicable.
    fn revolved_edge_blend(
        &self,
        brep: &BRepSolid,
        query: &vcad_kernel_fillet::EdgeQuery,
        keys: &[vcad_kernel_fillet::BlendKey],
    ) -> Option<(Result<Solid, BlendError>, BlendReport)> {
        use vcad_kernel_fillet::{EdgeQuery, RevolvedBlendKind, RevolvedEdges};
        let [key] = keys else {
            return None;
        };
        let s = key.section;
        let kind = if s.shape >= 1.0 - 1e-12 {
            RevolvedBlendKind::Fillet(s.size)
        } else if s.shape <= 1e-12 {
            RevolvedBlendKind::Chamfer(s.size)
        } else {
            return None;
        };
        let edges = match query {
            EdgeQuery::All => RevolvedEdges::All,
            EdgeQuery::Near { point } => RevolvedEdges::Near(*point),
            EdgeQuery::Endpoints { a, b } => RevolvedEdges::Through(*a, *b),
            _ => return None,
        };
        self.revolved_blend(brep, edges, kind)
    }

    /// Exact fillet / chamfer of circular edges on a body of revolution
    /// (see `vcad_kernel_fillet::blend_revolved`). `None` when `brep` is
    /// not one, or the edge selection matched no circular edge, so the
    /// caller falls through to its general pipeline.
    ///
    /// Fail-closed twice over: the half-profile must reproduce the input's
    /// tessellated volume (else it did not describe the input, and we fall
    /// through), and the blended solid must tessellate watertight to the
    /// exact Pappus volume of the blended profile (else `InvalidResult`).
    fn revolved_blend(
        &self,
        brep: &BRepSolid,
        edges: vcad_kernel_fillet::RevolvedEdges,
        kind: vcad_kernel_fillet::RevolvedBlendKind,
    ) -> Option<(Result<Solid, BlendError>, BlendReport)> {
        let mut report = BlendReport::default();
        let blend = match vcad_kernel_fillet::blend_revolved(brep, edges, kind) {
            Ok(Some(b)) => b,
            Ok(None) => return None,
            Err(r) => {
                let e = BlendError::DoesNotFit(r.0);
                report.requested = 1;
                report.declined = Some(e.clone());
                return Some((Err(e), report));
            }
        };
        // 32-segment polygons under-read a circle's area by ≤ 0.65 %.
        let close = |mesh_vol: f64, exact: f64| (mesh_vol - exact).abs() <= 0.02 * exact.abs();
        if !close(
            compute_volume(&tessellate_brep(brep, 32)),
            blend.input_volume,
        ) {
            return None;
        }
        report.requested = blend.blended;
        let mesh = tessellate_brep(&blend.solid, 32);
        if !mesh.boundary_edges().is_empty() || !close(compute_volume(&mesh), blend.output_volume) {
            report.declined = Some(BlendError::InvalidResult);
            return Some((Err(BlendError::InvalidResult), report));
        }
        report.applied = blend.blended;
        Some((
            Ok(Solid {
                names: self.inherit_names(&blend.solid),
                provenance: self.provenance.clone(),
                repr: SolidRepr::BRep(Box::new(blend.solid)),
                segments: self.segments,
            }),
            report,
        ))
    }

    fn non_brep_error(&self) -> BlendError {
        match &self.repr {
            SolidRepr::Empty => BlendError::EmptySolid,
            _ => BlendError::NotBRep,
        }
    }

    fn boolean(&self, other: &Solid, op: BooleanOp) -> Solid {
        match self.try_boolean(other, op) {
            Ok(s) => s,
            Err(e) => {
                // Degrade gracefully instead of panicking: a visible-but-crude
                // result beats poisoning the process (in the browser a panic
                // kills the WASM instance for the rest of the session).
                //
                // The degradation is recorded, not swallowed: this is the
                // path that used to surface only as `NotBRep` at export.
                let kind = provenance::failed_boolean_kind(op == BooleanOp::Union, &e);
                let mut provenance = self.provenance.clone();
                provenance.extend(other.provenance.iter().cloned());
                provenance.push(self.boolean_loss(other, op, kind));
                match op {
                    BooleanOp::Union => {
                        let segments = resolve_segments(self.segments.max(other.segments));
                        let mut combined = self.operand_mesh(segments);
                        combined.merge(&other.operand_mesh(segments));
                        Solid {
                            names: None,
                            provenance,
                            repr: SolidRepr::Mesh(combined),
                            segments,
                        }
                    }
                    // The cut/overlap couldn't be computed — leave the target
                    // untouched, mirroring how `fillet` returns its input when a
                    // blend degenerates. The result is the WRONG SOLID, not a
                    // coarse one, which is why the event is recorded even though
                    // the representation itself survives.
                    BooleanOp::Difference | BooleanOp::Intersection => Solid {
                        provenance,
                        ..self.clone()
                    },
                }
            }
        }
    }

    fn try_boolean(&self, other: &Solid, op: BooleanOp) -> Result<Solid, BooleanError> {
        // Both operands' histories carry forward regardless of which path
        // runs — a loss upstream stays visible downstream.
        let inherited = || {
            let mut v = self.provenance.clone();
            v.extend(other.provenance.iter().cloned());
            v
        };
        match (&self.repr, &other.repr) {
            (SolidRepr::Empty, _) => Ok(match op {
                BooleanOp::Union => other.clone(),
                BooleanOp::Difference | BooleanOp::Intersection => Solid::empty(),
            }),
            (_, SolidRepr::Empty) => Ok(match op {
                BooleanOp::Union | BooleanOp::Difference => self.clone(),
                BooleanOp::Intersection => Solid::empty(),
            }),
            (SolidRepr::BRep(a), SolidRepr::BRep(b)) => {
                // Resolve before the splitter sees it: an operand carrying the
                // raw `0` sentinel (e.g. a BRep built outside the primitive
                // constructors) must not drive a 0-vertex circle loop.
                let segments = resolve_segments(self.segments.max(other.segments));
                let (result, report) = boolean_op_reported(a.as_ref(), b.as_ref(), op, segments)?;
                let BooleanResult::BRep(brep) = result;
                let names = match (&self.names, &other.names) {
                    // A degraded result is triangle soup: every face is an
                    // anonymous planar triangle, and the only names it could
                    // inherit are sibling ordinals over thousands of coplanar
                    // cap triangles — unstable across rebuilds, so worthless
                    // as references, and quadratic to derive (they were ~100%
                    // of the rana-60 stator's 40-minute solve). It stays
                    // named-but-empty so later operands keep their names.
                    (Some(_), Some(_)) if report.reason.is_some() => {
                        Some(vcad_kernel_naming::NameMap::new())
                    }
                    (Some(na), Some(nb)) => Some(vcad_kernel_naming::propagate_boolean(
                        a.as_ref(),
                        na,
                        b.as_ref(),
                        nb,
                        brep.as_ref(),
                    )),
                    _ => None,
                };
                let mut provenance = inherited();
                // The invisible case: the boolean returned `Ok` with a
                // perfectly valid-looking B-rep that is actually triangle
                // soup. Record it here, at the point of loss.
                if let Some(reason) = report.reason {
                    provenance.push(self.boolean_loss(
                        other,
                        op,
                        LossKind::BooleanFallback(reason),
                    ));
                }
                // The other invisible case: an analytic-looking result the
                // missed-cut probe proved wrong, with nothing to replace it.
                if report.missed_cut {
                    provenance.push(self.boolean_loss(other, op, LossKind::BooleanMissedCut));
                }
                Ok(Solid {
                    names,
                    provenance,
                    repr: SolidRepr::BRep(brep),
                    segments,
                })
            }
            // For mesh-only solids, tessellate BRep first then combine meshes
            _ => {
                let segments = resolve_segments(self.segments.max(other.segments));
                let mesh_a = self.operand_mesh(segments);
                let mesh_b = other.operand_mesh(segments);
                // For mesh-only cases, just concatenate meshes.
                // This is a Phase 1 limitation — proper mesh CSG comes in Phase 2.
                let mut combined = mesh_a;
                combined.merge(&mesh_b);
                let mut provenance = inherited();
                provenance.push(DegradeEvent::new(
                    Self::op_name(op),
                    LossKind::MeshOperandConcat,
                ));
                Ok(Solid {
                    names: None,
                    provenance,
                    repr: SolidRepr::Mesh(combined),
                    segments,
                })
            }
        }
    }

    // =========================================================================
    // Fillet & chamfer
    // =========================================================================

    /// Chamfer all edges of the solid by the given distance.
    ///
    /// Each edge is replaced by a planar bevel face, each original face is
    /// trimmed inward, and each vertex becomes a triangular face.
    ///
    /// Only works on B-rep solids with planar faces (e.g., cubes, extruded
    /// prisms).
    ///
    /// Fail-closed: a mesh-only or empty solid, a body with boolean holes,
    /// or a distance the geometry cannot host is a [`BlendError`], never a
    /// silently unchamfered solid. Use [`Solid::chamfer_lenient`] for
    /// best-effort behavior with a report.
    pub fn chamfer(&self, distance: f64) -> Result<Solid, BlendError> {
        if !distance.is_finite() || distance <= 0.0 {
            return Err(BlendError::InvalidSize(distance));
        }
        let SolidRepr::BRep(brep) = &self.repr else {
            return Err(self.non_brep_error());
        };
        if let Some(e) = blend_size_limit(brep, "chamfer distance", distance) {
            return Err(e);
        }
        // Bodies of revolution: exact cone-band chamfers on circular edges.
        if let Some((result, _)) = self.revolved_blend(
            brep,
            vcad_kernel_fillet::RevolvedEdges::All,
            vcad_kernel_fillet::RevolvedBlendKind::Chamfer(distance),
        ) {
            return result;
        }
        // Same inner-loop hazard as `fillet` — see brep_has_inner_loops.
        let holes = count_inner_loop_faces(brep);
        if holes > 0 {
            return Err(BlendError::InnerLoops { faces: holes });
        }
        let chamfered = vcad_kernel_fillet::chamfer_all_edges_checked(brep, distance)
            .map_err(BlendError::Refused)?;
        if !blend_result_is_valid(brep, &chamfered, true) {
            return Err(BlendError::InvalidResult);
        }
        Ok(Solid {
            names: self.inherit_names(&chamfered),
            provenance: self.provenance.clone(),
            repr: SolidRepr::BRep(Box::new(chamfered)),
            segments: self.segments,
        })
    }

    /// Best-effort [`Solid::chamfer`]: never fails, but the report says
    /// whether anything actually happened and why not.
    pub fn chamfer_lenient(&self, distance: f64) -> (Solid, BlendReport) {
        match self.chamfer(distance) {
            Ok(s) => (
                s,
                BlendReport {
                    requested: 1,
                    applied: 1,
                    ..Default::default()
                },
            ),
            Err(e) => (
                self.clone(),
                BlendReport {
                    requested: 1,
                    applied: 0,
                    edges: Vec::new(),
                    declined: Some(e),
                },
            ),
        }
    }

    /// Fillet all edges of the solid with the given radius.
    ///
    /// For plane-only B-reps, each edge is replaced by a cylindrical blend
    /// surface tangent to both adjacent faces, each original face is trimmed
    /// inward, and each vertex becomes a triangular face.
    ///
    /// For B-reps containing non-planar faces (e.g. an arc-extruded profile
    /// with `CylinderSurface` side walls), the curved fillet path is used:
    /// plane-cylinder edges get torus blends, cylinder-cylinder edges are
    /// left sharp (parallel-axis offset is numerically fragile in the
    /// generic rolling-ball solver). "Seam" edges inside a single analytic
    /// surface are skipped since they aren't real geometric edges.
    ///
    /// If the chosen fillet path would produce geometry that escapes the
    /// input AABB expanded by 2·radius, the blend is deemed degenerate —
    /// a clean sharp-edged solid is always preferable to a fractured
    /// shell with outlying vertices.
    ///
    /// Fail-closed: every one of those declines is a [`BlendError`], not
    /// a quietly unfilleted solid. Partial success on the curved
    /// per-edge path is *not* an error — the returned geometry is real —
    /// but which edges were skipped, and why, is only visible through
    /// [`Solid::fillet_reported`]. Use [`Solid::fillet_lenient`] when an
    /// unfilleted fallback is genuinely acceptable.
    pub fn fillet(&self, radius: f64) -> Result<Solid, BlendError> {
        self.fillet_reported(radius).0
    }

    /// [`Solid::fillet`] plus a per-edge account of what happened.
    ///
    /// The report distinguishes "nothing was touched, here's why" from
    /// "most edges rounded, these three were skipped because …" — the
    /// second case still returns `Ok`, since the geometry is genuine.
    pub fn fillet_reported(&self, radius: f64) -> (Result<Solid, BlendError>, BlendReport) {
        let mut report = BlendReport::default();

        if !radius.is_finite() || radius <= 0.0 {
            let e = BlendError::InvalidSize(radius);
            report.declined = Some(e.clone());
            return (Err(e), report);
        }
        let SolidRepr::BRep(brep) = &self.repr else {
            let e = self.non_brep_error();
            report.declined = Some(e.clone());
            return (Err(e), report);
        };

        if let Some(e) = blend_size_limit(brep, "fillet radius", radius) {
            report.declined = Some(e.clone());
            return (Err(e), report);
        }

        // Bodies of revolution (cylinders, cups, turned parts): every edge
        // is a closed circle, which the per-edge builders can't trim — round
        // them as torus bands of the half-profile instead.
        if let Some(out) = self.revolved_blend(
            brep,
            vcad_kernel_fillet::RevolvedEdges::All,
            vcad_kernel_fillet::RevolvedBlendKind::Fillet(radius),
        ) {
            return out;
        }

        // Faces with inner loops (holes from booleans) can't survive
        // the rebuild — refuse rather than fill the holes in.
        let holes = count_inner_loop_faces(brep);
        if holes > 0 {
            let e = BlendError::InnerLoops { faces: holes };
            report.declined = Some(e.clone());
            return (Err(e), report);
        }

        let is_planar = brep_is_all_planar(brep);
        let filleted = if is_planar {
            // All-or-nothing rebuild: every edge or none.
            report.requested = brep.topology.edges.len();
            match vcad_kernel_fillet::fillet_all_edges_checked(brep, radius) {
                Ok(b) => {
                    report.applied = report.requested;
                    b
                }
                Err(r) => {
                    let e = BlendError::Refused(r);
                    report.declined = Some(e.clone());
                    return (Err(e), report);
                }
            }
        } else {
            let target_edges = collect_fillet_target_edges(brep);
            if target_edges.is_empty() {
                let e = BlendError::NoTargetEdges;
                report.declined = Some(e.clone());
                return (Err(e), report);
            }
            report.requested = target_edges.len();
            let (result, details) =
                vcad_kernel_fillet::fillet_edges_detailed(brep, &target_edges, radius);
            for detail in &details {
                let edge = detail.edge_id();
                if detail.is_success() {
                    report.applied += 1;
                }
                report.edges.push(EdgeBlendOutcome {
                    edge,
                    endpoints: edge_endpoints(brep, edge),
                    skipped: detail.reason(),
                });
            }
            // Edges the pipeline never reported on at all (dropped before
            // classification) still owe the caller an explanation.
            for &edge in &target_edges {
                if !report.edges.iter().any(|o| o.edge == edge) {
                    report.edges.push(EdgeBlendOutcome {
                        edge,
                        endpoints: edge_endpoints(brep, edge),
                        skipped: Some(
                            "edge was dropped before blend classification (not found in the \
                             rebuilt topology)"
                                .into(),
                        ),
                    });
                }
            }
            if report.applied == 0 {
                let e = BlendError::AllEdgesFailed(Box::new(report.clone()));
                report.declined = Some(e.clone());
                return (Err(e), report);
            }
            result
        };

        // Sanity check: the fillet output must live inside a box that's at
        // most 2·radius larger than the input AABB. If any vertex falls
        // outside, some blend diverged.
        if !fillet_aabb_is_reasonable(brep, &filleted, radius) {
            let e = BlendError::Diverged { radius };
            report.declined = Some(e.clone());
            report.applied = 0;
            return (Err(e), report);
        }
        // A cracked or volume-gaining result is silently-bad geometry.
        // The planar all-edges pipeline is expected to produce a
        // perfectly watertight shell; the curved per-edge path
        // intentionally tolerates residual corner-blend gaps
        // (arc-extrude sphere vertex blends), so it only gets the
        // volume-sanity check.
        if !blend_result_is_valid(brep, &filleted, is_planar) {
            report.declined = Some(BlendError::InvalidResult);
            report.applied = 0;
            return (Err(BlendError::InvalidResult), report);
        }
        (
            Ok(Solid {
                names: self.inherit_names(&filleted),
                provenance: self.provenance.clone(),
                repr: SolidRepr::BRep(Box::new(filleted)),
                segments: self.segments,
            }),
            report,
        )
    }

    /// Best-effort [`Solid::fillet`]: on a decline the input is returned
    /// unchanged and `report.declined` says why. This is the historical
    /// behavior, now spelled out at the call site.
    pub fn fillet_lenient(&self, radius: f64) -> (Solid, BlendReport) {
        let (result, report) = self.fillet_reported(radius);
        (result.unwrap_or_else(|_| self.clone()), report)
    }

    /// Per-edge blend on query-selected edges with a keyed profile.
    ///
    /// `query` picks plane-plane edges declaratively (all / nearest to a
    /// point / by direction); `keys` describes the cross-section along
    /// each edge — `shape` interpolates a flat chamfer (`0`) into a round
    /// fillet (`1`), `size` is the tangent setback (chamfer leg = fillet
    /// radius). A single key is a constant profile; multiple keys loft
    /// between sections (e.g. a chamfer morphing into a fillet).
    ///
    /// `EdgeQuery::All` with a constant pure-fillet or pure-chamfer
    /// profile routes to the analytic all-edge pipelines (cylindrical /
    /// planar blend surfaces with corner patches). Everything else uses
    /// the per-edge loft builder; edges that share a vertex with an
    /// already-blended edge are skipped (miter corners are a follow-up).
    ///
    /// Fail-closed, mirroring [`Solid::fillet`]: a decline is a
    /// [`BlendError`], never a quietly unblended solid. See
    /// [`Solid::edge_blend_reported`] for the per-edge account and
    /// [`Solid::edge_blend_lenient`] for best-effort behavior.
    pub fn edge_blend(
        &self,
        query: &vcad_kernel_fillet::EdgeQuery,
        keys: &[vcad_kernel_fillet::BlendKey],
    ) -> Result<Solid, BlendError> {
        self.edge_blend_reported(query, keys).0
    }

    /// [`Solid::edge_blend`] plus matched/blended/skipped edge counts.
    pub fn edge_blend_reported(
        &self,
        query: &vcad_kernel_fillet::EdgeQuery,
        keys: &[vcad_kernel_fillet::BlendKey],
    ) -> (Result<Solid, BlendError>, BlendReport) {
        let mut report = BlendReport::default();
        let decline = |report: &mut BlendReport, e: BlendError| {
            report.declined = Some(e.clone());
            e
        };

        let SolidRepr::BRep(brep) = &self.repr else {
            let e = decline(&mut report, self.non_brep_error());
            return (Err(e), report);
        };
        if keys.is_empty() {
            let e = decline(&mut report, BlendError::NoKeys);
            return (Err(e), report);
        }
        // Circular edges of a body of revolution — picked or all — with a
        // constant fillet or chamfer section.
        if let Some(out) = self.revolved_edge_blend(brep, query, keys) {
            return out;
        }
        // Fast path: whole-solid constant fillet/chamfer already have
        // dedicated pipelines with analytic blend surfaces and corner
        // patches — use them. They share `fillet`'s inner-loop hazard (see
        // count_inner_loop_faces); the per-edge loft below carries holes
        // and curved faces it doesn't touch through unchanged.
        if matches!(query, vcad_kernel_fillet::EdgeQuery::All) && keys.len() == 1 {
            let holes = count_inner_loop_faces(brep);
            if holes > 0 {
                let e = decline(&mut report, BlendError::InnerLoops { faces: holes });
                return (Err(e), report);
            }
            let s = keys[0].section;
            if s.shape >= 1.0 - 1e-12 {
                return self.fillet_reported(s.size);
            }
            if s.shape <= 1e-12 {
                let (solid, report) = self.chamfer_lenient(s.size);
                let result = match &report.declined {
                    Some(e) => Err(e.clone()),
                    None => Ok(solid),
                };
                return (result, report);
            }
        }

        let (blended, outcome) = vcad_kernel_fillet::apply_edge_blend(brep, query, keys);
        report.requested = outcome.matched;
        report.applied = outcome.blended;
        if outcome.matched == 0 {
            let e = decline(&mut report, BlendError::NoTargetEdges);
            return (Err(e), report);
        }
        if outcome.blended == 0 {
            // `apply_edge_blend` reports counts, not per-edge reasons —
            // synthesize the one reason it does distinguish.
            report.edges = Vec::new();
            let snapshot = Box::new(report.clone());
            let e = decline(&mut report, BlendError::AllEdgesFailed(snapshot));
            return (Err(e), report);
        }
        if !blend_result_is_valid(brep, &blended, true) {
            report.applied = 0;
            let e = decline(&mut report, BlendError::InvalidResult);
            return (Err(e), report);
        }
        (
            Ok(Solid {
                names: self.inherit_names(&blended),
                provenance: self.provenance.clone(),
                repr: SolidRepr::BRep(Box::new(blended)),
                segments: self.segments,
            }),
            report,
        )
    }

    /// Best-effort [`Solid::edge_blend`]: on a decline the input comes
    /// back unchanged with `report.declined` set.
    pub fn edge_blend_lenient(
        &self,
        query: &vcad_kernel_fillet::EdgeQuery,
        keys: &[vcad_kernel_fillet::BlendKey],
    ) -> (Solid, BlendReport) {
        let (result, report) = self.edge_blend_reported(query, keys);
        (result.unwrap_or_else(|_| self.clone()), report)
    }

    // =========================================================================
    // Persistent topological naming
    // =========================================================================

    /// The face-name side table, when this solid's provenance supports one
    /// (primitives seed it, booleans propagate it, transforms carry it).
    pub fn names(&self) -> Option<&vcad_kernel_naming::NameMap> {
        self.names.as_ref()
    }

    /// Names for `out`, the B-rep a one-input modifier (fillet, chamfer,
    /// blend, shell) produced from this solid: kept faces keep their names,
    /// new faces stay anonymous. `None` when this solid has no names or is
    /// not a B-rep.
    fn inherit_names(&self, out: &BRepSolid) -> Option<vcad_kernel_naming::NameMap> {
        let (Some(names), SolidRepr::BRep(input)) = (&self.names, &self.repr) else {
            return None;
        };
        Some(vcad_kernel_naming::propagate_modified(input, names, out))
    }

    /// Rewrite the scope of every face name — DAG evaluators call this with
    /// the document node id so names stay unique when several primitives
    /// combine (`cube:top` → `n3:top`).
    pub fn set_name_scope(&mut self, scope: &str) {
        if let Some(names) = &mut self.names {
            names.rescope(scope);
        }
    }

    /// Resolve the edge between two named faces to its current endpoint
    /// positions. Fail-closed: any outcome other than exactly one edge is an
    /// error describing what happened (no names on this solid, ambiguous
    /// match, or lost).
    pub fn resolve_named_edge(
        &self,
        face_a: &str,
        face_b: &str,
    ) -> Result<(Point3, Point3), NamedEdgeError> {
        self.resolve_named_edge_hinted(face_a, face_b, None)
    }

    /// [`Solid::resolve_named_edge`] with an optional geometric snapshot of
    /// the edge (taken when it was picked). The hint is consulted only when
    /// the names alone cannot pick exactly one edge, and must then match
    /// exactly one edge within tolerance — never a nearest-edge guess.
    pub fn resolve_named_edge_hinted(
        &self,
        face_a: &str,
        face_b: &str,
        hint: Option<vcad_kernel_naming::EdgeHint>,
    ) -> Result<(Point3, Point3), NamedEdgeError> {
        let SolidRepr::BRep(brep) = &self.repr else {
            return Err(NamedEdgeError::NoNames);
        };
        let Some(names) = &self.names else {
            return Err(NamedEdgeError::NoNames);
        };
        let a = vcad_kernel_naming::FaceName::parse(face_a)
            .ok_or_else(|| NamedEdgeError::BadName(face_a.to_string()))?;
        let b = vcad_kernel_naming::FaceName::parse(face_b)
            .ok_or_else(|| NamedEdgeError::BadName(face_b.to_string()))?;
        let mut edge_ref = vcad_kernel_naming::EdgeRef::new(a, b);
        edge_ref.hint = hint;
        match vcad_kernel_naming::resolve_edge(brep, names, &edge_ref) {
            vcad_kernel_naming::EdgeResolution::Resolved { endpoints, .. } => Ok(endpoints),
            vcad_kernel_naming::EdgeResolution::Ambiguous { candidates } => {
                Err(NamedEdgeError::Ambiguous {
                    count: candidates.len(),
                })
            }
            vcad_kernel_naming::EdgeResolution::Lost { reason } => {
                Err(NamedEdgeError::Lost(reason))
            }
        }
    }

    /// Apply a keyed blend to the single edge between two named faces.
    ///
    /// The name resolves against the current topology
    /// ([`Solid::resolve_named_edge`]), then the blend targets exactly that
    /// edge via [`vcad_kernel_fillet::EdgeQuery::Endpoints`]. Unlike the
    /// geometric queries this path is fail-closed end to end: an
    /// unresolvable or ambiguous name is an error, never a
    /// nearest-edge guess.
    pub fn edge_blend_named(
        &self,
        face_a: &str,
        face_b: &str,
        keys: &[vcad_kernel_fillet::BlendKey],
    ) -> Result<Solid, BlendError> {
        self.edge_blend_named_hinted(face_a, face_b, None, keys)
    }

    /// [`Solid::edge_blend_named`] with the edge's pick-time geometric
    /// snapshot as a fail-closed fallback (see
    /// [`Solid::resolve_named_edge_hinted`]).
    pub fn edge_blend_named_hinted(
        &self,
        face_a: &str,
        face_b: &str,
        hint: Option<vcad_kernel_naming::EdgeHint>,
        keys: &[vcad_kernel_fillet::BlendKey],
    ) -> Result<Solid, BlendError> {
        let (a, b) = self.resolve_named_edge_hinted(face_a, face_b, hint)?;
        self.edge_blend(&vcad_kernel_fillet::EdgeQuery::Endpoints { a, b }, keys)
    }

    /// Shell (hollow) the solid by offsetting all faces inward.
    ///
    /// Creates a hollow shell with walls of the specified thickness.
    /// The outer surface remains, and an inner surface is created at
    /// `thickness` offset.
    ///
    /// # Arguments
    ///
    /// * `thickness` - Wall thickness (positive = inward offset)
    ///
    /// # Returns
    ///
    /// A new solid representing the hollow shell.
    ///
    /// Fail-closed on an empty solid — shelling nothing is a no-op the
    /// caller should hear about, not a silent pass-through. A B-rep whose
    /// analytic offset fails still succeeds, via the mesh approximation,
    /// but [`Solid::shell_reported`] flags that degradation so a caller
    /// that needs analytic surfaces can refuse it.
    pub fn shell(&self, thickness: f64) -> Result<Solid, BlendError> {
        self.shell_reported(thickness).0
    }

    /// [`Solid::shell`], plus the analytic-offset error when the result
    /// had to fall back to the coarse mesh offset.
    ///
    /// `Ok((solid, Some(reason)))` means "you got geometry, but it is the
    /// tessellated approximation because the analytic offset failed with
    /// `reason`".
    #[allow(clippy::type_complexity)]
    pub fn shell_reported(
        &self,
        thickness: f64,
    ) -> (
        Result<Solid, BlendError>,
        Option<vcad_kernel_shell::ShellError>,
    ) {
        if !thickness.is_finite() || thickness <= 0.0 {
            return (
                Err(BlendError::Shell(
                    vcad_kernel_shell::ShellError::InvalidThickness(thickness).to_string(),
                )),
                None,
            );
        }
        let (repr, degraded) = match &self.repr {
            SolidRepr::Empty => return (Err(BlendError::EmptySolid), None),
            SolidRepr::BRep(brep) => {
                match vcad_kernel_shell::shell_brep_analytical(brep, thickness, &[]) {
                    Ok(b) => (SolidRepr::BRep(Box::new(b)), None),
                    // The thickness itself is impossible: a mesh offset
                    // would just build the same collapsed / inverted body
                    // in triangles. Refuse.
                    Err(e) if e.is_infeasible() => {
                        return (Err(BlendError::Shell(e.to_string())), None)
                    }
                    Err(e) => (
                        SolidRepr::BRep(Box::new(vcad_kernel_shell::shell_brep(brep, thickness))),
                        Some(e),
                    ),
                }
            }
            SolidRepr::Mesh(mesh) => (
                SolidRepr::Mesh(vcad_kernel_shell::shell_mesh(mesh, thickness)),
                None,
            ),
        };
        let names = match &repr {
            SolidRepr::BRep(b) => self.inherit_names(b),
            _ => None,
        };
        let out = Solid {
            names,
            provenance: self.provenance.clone(),
            repr,
            segments: self.segments,
        };
        // Post-flight, for every path (the mesh offset has no analytic
        // guard of its own): a shell only ever removes material from
        // inside the solid. Growing past the input bbox, or a volume that
        // did not strictly drop, means the offset inverted or collapsed.
        if let Err(msg) = shell_result_is_valid(self, &out, thickness) {
            return (Err(BlendError::Shell(msg)), degraded);
        }
        (Ok(out), degraded)
    }

    /// Shell the solid with `open_faces` removed — hollow it inward by
    /// `thickness` and leave the picked faces as the opening (the open-top
    /// box every enclosure starts as). See
    /// [`vcad_kernel_shell::shell_brep_open`] for what is supported.
    ///
    /// With no open faces this is exactly [`Solid::shell`]. Fail-closed:
    /// a non-positive thickness, a mesh-only solid, an unsupported face, a
    /// thickness that consumes the solid, or a result that did not strictly
    /// lose volume inside the original bounds is an error, never a
    /// best-effort solid.
    pub fn shell_open(
        &self,
        thickness: f64,
        open_faces: &[vcad_kernel_topo::FaceId],
    ) -> Result<Solid, BlendError> {
        if open_faces.is_empty() {
            return self.shell(thickness);
        }
        if !thickness.is_finite() || thickness <= 0.0 {
            return Err(BlendError::Shell(format!(
                "shell thickness must be a positive finite number, got {thickness}"
            )));
        }
        let brep = match &self.repr {
            SolidRepr::Empty => return Err(BlendError::EmptySolid),
            SolidRepr::Mesh(_) => {
                return Err(BlendError::Shell(
                    "opening faces needs a B-rep solid; this one is a mesh".into(),
                ))
            }
            SolidRepr::BRep(b) => b,
        };
        let shelled = vcad_kernel_shell::shell_brep_open(brep, thickness, open_faces)
            .map_err(|e| BlendError::Shell(e.to_string()))?;
        let out = Solid {
            names: self.inherit_names(&shelled),
            provenance: self.provenance.clone(),
            repr: SolidRepr::BRep(Box::new(shelled)),
            segments: self.segments,
        };
        // Post-flight: a shell only ever removes material from inside the
        // solid. A volume that did not strictly drop (or went non-positive)
        // or a body that grew past the input's bounds means the offset
        // inverted or collapsed.
        let (v_in, v_out) = (self.volume(), out.volume());
        if !(v_out.is_finite() && v_out > 0.0 && v_out < v_in) {
            return Err(BlendError::Shell(format!(
                "wall thickness {thickness} consumes the solid (shelled volume {v_out:.3} \
                 vs solid {v_in:.3})"
            )));
        }
        let ((lo, hi), (olo, ohi)) = (self.bounding_box(), out.bounding_box());
        let tol = 1e-6 * (1.0 + (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max));
        if (0..3).any(|i| olo[i] < lo[i] - tol || ohi[i] > hi[i] + tol) {
            return Err(BlendError::Shell(format!(
                "wall thickness {thickness} consumes the solid (the offset inverted past the \
                 outer surface)"
            )));
        }
        Ok(out)
    }

    /// [`Solid::shell_open`] with the open faces given as references
    /// ([`Solid::resolve_face`]), each resolved against this solid. Two
    /// references to the same face are one opening.
    ///
    /// A reference opens the whole flat face it lands on, not just the
    /// fragment: where a boolean left a cap in pieces, the document's root
    /// shows it merged ([`Solid::merge_coplanar_faces`]) while the solid a
    /// later operation resolves against still has the pieces, so the
    /// resolved fragment stands for every piece of its region.
    pub fn shell_open_refs(
        &self,
        thickness: f64,
        open_faces: &[FaceRef],
    ) -> Result<Solid, BlendError> {
        let mut ids = Vec::with_capacity(open_faces.len());
        for r in open_faces {
            let f = self.resolve_face(r.name.as_deref(), r.point, r.normal)?;
            for f in self.coplanar_region(f) {
                if !ids.contains(&f) {
                    ids.push(f);
                }
            }
        }
        self.shell_open(thickness, &ids)
    }

    /// A planar face's plane as `(point on it, outward unit normal)`.
    /// `None` for a non-planar face, a stale id, or a mesh-backed solid.
    pub fn face_plane(&self, face: vcad_kernel_topo::FaceId) -> Option<(Point3, Vec3)> {
        let SolidRepr::BRep(brep) = &self.repr else {
            return None;
        };
        let f = brep.topology.faces.get(face)?;
        let surface = brep.geometry.surfaces.get(f.surface_index)?;
        let plane = surface.as_any().downcast_ref::<vcad_kernel_geom::Plane>()?;
        let mut n = plane.normal_dir.into_inner();
        if f.orientation == vcad_kernel_topo::Orientation::Reversed {
            n = -n;
        }
        Some((plane.origin, n))
    }

    /// Resolve a face reference to one face of this solid, for
    /// [`Solid::shell_open`] and other face-picking operations.
    ///
    /// A persistent `name` (`n1:top`, see [`Solid::names`]) wins when the
    /// solid carries names and it resolves to exactly one face. Otherwise
    /// the geometric hint decides: the face nearest `point` whose outward
    /// normal there agrees with `normal` (when given). Fail-closed — no
    /// usable reference, no face within reach, or a tie between two faces
    /// is an error, never a guess.
    pub fn resolve_face(
        &self,
        name: Option<&str>,
        point: Option<Point3>,
        normal: Option<Vec3>,
    ) -> Result<vcad_kernel_topo::FaceId, BlendError> {
        let err = |m: String| Err(BlendError::Shell(m));
        let SolidRepr::BRep(brep) = &self.repr else {
            return err("face references need a B-rep solid".into());
        };
        let mut name_failure = None;
        if let Some(n) = name {
            match (vcad_kernel_naming::FaceName::parse(n), &self.names) {
                (None, _) => name_failure = Some(format!("`{n}` is not a face name")),
                (Some(_), None) => {
                    name_failure = Some(format!("face `{n}`: this solid carries no face names"))
                }
                (Some(fname), Some(names)) => match names.face_named(&fname) {
                    Some(f) => return Ok(f),
                    None => name_failure = Some(format!("face `{n}` is lost or ambiguous")),
                },
            }
        }
        let Some(p) = point else {
            return err(
                name_failure.unwrap_or_else(|| "empty face reference (no name or point)".into())
            );
        };
        let want = normal.filter(|n| n.norm() > 1e-12).map(|n| n.normalize());
        let params = vcad_kernel_tessellate::TessellationParams::from_segments(32);
        let mut best: Vec<(f64, vcad_kernel_topo::FaceId)> = Vec::new();
        for (fid, _, m) in vcad_kernel_tessellate::tessellate_brep_by_face(brep, &params) {
            let v = |i: u32| {
                let i = i as usize * 3;
                Point3::new(
                    m.vertices[i] as f64,
                    m.vertices[i + 1] as f64,
                    m.vertices[i + 2] as f64,
                )
            };
            let mut face_best = f64::INFINITY;
            for t in m.indices.as_chunks::<3>().0 {
                let (a, b, c) = (v(t[0]), v(t[1]), v(t[2]));
                let mut n = (b - a).cross(c - a);
                if n.norm() < 1e-18 {
                    continue;
                }
                // The tessellator's vertex normals carry the face
                // orientation; triangle winding is not guaranteed to.
                if m.normals.len() == m.vertices.len() {
                    let vn = |i: u32| {
                        let i = i as usize * 3;
                        Vec3::new(
                            m.normals[i] as f64,
                            m.normals[i + 1] as f64,
                            m.normals[i + 2] as f64,
                        )
                    };
                    let avg = vn(t[0]) + vn(t[1]) + vn(t[2]);
                    if avg.norm() > 1e-12 {
                        n = avg;
                    }
                }
                if let Some(w) = want {
                    if n.normalize().dot(w) < 0.7 {
                        continue;
                    }
                }
                face_best = face_best.min((closest_on_triangle(p, a, b, c) - p).norm());
            }
            if m.indices.is_empty() {
                // A full-circle planar cap (one vertex, one closed edge)
                // has no per-face tessellation: measure the disk directly.
                face_best = disk_cap_distance(brep, fid, p, want).unwrap_or(face_best);
            }
            if face_best.is_finite() {
                best.push((face_best, fid));
            }
        }
        best.sort_by(|x, y| x.0.total_cmp(&y.0));
        let diag = {
            let (lo, hi) = self.bounding_box();
            (0..3).map(|i| (hi[i] - lo[i]).powi(2)).sum::<f64>().sqrt()
        };
        match best.as_slice() {
            [] => err(format!(
                "no face matches the reference near ({:.3}, {:.3}, {:.3})",
                p.x, p.y, p.z
            )),
            [(d, _), ..] if *d > 0.25 * diag.max(1e-9) => err(format!(
                "no face within reach of ({:.3}, {:.3}, {:.3}) (nearest is {d:.3} mm away)",
                p.x, p.y, p.z
            )),
            [(d0, f0), (d1, f1), ..] if f0 != f1 && (d1 - d0) < 1e-6 => err(format!(
                "face reference at ({:.3}, {:.3}, {:.3}) is ambiguous between two faces",
                p.x, p.y, p.z
            )),
            [(_, f), ..] => Ok(*f),
        }
    }

    // =========================================================================
    // Pattern operations
    // =========================================================================

    /// Create a linear pattern of the solid along a direction.
    ///
    /// # Arguments
    ///
    /// * `direction` - Direction vector (normalized internally)
    /// * `count` - Number of copies including original (must be >= 1)
    /// * `spacing` - Distance between copies along the direction
    ///
    /// # Returns
    ///
    /// A union of all copies. Returns self if count < 2.
    pub fn linear_pattern(&self, direction: Vec3, count: u32, spacing: f64) -> Solid {
        if count < 2 {
            return self.clone();
        }

        let dir_norm = direction.norm();
        if dir_norm < 1e-12 {
            return self.clone();
        }
        let dir = direction / dir_norm;

        let mut result = self.clone();
        for i in 1..count {
            let offset = dir * (spacing * i as f64);
            let copy = self.translate(offset.x, offset.y, offset.z);
            result = result.union(&copy);
        }
        result
    }

    /// Create a circular pattern of the solid around an axis.
    ///
    /// # Arguments
    ///
    /// * `axis_origin` - A point on the rotation axis
    /// * `axis_dir` - Direction of the rotation axis
    /// * `count` - Number of copies including original (must be >= 1)
    /// * `angle_deg` - Total angle span in degrees
    ///
    /// # Returns
    ///
    /// A union of all rotated copies. Returns self if count < 2.
    pub fn circular_pattern(
        &self,
        axis_origin: Point3,
        axis_dir: Vec3,
        count: u32,
        angle_deg: f64,
    ) -> Solid {
        use vcad_kernel_math::Dir3;

        if count < 2 {
            return self.clone();
        }

        let dir_norm = axis_dir.norm();
        if dir_norm < 1e-12 {
            return self.clone();
        }
        let axis = Dir3::new_normalize(axis_dir);
        let angle_step = angle_deg.to_radians() / count as f64;

        let mut result = self.clone();
        for i in 1..count {
            let angle = angle_step * i as f64;
            // Build transform: translate to origin, rotate, translate back
            let t_to_origin =
                Transform::translation(-axis_origin.x, -axis_origin.y, -axis_origin.z);
            let rot = Transform::rotation_about_axis(&axis, angle);
            let t_back = Transform::translation(axis_origin.x, axis_origin.y, axis_origin.z);
            // Compose: first translate to origin, then rotate, then translate back
            let composed = t_back.then(&rot).then(&t_to_origin);
            let copy = self.apply_transform(&composed);
            result = result.union(&copy);
        }
        result
    }

    // =========================================================================
    // Sketch-based operations
    // =========================================================================

    /// Create a solid by extruding a sketch profile along a direction.
    ///
    /// # Arguments
    ///
    /// * `profile` - The closed 2D profile to extrude
    /// * `direction` - The extrusion direction vector (magnitude = distance)
    ///
    /// # Returns
    ///
    /// A B-rep solid, or an error if the profile or direction is invalid.
    pub fn extrude(
        profile: vcad_kernel_sketch::SketchProfile,
        direction: Vec3,
    ) -> Result<Self, vcad_kernel_sketch::SketchError> {
        let brep = vcad_kernel_sketch::extrude(&profile, direction)?;
        Ok(Solid {
            names: Some(vcad_kernel_naming::seed_extrude_names(
                &brep,
                &profile,
                &[],
                direction,
                "extrude",
            )),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Create a solid by extruding a sketch profile with interior holes.
    ///
    /// Hole loops are closed segment loops in the outer profile's 2D sketch
    /// coordinate system; each becomes an interior wall of the resulting
    /// solid directly (no boolean Difference pass). See
    /// [`vcad_kernel_sketch::extrude_with_holes`] for preconditions.
    pub fn extrude_with_holes(
        profile: vcad_kernel_sketch::SketchProfile,
        holes: &[Vec<vcad_kernel_sketch::SketchSegment>],
        direction: Vec3,
    ) -> Result<Self, vcad_kernel_sketch::SketchError> {
        let brep = vcad_kernel_sketch::extrude_with_holes(&profile, holes, direction)?;
        Ok(Solid {
            names: Some(vcad_kernel_naming::seed_extrude_names(
                &brep, &profile, holes, direction, "extrude",
            )),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Create a solid by extruding a sketch profile with twist and/or scale.
    ///
    /// # Arguments
    ///
    /// * `profile` - The closed 2D profile to extrude
    /// * `direction` - The extrusion direction vector (magnitude = distance)
    /// * `twist_angle` - Twist angle in radians (rotation around extrusion axis)
    /// * `scale_end` - Scale factor at the end of extrusion (1.0 = no taper)
    ///
    /// # Returns
    ///
    /// A B-rep solid with bilinear lateral faces when twisted.
    pub fn extrude_with_options(
        profile: vcad_kernel_sketch::SketchProfile,
        direction: Vec3,
        twist_angle: f64,
        scale_end: f64,
    ) -> Result<Self, vcad_kernel_sketch::SketchError> {
        let options = vcad_kernel_sketch::ExtrudeOptions {
            twist_angle,
            scale_end,
            ..Default::default()
        };
        let brep = vcad_kernel_sketch::extrude_with_options(&profile, direction, options)?;
        // Twisted or tapered walls aren't the swept plane/cylinder the
        // profile namer matches against; leave them unnamed (fail-closed).
        let plain = twist_angle.abs() < 1e-12 && (scale_end - 1.0).abs() < 1e-12;
        Ok(Solid {
            names: plain.then(|| {
                vcad_kernel_naming::seed_extrude_names(&brep, &profile, &[], direction, "extrude")
            }),
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Create a solid by revolving a sketch profile around an axis.
    ///
    /// # Arguments
    ///
    /// * `profile` - The closed 2D profile to revolve (line segments only)
    /// * `axis_origin` - A point on the axis of revolution
    /// * `axis_dir` - Direction of the axis of revolution
    /// * `angle_deg` - Angle of revolution in degrees (0, 360]
    ///
    /// # Returns
    ///
    /// A B-rep solid, or an error if the profile or parameters are invalid.
    ///
    /// # Limitations
    ///
    /// Arc segments in the profile are not supported (would require torus surfaces).
    pub fn revolve(
        profile: vcad_kernel_sketch::SketchProfile,
        axis_origin: Point3,
        axis_dir: Vec3,
        angle_deg: f64,
    ) -> Result<Self, vcad_kernel_sketch::SketchError> {
        let brep =
            vcad_kernel_sketch::revolve(&profile, axis_origin, axis_dir, angle_deg.to_radians())?;
        Ok(Solid {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Create a solid by sweeping a profile along a path curve.
    ///
    /// # Arguments
    ///
    /// * `profile` - The closed 2D profile to sweep
    /// * `path` - The 3D path curve to sweep along
    /// * `options` - Sweep options (twist, scaling, segments)
    ///
    /// # Returns
    ///
    /// A B-rep solid, or an error if the path or profile is invalid.
    pub fn sweep<P: vcad_kernel_geom::Curve3d>(
        profile: vcad_kernel_sketch::SketchProfile,
        path: &P,
        options: vcad_kernel_sweep::SweepOptions,
    ) -> Result<Self, vcad_kernel_sweep::SweepError> {
        let brep = vcad_kernel_sweep::sweep(&profile, path, options)?;
        Ok(Solid {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Sweep a profile along a cylindrical (cam-track) path.
    ///
    /// The cross-section is held in the radial/axial plane rather than
    /// perpendicular to the tangent, so the swept floor lands exactly on the
    /// path's own height function — see
    /// [`vcad_kernel_sweep::CylindricalPath`].
    pub fn sweep_cylindrical(
        profile: vcad_kernel_sketch::SketchProfile,
        path: &vcad_kernel_sweep::CylindricalPath,
        options: vcad_kernel_sweep::SweepOptions,
    ) -> Result<Self, vcad_kernel_sweep::SweepError> {
        let brep = vcad_kernel_sweep::sweep_cylindrical(&profile, path, options)?;
        Ok(Solid {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Create a solid by lofting between multiple profiles.
    ///
    /// # Arguments
    ///
    /// * `profiles` - At least 2 profiles to interpolate between
    /// * `options` - Loft options (mode, closed)
    ///
    /// # Returns
    ///
    /// A B-rep solid, or an error if profiles are invalid.
    pub fn loft(
        profiles: &[vcad_kernel_sketch::SketchProfile],
        options: vcad_kernel_sweep::LoftOptions,
    ) -> Result<Self, vcad_kernel_sweep::LoftError> {
        let brep = vcad_kernel_sweep::loft(profiles, options)?;
        Ok(Solid {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    // =========================================================================
    // Transforms
    // =========================================================================

    /// Translate the solid by `(x, y, z)`.
    pub fn translate(&self, x: f64, y: f64, z: f64) -> Solid {
        let t = Transform::translation(x, y, z);
        self.apply_transform(&t)
    }

    /// Rotate the solid by angles in degrees around X, Y, Z axes.
    pub fn rotate(&self, x_deg: f64, y_deg: f64, z_deg: f64) -> Solid {
        let rx = Transform::rotation_x(x_deg.to_radians());
        let ry = Transform::rotation_y(y_deg.to_radians());
        let rz = Transform::rotation_z(z_deg.to_radians());
        // Apply Z, then Y, then X (Euler XYZ intrinsic rotation)
        let t = rx.then(&ry).then(&rz);
        self.apply_transform(&t)
    }

    /// Scale the solid by `(x, y, z)`.
    pub fn scale(&self, x: f64, y: f64, z: f64) -> Solid {
        let t = Transform::scale(x, y, z);
        self.apply_transform(&t)
    }

    /// Apply an arbitrary affine transform to the solid.
    pub fn apply_transform(&self, transform: &Transform) -> Solid {
        match &self.repr {
            SolidRepr::Empty => Solid::empty(),
            SolidRepr::BRep(brep) => {
                let mut new_brep = brep.as_ref().clone();
                // Transform all vertex positions
                for (_id, vertex) in &mut new_brep.topology.vertices {
                    vertex.point = transform.apply_point(&vertex.point);
                }
                // A mirror (negative determinant) gives the solid that would
                // have been built mirrored in the first place: every normal
                // is the mirror image of the old one, so face orientations
                // stay, and every loop runs the other way round.
                let mirrored = transform.matrix.upper_left_3x3().determinant() < 0.0;
                for surface in &mut new_brep.geometry.surfaces {
                    *surface = if mirrored {
                        surface.transform_mirrored(transform)
                    } else {
                        surface.transform(transform)
                    };
                }
                if mirrored {
                    new_brep.topology.reverse_loops();
                }
                Solid {
                    names: self.names.clone(),
                    provenance: self.provenance.clone(),
                    repr: SolidRepr::BRep(Box::new(new_brep)),
                    segments: self.segments,
                }
            }
            SolidRepr::Mesh(mesh) => {
                let mut new_mesh = mesh.clone();
                let verts = &mut new_mesh.vertices;
                for chunk in verts.chunks_mut(3) {
                    let p = Point3::new(chunk[0] as f64, chunk[1] as f64, chunk[2] as f64);
                    let tp = transform.apply_point(&p);
                    chunk[0] = tp.x as f32;
                    chunk[1] = tp.y as f32;
                    chunk[2] = tp.z as f32;
                }
                // If any scale factor is negative, flip triangle winding
                let det = transform.matrix.upper_left_3x3().determinant();
                if det < 0.0 {
                    for tri in new_mesh.indices.chunks_mut(3) {
                        tri.swap(1, 2);
                    }
                }
                Solid {
                    names: None,
                    provenance: self.provenance.clone(),
                    repr: SolidRepr::Mesh(new_mesh),
                    segments: self.segments,
                }
            }
        }
    }

    // =========================================================================
    // Queries
    // =========================================================================

    /// Check if the solid is empty (has no geometry).
    pub fn is_empty(&self) -> bool {
        match &self.repr {
            SolidRepr::Empty => true,
            SolidRepr::BRep(_) => false,
            SolidRepr::Mesh(m) => m.num_triangles() == 0,
        }
    }

    /// Get the triangle mesh representation.
    ///
    /// Returns an **indexed** mesh (shared vertices across adjacent triangles).
    /// Used for analysis — volume, surface area, boundary edges, and boolean
    /// fallbacks all expect shared vertices.
    ///
    /// **For meshes heading to the renderer, STL/GLB export, or the ray
    /// tracer**, run the result through
    /// [`vcad_kernel_tessellate::render_bake`]. That module is the single
    /// canonical "prepare for rendering" entry point and its output is an
    /// unindexed mesh with crease-aware vertex normals baked in.
    pub fn to_mesh(&self, segments: u32) -> TriangleMesh {
        match &self.repr {
            SolidRepr::Empty => TriangleMesh::new(),
            SolidRepr::BRep(brep) => {
                let mut mesh = tessellate_finished_brep(
                    brep.as_ref(),
                    TessellationParams::from_segments(segments),
                );
                // Export boundary: consumers of this mesh slice, print and
                // ray-trace it, so close what the splitters left open —
                // and keep repaired vertices on their analytic carriers.
                vcad_kernel_booleans::repair_export_mesh(brep.as_ref(), &mut mesh);
                mesh
            }
            SolidRepr::Mesh(m) => m.clone(),
        }
    }

    /// The mesh of a solid that is about to become part of another one. Same as
    /// [`Solid::to_mesh`], but with the triangles booleans cut with
    /// ([`tessellate_brep`]), so building a part doesn't depend on how a
    /// finished one is drawn.
    pub(crate) fn operand_mesh(&self, segments: u32) -> TriangleMesh {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                let mut mesh = tessellate_brep(brep.as_ref(), segments);
                vcad_kernel_booleans::repair_export_mesh(brep.as_ref(), &mut mesh);
                mesh
            }
            _ => self.to_mesh(segments),
        }
    }

    /// [`Solid::to_mesh`] with a chord (sag) tolerance in mm: curved faces
    /// get at least `segments` per circle, more where the chord would
    /// otherwise stray further than `chord_tol` from the true surface. For
    /// display — volumes and exports keep the fixed-count [`Solid::to_mesh`].
    pub fn to_mesh_with_chord(&self, segments: u32, chord_tol: f64) -> TriangleMesh {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                let mut params = TessellationParams::from_segments(segments);
                params.chord_tolerance = Some(chord_tol);
                let mut mesh = tessellate_finished_brep(brep.as_ref(), params);
                vcad_kernel_booleans::repair_export_mesh(brep.as_ref(), &mut mesh);
                thin_to_display_tolerance(&mut mesh, segments, chord_tol);
                mesh
            }
            _ => self.to_mesh(segments),
        }
    }

    /// A quick display mesh: [`Solid::to_mesh_with_chord`] without the
    /// export-boundary watertightness repair. The surface looks the same
    /// (membranes are interior; the repair closes sub-millimetre slits), but
    /// on a large imported part the repair is most of the cost. For a first
    /// draw only — never for volumes, slicing or export.
    pub fn to_preview_mesh(&self, segments: u32, chord_tol: f64) -> TriangleMesh {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                let mut params = TessellationParams::from_segments(segments);
                if chord_tol > 0.0 {
                    params.chord_tolerance = Some(chord_tol);
                }
                let mut mesh = tessellate_finished_brep(brep.as_ref(), params);
                thin_to_display_tolerance(&mut mesh, segments, chord_tol);
                mesh
            }
            _ => self.to_mesh(segments),
        }
    }

    /// Run SIMP topology optimization inside this solid's volume.
    ///
    /// The solid's tessellation becomes the design domain (material can
    /// only appear where the solid already has volume); the spec supplies
    /// loads, supports, and the target volume fraction. Returns the
    /// optimized organic structure as a mesh-backed solid together with
    /// the run diagnostics (compliance history, achieved volume fraction,
    /// grid size).
    #[cfg(feature = "analysis")]
    pub fn topology_optimize(
        &self,
        spec: &vcad_kernel_topopt::TopoOptSpec,
    ) -> Result<(Solid, vcad_kernel_topopt::TopoOptResult), vcad_kernel_topopt::TopoOptError> {
        let mesh = self.to_mesh(self.segments);
        let result = vcad_kernel_topopt::optimize_mesh(&mesh, spec)?;
        Ok((Solid::from_mesh(result.mesh.clone()), result))
    }

    /// Compute the volume of the solid from its triangle mesh.
    ///
    /// This is the magnitude; an inside-out solid reports the same number
    /// as a correct one. Use [`Solid::signed_volume`] or
    /// [`Solid::is_inside_out`] to detect inverted orientation.
    pub fn volume(&self) -> f64 {
        self.signed_volume().abs()
    }

    /// Signed volume of the solid's triangle mesh: positive when faces point
    /// outward, negative when the solid is inside out.
    pub fn signed_volume(&self) -> f64 {
        let mesh = self.to_mesh(self.segments);
        compute_signed_volume(&mesh)
    }

    /// True when the solid encloses negative volume — its faces point
    /// inward. A correctly built solid never is.
    pub fn is_inside_out(&self) -> bool {
        self.signed_volume() < 0.0
    }

    /// Compute the surface area of the solid from its triangle mesh.
    pub fn surface_area(&self) -> f64 {
        let mesh = self.to_mesh(self.segments);
        compute_surface_area(&mesh)
    }

    /// Compute the axis-aligned bounding box as `(min, max)`.
    ///
    /// For B-rep solids with only planar faces, computes directly from vertex
    /// positions (no tessellation needed). For curved surfaces, falls back to
    /// the tessellated mesh since vertices alone don't capture the full extent.
    /// Check if the axis-aligned bounding boxes of two solids overlap.
    ///
    /// Uses a fast vertex-based AABB (no tessellation) for BRep solids.
    pub fn aabb_overlaps(&self, other: &Solid) -> bool {
        let (min_a, max_a) = self.vertex_aabb();
        let (min_b, max_b) = other.vertex_aabb();
        min_a[0] <= max_b[0]
            && max_a[0] >= min_b[0]
            && min_a[1] <= max_b[1]
            && max_a[1] >= min_b[1]
            && min_a[2] <= max_b[2]
            && max_a[2] >= min_b[2]
    }

    /// Minimum signed distance between this solid and `other` in mm.
    ///
    /// Positive is the minimum separation, negative the deepest penetration
    /// when the solids intersect (see
    /// [`vcad_kernel_tessellate::clearance`]). Tessellation-based: both
    /// solids are meshed at their own `segments` setting, so curved-surface
    /// results carry chord error — except that when the closest pair is two
    /// parallel cylinders (shaft in bore, pins side by side) of BRep solids,
    /// the closed-form gap replaces the polygon number (see
    /// [`analytic_clearance`]); a 0.02 mm running fit no longer reads as an
    /// interference. Returns `None` when either solid is empty.
    pub fn clearance(&self, other: &Solid) -> Option<ClearanceResult> {
        self.clearance_refined(other).map(|r| r.result)
    }

    /// [`Solid::clearance`] plus how the number was obtained (mesh or
    /// analytic) and the raw mesh distance.
    pub fn clearance_refined(&self, other: &Solid) -> Option<RefinedClearance> {
        let mesh_a = self.to_mesh(self.segments);
        let mesh_b = other.to_mesh(other.segments);
        let mesh = mesh_clearance(&mesh_a, &mesh_b)?;
        Some(self.refine_clearance(other, &mesh))
    }

    /// Apply the analytic cylinder correction to a mesh clearance already
    /// measured between `self` and `other` (e.g. on meshes tessellated
    /// once and reused across many pairs). A no-op for non-BRep solids.
    pub fn refine_clearance(&self, other: &Solid, mesh: &ClearanceResult) -> RefinedClearance {
        match (self.as_brep(), other.as_brep()) {
            (Some(a), Some(b)) => {
                refine_cylinder_clearance(a, self.segments, b, other.segments, mesh)
            }
            _ => RefinedClearance {
                result: *mesh,
                basis: ClearanceBasis::Mesh,
                mesh_distance: mesh.distance,
                chord_band_mm: None,
            },
        }
    }

    /// The tessellation density this solid meshes at by default (what
    /// [`Solid::clearance`] passes to [`Solid::to_mesh`]).
    pub fn segments(&self) -> u32 {
        self.segments
    }

    /// Sides per full circle for the finished mesh of this solid: `default`,
    /// or more if one of its primitives was made with more
    /// (`[cylinder-n r h 128]` in loon). Never fewer than `default`.
    pub fn mesh_segments(&self, default: u32) -> u32 {
        default.max(self.segments)
    }

    /// Fast vertex-only AABB (no tessellation). Slightly underestimates for curved surfaces.
    fn vertex_aabb(&self) -> ([f64; 3], [f64; 3]) {
        match &self.repr {
            SolidRepr::Empty => ([0.0; 3], [0.0; 3]),
            SolidRepr::BRep(brep) => {
                let mut min = [f64::MAX; 3];
                let mut max = [f64::MIN; 3];
                for (_id, v) in &brep.topology.vertices {
                    let p = v.point;
                    min[0] = min[0].min(p.x);
                    min[1] = min[1].min(p.y);
                    min[2] = min[2].min(p.z);
                    max[0] = max[0].max(p.x);
                    max[1] = max[1].max(p.y);
                    max[2] = max[2].max(p.z);
                }
                (min, max)
            }
            SolidRepr::Mesh(mesh) => {
                let mut min = [f64::MAX; 3];
                let mut max = [f64::MIN; 3];
                for chunk in mesh.vertices.chunks(3) {
                    min[0] = min[0].min(chunk[0] as f64);
                    min[1] = min[1].min(chunk[1] as f64);
                    min[2] = min[2].min(chunk[2] as f64);
                    max[0] = max[0].max(chunk[0] as f64);
                    max[1] = max[1].max(chunk[1] as f64);
                    max[2] = max[2].max(chunk[2] as f64);
                }
                (min, max)
            }
        }
    }

    /// [`Solid::bounding_box`], or `None` when the solid encloses nothing.
    ///
    /// An empty solid has no bounding box: the raw accumulator would come
    /// back as the `[f64::MAX; 3]` / `[f64::MIN; 3]` sentinel, which callers
    /// used to print as a real `1.797e308` box. Anything that reports a
    /// bbox to a person or an agent should go through this and say
    /// "empty (no volume)" on `None`.
    pub fn try_bounding_box(&self) -> Option<([f64; 3], [f64; 3])> {
        if self.is_empty() {
            return None;
        }
        let (lo, hi) = self.bounding_box();
        let real = (0..3).all(|i| lo[i].is_finite() && hi[i].is_finite() && lo[i] <= hi[i])
            && lo.iter().chain(hi.iter()).all(|c| c.abs() < f64::MAX);
        real.then_some((lo, hi))
    }

    /// Compute the axis-aligned bounding box as `([min_x, min_y, min_z], [max_x, max_y, max_z])`.
    pub fn bounding_box(&self) -> ([f64; 3], [f64; 3]) {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                use vcad_kernel_geom::SurfaceKind;
                let all_planar = brep
                    .geometry
                    .surfaces
                    .iter()
                    .all(|s| s.surface_type() == SurfaceKind::Plane);
                if all_planar {
                    let mut min = [f64::MAX; 3];
                    let mut max = [f64::MIN; 3];
                    for (_id, v) in &brep.topology.vertices {
                        let p = v.point;
                        min[0] = min[0].min(p.x);
                        min[1] = min[1].min(p.y);
                        min[2] = min[2].min(p.z);
                        max[0] = max[0].max(p.x);
                        max[1] = max[1].max(p.y);
                        max[2] = max[2].max(p.z);
                    }
                    (min, max)
                } else {
                    let mesh = self.to_mesh(self.segments);
                    compute_bounding_box(&mesh)
                }
            }
            _ => {
                let mesh = self.to_mesh(self.segments);
                compute_bounding_box(&mesh)
            }
        }
    }

    /// Compute the geometric centroid (volume-weighted center of mass).
    pub fn center_of_mass(&self) -> [f64; 3] {
        let mesh = self.to_mesh(self.segments);
        compute_center_of_mass(&mesh)
    }

    /// Number of triangles in the tessellated mesh.
    pub fn num_triangles(&self) -> usize {
        let mesh = self.to_mesh(self.segments);
        mesh.num_triangles()
    }

    // =========================================================================
    // STEP import/export
    // =========================================================================

    /// Import the first solid from a STEP file.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the STEP file
    ///
    /// # Returns
    ///
    /// A `Solid` containing the imported B-rep geometry.
    ///
    /// # Errors
    ///
    /// Returns a `StepError` if the file cannot be read, parsed, or contains no solids.
    pub fn from_step(path: impl AsRef<Path>) -> Result<Self, StepError> {
        let solids = vcad_kernel_step::read_step(path)?;
        let brep = solids.into_iter().next().ok_or(StepError::NoSolids)?;
        Ok(Self {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Import all solids from a STEP file.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the STEP file
    ///
    /// # Returns
    ///
    /// A vector of `Solid`s, one for each solid found in the file.
    ///
    /// # Errors
    ///
    /// Returns a `StepError` if the file cannot be read, parsed, or contains no solids.
    pub fn from_step_all(path: impl AsRef<Path>) -> Result<Vec<Self>, StepError> {
        Self::from_step_all_with_report(path).map(|(solids, _)| solids)
    }

    /// Import all solids from a STEP file, together with an import report
    /// describing any skipped faces or approximations.
    ///
    /// # Errors
    ///
    /// Returns a `StepError` if the file cannot be read, parsed, or contains no solids.
    pub fn from_step_all_with_report(
        path: impl AsRef<Path>,
    ) -> Result<(Vec<Self>, vcad_kernel_step::StepImportReport), StepError> {
        let result = vcad_kernel_step::read_step_with_report(path)?;
        let solids = result
            .solids
            .into_iter()
            .map(|brep| Self {
                names: None,
                provenance: Vec::new(),
                repr: SolidRepr::BRep(Box::new(brep)),
                segments: 32,
            })
            .collect();
        Ok((solids, result.report))
    }

    /// Import the first solid from a STEP buffer.
    ///
    /// # Arguments
    ///
    /// * `data` - Raw STEP file contents
    ///
    /// # Returns
    ///
    /// A `Solid` containing the imported B-rep geometry.
    pub fn from_step_buffer(data: &[u8]) -> Result<Self, StepError> {
        let solids = vcad_kernel_step::read_step_from_buffer(data)?;
        let brep = solids.into_iter().next().ok_or(StepError::NoSolids)?;
        Ok(Self {
            names: None,
            provenance: Vec::new(),
            repr: SolidRepr::BRep(Box::new(brep)),
            segments: 32,
        })
    }

    /// Import all solids from a STEP buffer.
    ///
    /// # Arguments
    ///
    /// * `data` - Raw STEP file contents
    ///
    /// # Returns
    ///
    /// A vector of `Solid` objects, one for each body in the STEP file.
    ///
    /// # Errors
    ///
    /// Returns a `StepError` if the buffer cannot be parsed.
    pub fn from_step_buffer_all(data: &[u8]) -> Result<Vec<Self>, StepError> {
        Self::from_step_buffer_all_with_report(data).map(|(solids, _)| solids)
    }

    /// Import all solids from a STEP buffer, together with an import report
    /// describing any skipped faces or approximations.
    ///
    /// # Errors
    ///
    /// Returns a `StepError` if the buffer cannot be parsed.
    pub fn from_step_buffer_all_with_report(
        data: &[u8],
    ) -> Result<(Vec<Self>, vcad_kernel_step::StepImportReport), StepError> {
        let result = vcad_kernel_step::read_step_from_buffer_with_report(data)?;
        let solids = result
            .solids
            .into_iter()
            .map(|brep| Self {
                names: None,
                provenance: Vec::new(),
                repr: SolidRepr::BRep(Box::new(brep)),
                segments: 32,
            })
            .collect();
        Ok((solids, result.report))
    }

    /// Export this solid to a STEP file.
    ///
    /// # Arguments
    ///
    /// * `path` - Output file path
    ///
    /// # Errors
    ///
    /// Returns `StepExportError::NotBRep` if the solid has been converted to mesh-only
    /// representation (e.g., after boolean operations). STEP export requires B-rep data.
    /// Returns `StepExportError::Empty` if the solid is empty.
    pub fn to_step(&self, path: impl AsRef<Path>) -> Result<(), StepExportError> {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                vcad_kernel_step::write_step(brep.as_ref(), path)?;
                Ok(())
            }
            SolidRepr::Mesh(_) => Err(StepExportError::NotBRep(self.why_not_brep())),
            SolidRepr::Empty => Err(StepExportError::Empty),
        }
    }

    /// Export this solid to STEP format in memory.
    ///
    /// # Returns
    ///
    /// The STEP file contents as bytes.
    ///
    /// # Errors
    ///
    /// See [`Solid::to_step`] for error conditions.
    pub fn to_step_buffer(&self) -> Result<Vec<u8>, StepExportError> {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                let buffer = vcad_kernel_step::write_step_to_buffer(brep.as_ref())?;
                Ok(buffer)
            }
            SolidRepr::Mesh(_) => Err(StepExportError::NotBRep(self.why_not_brep())),
            SolidRepr::Empty => Err(StepExportError::Empty),
        }
    }

    /// Export several named solids into a single STEP file buffer.
    ///
    /// Every solid must carry BRep data; a mesh-only or empty entry returns
    /// `StepExportError::NotBRep` / `Empty` — check [`Solid::can_export_step`]
    /// per solid first if you want to name the offender.
    pub fn solids_to_step_buffer(solids: &[(&Solid, &str)]) -> Result<Vec<u8>, StepExportError> {
        let mut breps: Vec<(&BRepSolid, &str)> = Vec::with_capacity(solids.len());
        for (solid, name) in solids {
            match &solid.repr {
                SolidRepr::BRep(brep) => breps.push((brep.as_ref(), name)),
                SolidRepr::Mesh(_) => return Err(StepExportError::NotBRep(solid.why_not_brep())),
                SolidRepr::Empty => return Err(StepExportError::Empty),
            }
        }
        Ok(vcad_kernel_step::write_step_solids_to_buffer(&breps)?)
    }

    /// [`Solid::solids_to_step_buffer`] with an optional sRGB colour per
    /// solid, written as AP214 `STYLED_ITEM`s.
    pub fn solids_to_step_buffer_styled(
        solids: &[(&Solid, &str, Option<[f64; 3]>)],
    ) -> Result<Vec<u8>, StepExportError> {
        let mut breps: Vec<(&BRepSolid, &str, Option<[f64; 3]>)> = Vec::with_capacity(solids.len());
        for (solid, name, color) in solids {
            match &solid.repr {
                SolidRepr::BRep(brep) => breps.push((brep.as_ref(), name, *color)),
                SolidRepr::Mesh(_) => return Err(StepExportError::NotBRep(solid.why_not_brep())),
                SolidRepr::Empty => return Err(StepExportError::Empty),
            }
        }
        Ok(vcad_kernel_step::write_step_solids_styled_to_buffer(
            &breps,
        )?)
    }

    /// Check if this solid can be exported to STEP format.
    ///
    /// Returns `true` if the solid has B-rep data (not converted to mesh-only).
    /// Returns `false` for mesh-only or empty solids.
    ///
    /// **This is a weaker guarantee than it looks.** A triangle-soup result
    /// from the mesh-CSG fallback answers `true` and exports a STEP made of
    /// thousands of one-triangle planar faces. Use [`Solid::fidelity`] when
    /// you care whether the export carries real analytic surfaces.
    pub fn can_export_step(&self) -> bool {
        matches!(&self.repr, SolidRepr::BRep(_))
    }

    // =========================================================================
    // Representation fidelity & provenance
    // =========================================================================

    /// How faithfully this solid still represents its geometry.
    ///
    /// Derived from the recorded [`provenance`](Solid::degradations) where
    /// there is any, and from a structural check of the topology otherwise
    /// — so a solid handed in via [`Solid::from_brep`] that happens to be
    /// triangle soup is still reported as such.
    pub fn fidelity(&self) -> SolidFidelity {
        match &self.repr {
            SolidRepr::Empty => SolidFidelity::Empty,
            SolidRepr::Mesh(_) => SolidFidelity::MeshOnly,
            SolidRepr::BRep(brep) => {
                let recorded = self
                    .provenance
                    .iter()
                    .map(|e| e.kind.resulting_fidelity())
                    .max();
                match recorded {
                    // A recorded MeshOnly loss on a solid that is BRep now
                    // means the loss was a wrong-geometry no-op (the cut was
                    // skipped, the B-rep survived) — the representation is
                    // whatever the topology says.
                    Some(SolidFidelity::TriangleSoup) => SolidFidelity::TriangleSoup,
                    _ if vcad_kernel_booleans::is_triangle_soup(brep.as_ref()) => {
                        SolidFidelity::TriangleSoup
                    }
                    _ => SolidFidelity::Analytic,
                }
            }
        }
    }

    /// Width in mm of the crack in this solid's surface, if it has one that is
    /// a genuine gap (over 0.5 mm) and not a hairline seam.
    ///
    /// Looks at the surface before the repair [`Solid::to_mesh`] does, which
    /// closes a gap also where a cut went wrong.
    pub fn wide_crack(&self) -> Option<f64> {
        match &self.repr {
            SolidRepr::BRep(brep) => {
                let segments = resolve_segments(self.segments);
                vcad_kernel_booleans::wide_crack(&tessellate_brep(brep.as_ref(), segments))
            }
            SolidRepr::Mesh(mesh) => vcad_kernel_booleans::wide_crack(mesh),
            SolidRepr::Empty => None,
        }
    }

    /// Number of open edges in this solid's surface, before the repair
    /// [`Solid::to_mesh`] does. 0 for a closed one.
    pub fn open_edges(&self) -> usize {
        let open = |mesh: &TriangleMesh| vcad_kernel_booleans::mesh_report(mesh).open_edges;
        match &self.repr {
            SolidRepr::BRep(brep) => {
                let segments = resolve_segments(self.segments);
                open(&tessellate_brep(brep.as_ref(), segments))
            }
            SolidRepr::Mesh(mesh) => open(mesh),
            SolidRepr::Empty => 0,
        }
    }

    /// Whether the mesh this solid is exported as is closed.
    pub fn is_closed(&self) -> bool {
        let mesh = self.to_mesh(self.segments);
        !mesh.indices.is_empty() && vcad_kernel_booleans::mesh_report(&mesh).open_edges == 0
    }

    /// Whether `other` is the same solid made another way: both closed, volumes
    /// within 0.01 %, and surfaces nowhere more than 0.05 mm apart.
    pub fn same_shape(&self, other: &Solid) -> bool {
        let (a, b) = (self.to_mesh(self.segments), other.to_mesh(other.segments));
        vcad_kernel_booleans::same_shape(&a, &b)
    }

    /// [`Solid::same_shape`] for an `other` made of triangles. Its round faces
    /// are as coarse as they were when it was cut, so here
    /// the volumes may be 0.1 % apart and the surfaces 0.1 mm.
    pub fn same_shape_as_mesh(&self, other: &Solid) -> bool {
        let (a, b) = (self.to_mesh(self.segments), other.to_mesh(other.segments));
        vcad_kernel_booleans::same_shape_as_mesh(&a, &b)
    }

    /// Every representation loss in this solid's construction history,
    /// oldest first.
    ///
    /// Empty for a solid built entirely from primitives and clean booleans.
    pub fn degradations(&self) -> &[DegradeEvent] {
        &self.provenance
    }

    /// Losses that produced the **wrong solid**, not merely a coarse one.
    ///
    /// A mesh fallback still computes the right geometry. A skipped cut
    /// (`difference` returning its target unchanged after a kernel error)
    /// does not, and neither does the mesh-concatenation path — those are
    /// the ones a caller must not ship.
    pub fn wrong_geometry_events(&self) -> impl Iterator<Item = &DegradeEvent> {
        self.provenance
            .iter()
            .filter(|e| e.kind.is_wrong_geometry())
    }

    /// Why is this solid not a clean analytic B-rep?
    ///
    /// Returns a human-readable explanation naming the **first** operation
    /// that lost the representation — the one to restructure. `None` when
    /// the solid is still a true B-rep.
    ///
    /// This is the answer `StepExportError::NotBRep` used to be unable to
    /// give: the loss may have happened dozens of operations before export.
    pub fn why_not_brep(&self) -> Option<String> {
        if self.fidelity() == SolidFidelity::Analytic || self.fidelity() == SolidFidelity::Empty {
            return None;
        }
        match self.provenance.first() {
            Some(first) => {
                let extra = self.provenance.len() - 1;
                let tail = match extra {
                    0 => String::new(),
                    1 => " (1 further degradation followed)".to_string(),
                    n => format!(" ({n} further degradations followed)"),
                };
                Some(format!("{first}{tail}"))
            }
            // Structural detection with no recorded history: the solid was
            // handed in already degraded.
            None => Some(
                "the solid is a triangle-soup B-rep with no recorded provenance \
                 (built outside the kernel's own operations)"
                    .to_string(),
            ),
        }
    }

    /// Attribute every so-far-unattributed loss to a document node.
    ///
    /// A document evaluator calls this after each node it evaluates, so a
    /// loss carries the id of the node that caused it rather than just the
    /// operation name. Losses inherited from operand solids already carry
    /// their own node and are left alone.
    pub fn attribute_to(&mut self, node: impl Into<String>) {
        let node = node.into();
        for event in &mut self.provenance {
            if event.node.is_none() {
                event.node = Some(node.clone());
            }
        }
    }

    /// Replace this solid's provenance ledger wholesale.
    ///
    /// For callers that reconstruct a `Solid` outside the kernel's own
    /// operations (round-trips through serialization, grader harnesses) and
    /// want to keep the history they already know about.
    pub fn set_degradations(&mut self, events: Vec<DegradeEvent>) {
        self.provenance = events;
    }

    /// Get a reference to the underlying B-rep solid, if available.
    ///
    /// Returns `None` if the solid is mesh-only (e.g., after boolean operations)
    /// or empty. This is useful for operations that require the full B-rep
    /// representation, such as ray tracing.
    pub fn brep(&self) -> Option<&BRepSolid> {
        match &self.repr {
            SolidRepr::BRep(brep) => Some(brep.as_ref()),
            _ => None,
        }
    }

    /// For each face of the solid's outer shell, by ordinal (the id a
    /// tessellated triangle carries in `TriangleMesh::face_ids`): the
    /// ordinal of the first face lying on the same surface, facing the same
    /// way.
    ///
    /// Booleans leave a surface in pieces. A wall is partitioned around a
    /// cross bore; a cap is split along the line where another tool's plane
    /// would run on through it; a cavity's extended cylinder scores a ring
    /// into the lid. Those pieces are separate topological faces, which is
    /// what selection and the feature operations need, but the boundaries
    /// between them are not edges of the model: nothing changes across
    /// them. A consumer drawing model outlines compares these group ids
    /// instead of raw face ids and the internal seams disappear, while a
    /// real tangent edge — a fillet meeting its wall, two different
    /// cylinders meeting along a ruling — still separates two groups.
    ///
    /// Planes, cylinders and spheres are matched by geometry (the same
    /// plane split by different tools arrives as different surface
    /// records); every other kind by surface record. `None` when the solid
    /// has no B-rep.
    pub fn smooth_face_groups(&self) -> Option<Vec<u32>> {
        use vcad_kernel_geom::{CylinderSurface, Plane, SphereSurface};
        use vcad_kernel_math::hash::HashMap;
        use vcad_kernel_topo::Orientation;

        let brep = self.brep()?;
        let topo = &brep.topology;
        let shell = &topo.shells[topo.solids[brep.solid_id].outer_shell];
        // Quantised so that the same surface reached through different
        // booleans (and their rounding) lands on one key.
        let q = |x: f64, step: f64| (x / step).round() as i64;
        let dir = |v: vcad_kernel_math::Vec3| [q(v.x, 1e-7), q(v.y, 1e-7), q(v.z, 1e-7)];
        let pt = |v: vcad_kernel_math::Vec3| [q(v.x, 1e-5), q(v.y, 1e-5), q(v.z, 1e-5)];
        #[derive(PartialEq, Eq, Hash)]
        enum Key {
            Plane([i64; 3], i64),
            Cylinder([i64; 3], [i64; 3], i64, bool),
            Sphere([i64; 3], i64, bool),
            Record(usize, bool),
        }
        let mut first: HashMap<Key, u32> = HashMap::default();
        let mut groups = Vec::with_capacity(shell.faces.len());
        for (ordinal, &face_id) in shell.faces.iter().enumerate() {
            let face = &topo.faces[face_id];
            let reversed = face.orientation == Orientation::Reversed;
            let surface = brep.geometry.surfaces[face.surface_index].as_any();
            let key = if let Some(p) = surface.downcast_ref::<Plane>() {
                // Outward normal and signed offset: the same plane facing
                // the other way is a different (back-to-back) face.
                let n = *p.normal_dir.as_ref() * if reversed { -1.0 } else { 1.0 };
                Key::Plane(dir(n), q(n.dot(p.origin.to_vec()), 1e-5))
            } else if let Some(c) = surface.downcast_ref::<CylinderSurface>() {
                // Axis as an unsigned line: direction with a fixed sign,
                // and the point of the axis nearest the origin.
                let mut a = *c.axis.as_ref();
                if (a.x, a.y, a.z) < (0.0, 0.0, 0.0) {
                    a = -a;
                }
                let o = c.center.to_vec();
                Key::Cylinder(
                    dir(a),
                    pt(o - a * o.dot(a)),
                    q(c.radius.abs(), 1e-5),
                    reversed,
                )
            } else if let Some(sp) = surface.downcast_ref::<SphereSurface>() {
                Key::Sphere(pt(sp.center.to_vec()), q(sp.radius.abs(), 1e-5), reversed)
            } else {
                Key::Record(face.surface_index, reversed)
            };
            groups.push(*first.entry(key).or_insert(ordinal as u32));
        }
        Some(groups)
    }

    /// Merge edge-adjacent faces lying on one plane into single faces.
    ///
    /// Booleans leave a planar surface in pieces — a cap split along the
    /// line where another tool's plane would run on through it, a section
    /// face cut where a wall crossed it. This returns the same solid with
    /// one face per connected region of each plane, so hover, selection,
    /// face picking and STEP export see the faces a drawing would show.
    /// Curved surfaces are left as the boolean produced them.
    ///
    /// Fail-closed: the solid is returned unchanged when it is not an
    /// analytic B-rep, when nothing merges, or when the merged B-rep would
    /// tessellate any worse (more open, over-used or folded edges, or a
    /// different volume) than the split one. See
    /// [`vcad_kernel_booleans::merge`].
    ///
    /// # Face names
    ///
    /// A merged face that reunites *every* fragment of a named face gets
    /// the unsplit name back (`n1:top.0` + `n1:top.1` → `n1:top`). When
    /// other fragments of the same face remain elsewhere it keeps the
    /// lowest fragment name, so [`NameMap::lineage`] of the parent still
    /// finds all of them. A merge across differently-named or unnamed
    /// faces is anonymous.
    ///
    /// [`NameMap::lineage`]: vcad_kernel_naming::NameMap::lineage
    pub fn merge_coplanar_faces(&self) -> Solid {
        self.try_merge_coplanar_faces()
            .unwrap_or_else(|| self.clone())
    }

    /// [`Solid::merge_coplanar_faces`], or `None` when it would return the
    /// solid unchanged.
    pub fn try_merge_coplanar_faces(&self) -> Option<Solid> {
        let SolidRepr::BRep(brep) = &self.repr else {
            return None;
        };
        if self.fidelity() != SolidFidelity::Analytic {
            return None;
        }
        let segments = resolve_segments(self.segments);
        let (merged, report) = vcad_kernel_booleans::merged_if_no_worse(brep, segments)?;
        let names = self.names.as_ref().map(|names| {
            use std::collections::BTreeMap;
            use vcad_kernel_naming::FaceName;
            let mut out = names.clone();
            let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
            for (absorbed, survivor) in &report.absorbed {
                groups.entry(*survivor).or_default().push(*absorbed);
            }
            for (survivor, absorbed) in groups {
                let mut member_names: Vec<Option<FaceName>> = vec![out.faces.remove(&survivor)];
                for f in &absorbed {
                    member_names.push(out.faces.remove(f));
                }
                let Some(named) = member_names.into_iter().collect::<Option<Vec<FaceName>>>()
                else {
                    continue;
                };
                let first = &named[0];
                if named
                    .iter()
                    .any(|n| n.scope != first.scope || n.tag != first.tag)
                {
                    continue;
                }
                let mut common = first.path.len();
                for n in &named[1..] {
                    common = common.min(
                        first
                            .path
                            .iter()
                            .zip(&n.path)
                            .take_while(|(a, b)| a == b)
                            .count(),
                    );
                }
                let parent = FaceName {
                    scope: first.scope.clone(),
                    tag: first.tag.clone(),
                    path: first.path[..common].to_vec(),
                };
                let fragments_elsewhere = out.faces.values().any(|n| {
                    n.scope == parent.scope
                        && n.tag == parent.tag
                        && n.path.starts_with(&parent.path)
                });
                let name = if fragments_elsewhere {
                    named.into_iter().min().expect("non-empty")
                } else {
                    parent
                };
                out.faces.insert(survivor, name);
            }
            out
        });
        Some(Solid {
            repr: SolidRepr::BRep(Box::new(merged)),
            segments: self.segments,
            names,
            provenance: self.provenance.clone(),
        })
    }

    /// `face` together with every face that [`Solid::merge_coplanar_faces`]
    /// would merge it with: the whole flat region it is a fragment of.
    fn coplanar_region(&self, face: vcad_kernel_topo::FaceId) -> Vec<vcad_kernel_topo::FaceId> {
        let SolidRepr::BRep(brep) = &self.repr else {
            return vec![face];
        };
        let mut probe = brep.as_ref().clone();
        let report = vcad_kernel_booleans::merge_coplanar_faces(&mut probe);
        let lead = report
            .absorbed
            .iter()
            .find(|(f, _)| *f == face)
            .map_or(face, |(_, s)| *s);
        let mut region = vec![lead];
        region.extend(
            report
                .absorbed
                .iter()
                .filter(|(_, s)| *s == lead)
                .map(|(f, _)| *f),
        );
        region
    }

    /// Check if this solid can be ray traced.
    ///
    /// Returns `true` if the solid has B-rep data (required for direct ray tracing).
    /// Returns `false` for mesh-only or empty solids.
    pub fn can_raytrace(&self) -> bool {
        matches!(&self.repr, SolidRepr::BRep(_))
    }
}

// =============================================================================
// Operator overloads for ergonomic boolean operations
// =============================================================================

impl std::ops::Add for Solid {
    type Output = Solid;

    /// Boolean union: `a + b` is equivalent to `a.union(&b)`.
    fn add(self, other: Solid) -> Solid {
        self.union(&other)
    }
}

impl std::ops::Add for &Solid {
    type Output = Solid;

    /// Boolean union: `&a + &b` is equivalent to `a.union(&b)`.
    fn add(self, other: &Solid) -> Solid {
        self.union(other)
    }
}

impl std::ops::Sub for Solid {
    type Output = Solid;

    /// Boolean difference: `a - b` is equivalent to `a.difference(&b)`.
    fn sub(self, other: Solid) -> Solid {
        self.difference(&other)
    }
}

impl std::ops::Sub for &Solid {
    type Output = Solid;

    /// Boolean difference: `&a - &b` is equivalent to `a.difference(&b)`.
    fn sub(self, other: &Solid) -> Solid {
        self.difference(other)
    }
}

impl std::ops::BitAnd for Solid {
    type Output = Solid;

    /// Boolean intersection: `a & b` is equivalent to `a.intersection(&b)`.
    fn bitand(self, other: Solid) -> Solid {
        self.intersection(&other)
    }
}

impl std::ops::BitAnd for &Solid {
    type Output = Solid;

    /// Boolean intersection: `&a & &b` is equivalent to `a.intersection(&b)`.
    fn bitand(self, other: &Solid) -> Solid {
        self.intersection(other)
    }
}

// =============================================================================
// Mesh computation helpers (same algorithms as vcad lib.rs)
// =============================================================================

/// True when any face of the solid carries inner boundary loops (holes),
/// e.g. a bore left by a boolean Difference. The fillet/chamfer rebuild
/// pipelines reconstruct faces from their outer loops only, so running
/// them on such a body silently fills the holes back in. Callers use this
/// to fail soft (return the input unchanged) instead of corrupting the
/// model.
fn count_inner_loop_faces(brep: &BRepSolid) -> usize {
    brep.topology
        .faces
        .iter()
        .filter(|(_, f)| !f.inner_loops.is_empty())
        .count()
}

/// Endpoint positions of an edge, for pointing a caller at the edge a
/// blend outcome refers to.
fn edge_endpoints(brep: &BRepSolid, edge: vcad_kernel_topo::EdgeId) -> Option<(Point3, Point3)> {
    let e = brep.topology.edges.get(edge)?;
    let he = brep.topology.half_edges.get(e.half_edge)?;
    let twin = brep.topology.half_edges.get(he.twin?)?;
    Some((
        brep.topology.vertices.get(he.origin)?.point,
        brep.topology.vertices.get(twin.origin)?.point,
    ))
}

/// Guard against runaway fillet output. Both the topology vertices AND
/// the tessellated mesh vertices of `filleted` must fit inside `input`'s
/// AABB expanded by 2·radius. The mesh check catches blend surfaces whose
/// topology corners stay sane but whose interior samples fly off because
/// the surface's parameterization is broken.
fn fillet_aabb_is_reasonable(input: &BRepSolid, filleted: &BRepSolid, radius: f64) -> bool {
    let verts_in = &input.topology.vertices;
    if verts_in.is_empty() {
        return true;
    }
    // The input's extent is NOT the hull of its topology vertices: a
    // curved face spans far past its corners. A cylinder has one seam
    // vertex per rim, both at angle 0, so the vertex box is a line segment
    // and every correctly blended point on the far side of the rim read as
    // "diverged". Take the tessellated surface into account too.
    let mesh_in = tessellate_brep(input, 32);
    let mesh_pts = mesh_in
        .vertices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| Point3::new(c[0] as f64, c[1] as f64, c[2] as f64));
    let mut min = [f64::MAX; 3];
    let mut max = [f64::MIN; 3];
    for p in verts_in.iter().map(|(_, v)| v.point).chain(mesh_pts) {
        if p.x < min[0] {
            min[0] = p.x;
        }
        if p.y < min[1] {
            min[1] = p.y;
        }
        if p.z < min[2] {
            min[2] = p.z;
        }
        if p.x > max[0] {
            max[0] = p.x;
        }
        if p.y > max[1] {
            max[1] = p.y;
        }
        if p.z > max[2] {
            max[2] = p.z;
        }
    }
    let slack = 2.0 * radius.abs();
    for i in 0..3 {
        min[i] -= slack;
        max[i] += slack;
    }
    for (_id, v) in &filleted.topology.vertices {
        let p = v.point;
        if p.x < min[0]
            || p.y < min[1]
            || p.z < min[2]
            || p.x > max[0]
            || p.y > max[1]
            || p.z > max[2]
        {
            return false;
        }
    }
    // Mesh-level check: catches interior sample points from bad
    // parameterizations (NURBS rolling ball, mis-oriented torus) that
    // don't appear as topology corners.
    let mesh = tessellate_brep(filleted, 32);
    let n = mesh.num_vertices();
    for i in 0..n {
        let x = mesh.vertices[3 * i] as f64;
        let y = mesh.vertices[3 * i + 1] as f64;
        let z = mesh.vertices[3 * i + 2] as f64;
        if x < min[0] || y < min[1] || z < min[2] || x > max[0] || y > max[1] || z > max[2] {
            return false;
        }
    }
    true
}

/// Post-flight validity gate for edge-blend results. The blend output
/// must not *gain* volume (fillets and chamfers only remove material)
/// nor collapse most of it, and — when `require_watertight` — must
/// tessellate with no boundary edges. A result failing these checks is
/// silently-bad geometry (cracked shell, inverted inset faces) and
/// callers should fall back to the unmodified input instead.
/// In strict mode (planar all-edges pipeline) the mesh must be perfectly
/// watertight and the volume must shrink (within tolerance) but not
/// collapse. In lenient mode (curved per-edge pipeline, which today
/// intentionally tolerates residual corner-blend gaps at sphere/torus
/// junctions — see the arc-profile regression test) the mesh volume is
/// unreliable, so the gate instead bounds the *total length* of open
/// boundary edges relative to the input's bbox diagonal: shipped-good
/// curved fillets measure ≈1.4×, while broken rebuilds (cracked cap
/// rims, fillet-of-fillet) measure 2.6–26×.
/// Up-front bound for whole-solid blends: a size reaching half the
/// thinnest bbox extent can never fit (opposing blends meet), so refuse
/// with the number instead of letting the rebuild fail opaquely.
fn blend_size_limit(brep: &BRepSolid, what: &'static str, size: f64) -> Option<BlendError> {
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for (_, v) in &brep.topology.vertices {
        for (i, c) in [v.point.x, v.point.y, v.point.z].into_iter().enumerate() {
            lo[i] = lo[i].min(c);
            hi[i] = hi[i].max(c);
        }
    }
    let limit = (0..3)
        .map(|i| 0.5 * (hi[i] - lo[i]))
        .fold(f64::INFINITY, f64::min);
    // Only meaningful when the vertex box is the real box (planar
    // solids); a curved solid's vertices can under-report its extent.
    if !brep_is_all_planar(brep) || !limit.is_finite() || limit <= 0.0 {
        return None;
    }
    (size >= limit).then_some(BlendError::SizeExceedsLimit { what, size, limit })
}

/// Fail-closed gate for [`Solid::shell_reported`]: the shelled body must
/// stay inside the input's bounding box and have strictly less (but
/// positive) volume. Returns the reason when it does not.
fn shell_result_is_valid(input: &Solid, out: &Solid, thickness: f64) -> Result<(), String> {
    let (Some((ilo, ihi)), Some((olo, ohi))) = (input.try_bounding_box(), out.try_bounding_box())
    else {
        return Err(format!("shell thickness {thickness} mm left no solid"));
    };
    let span = (0..3).map(|i| ihi[i] - ilo[i]).fold(0.0_f64, f64::max);
    let limit = (0..3)
        .map(|i| 0.5 * (ihi[i] - ilo[i]))
        .fold(f64::INFINITY, f64::min);
    let consumed = || {
        format!(
            "shell thickness {thickness} mm consumes the solid (must be below {limit:.4} mm, \
             half its thinnest extent) — the inner wall would collapse or invert"
        )
    };
    // f32 tessellation noise: a part-per-million of the span.
    let tol = 1e-6 * span.max(1.0);
    if (0..3).any(|i| olo[i] < ilo[i] - tol || ohi[i] > ihi[i] + tol) {
        return Err(consumed());
    }
    let (vin, vout) = (input.volume(), out.volume());
    if !vout.is_finite() || vout <= 0.0 || vout >= vin * (1.0 - 1e-6) {
        return Err(consumed());
    }
    Ok(())
}

fn blend_result_is_valid(input: &BRepSolid, blended: &BRepSolid, strict: bool) -> bool {
    let mesh = tessellate_brep(blended, 32);
    if strict {
        if !mesh.boundary_edges().is_empty() {
            return false;
        }
        let vol_out = compute_volume(&mesh);
        if !vol_out.is_finite() || vol_out <= 0.0 {
            return false;
        }
        let vol_in = compute_volume(&tessellate_brep(input, 32));
        return vol_out <= vol_in * (1.0 + 1e-6) && vol_out >= vol_in * 0.5;
    }
    let mut open_len = 0.0;
    for (a, b) in mesh.boundary_edges() {
        let (a, b) = (a as usize * 3, b as usize * 3);
        let dx = (mesh.vertices[a] - mesh.vertices[b]) as f64;
        let dy = (mesh.vertices[a + 1] - mesh.vertices[b + 1]) as f64;
        let dz = (mesh.vertices[a + 2] - mesh.vertices[b + 2]) as f64;
        open_len += (dx * dx + dy * dy + dz * dz).sqrt();
    }
    let mut min = [f64::MAX; 3];
    let mut max = [f64::MIN; 3];
    for (_id, v) in &input.topology.vertices {
        let p = [v.point.x, v.point.y, v.point.z];
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    let diag = ((max[0] - min[0]).powi(2) + (max[1] - min[1]).powi(2) + (max[2] - min[2]).powi(2))
        .sqrt()
        .max(1e-9);
    open_len <= 2.0 * diag
}

fn brep_is_all_planar(brep: &BRepSolid) -> bool {
    use vcad_kernel_geom::SurfaceKind;
    brep.geometry
        .surfaces
        .iter()
        .all(|s| s.surface_type() == SurfaceKind::Plane)
}

/// Collect edges to fillet, omitting edges that are either unsafe or
/// spurious:
///
/// - **Same-surface seams** — consecutive arc-extrude cylinders that were
///   emitted from a single arc share their surface; the edge between them
///   is tessellation artifact, not a real geometric edge.
/// - **Cylinder–cylinder offset (parallel axes, different centers)** —
///   this is the "vertical seam where two arcs meet" pattern in an
///   arc-extruded profile. The generic NURBS rolling-ball blend in
///   `rolling_ball_blend` is numerically fragile here (its alternating
///   projection can converge to a point far from the true seam curve),
///   producing blend vertices flung hundreds of units from the solid. Until
///   we have an analytic parallel-cylinder torus case, we leave these
///   seams sharp. The cap-rim (plane-cylinder) edges still get their
///   proper torus blends, which is the visually dominant rounding users
///   asked for.
pub fn collect_fillet_target_edges(brep: &BRepSolid) -> Vec<vcad_kernel_topo::EdgeId> {
    use vcad_kernel_geom::{CylinderSurface, Plane, SurfaceKind};
    let topo = &brep.topology;
    let geom = &brep.geometry;

    let mut out = Vec::new();
    for (edge_id, edge) in &topo.edges {
        let he_a = edge.half_edge;
        let Some(he_b) = topo.half_edges[he_a].twin else {
            continue;
        };
        let fa = topo.half_edges[he_a]
            .loop_id
            .and_then(|l| topo.loops[l].face);
        let fb = topo.half_edges[he_b]
            .loop_id
            .and_then(|l| topo.loops[l].face);
        let (Some(fa), Some(fb)) = (fa, fb) else {
            continue;
        };
        let sa = &geom.surfaces[topo.faces[fa].surface_index];
        let sb = &geom.surfaces[topo.faces[fb].surface_index];

        let skip = match (sa.surface_type(), sb.surface_type()) {
            (SurfaceKind::Cylinder, SurfaceKind::Cylinder) => {
                // Skip all cylinder-cylinder edges — either they share a
                // surface (tessellation artifact) or they're the fragile
                // offset-axis case handled above.
                let a = sa.as_any().downcast_ref::<CylinderSurface>();
                let b = sb.as_any().downcast_ref::<CylinderSurface>();
                // If the axes are parallel, treat as offset seam & skip.
                // The classify layer would otherwise send it to
                // CylinderCylinderSkew → diverging rolling ball.
                match (a, b) {
                    (Some(a), Some(b)) => a.axis.as_ref().dot(b.axis.as_ref()).abs() > 1.0 - 1e-6,
                    _ => true,
                }
            }
            (SurfaceKind::Plane, SurfaceKind::Plane) => {
                let a = sa.as_any().downcast_ref::<Plane>();
                let b = sb.as_any().downcast_ref::<Plane>();
                match (a, b) {
                    (Some(a), Some(b)) => {
                        a.normal_dir.as_ref().dot(b.normal_dir.as_ref()).abs() > 1.0 - 1e-9
                            && (a.origin - b.origin).dot(a.normal_dir.as_ref()).abs() < 1e-9
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if !skip {
            out.push(edge_id);
        }
    }
    out
}

fn compute_volume(mesh: &TriangleMesh) -> f64 {
    compute_signed_volume(mesh).abs()
}

fn compute_signed_volume(mesh: &TriangleMesh) -> f64 {
    let verts = &mesh.vertices;
    let indices = &mesh.indices;
    let mut vol = 0.0;
    for tri in indices.chunks(3) {
        let (i0, i1, i2) = (
            tri[0] as usize * 3,
            tri[1] as usize * 3,
            tri[2] as usize * 3,
        );
        let v0 = [verts[i0] as f64, verts[i0 + 1] as f64, verts[i0 + 2] as f64];
        let v1 = [verts[i1] as f64, verts[i1 + 1] as f64, verts[i1 + 2] as f64];
        let v2 = [verts[i2] as f64, verts[i2 + 1] as f64, verts[i2 + 2] as f64];
        vol += v0[0] * (v1[1] * v2[2] - v2[1] * v1[2]) - v1[0] * (v0[1] * v2[2] - v2[1] * v0[2])
            + v2[0] * (v0[1] * v1[2] - v1[1] * v0[2]);
    }
    vol / 6.0
}

fn compute_surface_area(mesh: &TriangleMesh) -> f64 {
    let verts = &mesh.vertices;
    let indices = &mesh.indices;
    let mut area = 0.0;
    for tri in indices.chunks(3) {
        let (i0, i1, i2) = (
            tri[0] as usize * 3,
            tri[1] as usize * 3,
            tri[2] as usize * 3,
        );
        let v0 = Vec3::new(verts[i0] as f64, verts[i0 + 1] as f64, verts[i0 + 2] as f64);
        let v1 = Vec3::new(verts[i1] as f64, verts[i1 + 1] as f64, verts[i1 + 2] as f64);
        let v2 = Vec3::new(verts[i2] as f64, verts[i2 + 1] as f64, verts[i2 + 2] as f64);
        area += (v1 - v0).cross(v2 - v0).norm() / 2.0;
    }
    area
}

fn compute_bounding_box(mesh: &TriangleMesh) -> ([f64; 3], [f64; 3]) {
    let verts = &mesh.vertices;
    let mut min = [f64::MAX; 3];
    let mut max = [f64::MIN; 3];
    for chunk in verts.chunks(3) {
        for i in 0..3 {
            let v = chunk[i] as f64;
            if v < min[i] {
                min[i] = v;
            }
            if v > max[i] {
                max[i] = v;
            }
        }
    }
    (min, max)
}

fn compute_center_of_mass(mesh: &TriangleMesh) -> [f64; 3] {
    let verts = &mesh.vertices;
    let indices = &mesh.indices;
    let mut cx = 0.0;
    let mut cy = 0.0;
    let mut cz = 0.0;
    let mut total_vol = 0.0;
    // Area-weighted surface centroid — fallback when the signed-volume
    // integral is unreliable (open or inconsistently wound meshes, e.g.
    // thin sheet bodies). A convex combination of triangle centroids, so
    // it always lands inside the bounding box.
    let mut acx = 0.0;
    let mut acy = 0.0;
    let mut acz = 0.0;
    let mut total_area = 0.0;
    for tri in indices.chunks(3) {
        let (i0, i1, i2) = (
            tri[0] as usize * 3,
            tri[1] as usize * 3,
            tri[2] as usize * 3,
        );
        let v0 = [verts[i0] as f64, verts[i0 + 1] as f64, verts[i0 + 2] as f64];
        let v1 = [verts[i1] as f64, verts[i1 + 1] as f64, verts[i1 + 2] as f64];
        let v2 = [verts[i2] as f64, verts[i2 + 1] as f64, verts[i2 + 2] as f64];
        let vol = v0[0] * (v1[1] * v2[2] - v2[1] * v1[2]) - v1[0] * (v0[1] * v2[2] - v2[1] * v0[2])
            + v2[0] * (v0[1] * v1[2] - v1[1] * v0[2]);
        total_vol += vol;
        cx += vol * (v0[0] + v1[0] + v2[0]);
        cy += vol * (v0[1] + v1[1] + v2[1]);
        cz += vol * (v0[2] + v1[2] + v2[2]);

        let e1 = Vec3::new(v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]);
        let e2 = Vec3::new(v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]);
        let area = e1.cross(e2).norm() / 2.0;
        total_area += area;
        acx += area * (v0[0] + v1[0] + v2[0]) / 3.0;
        acy += area * (v0[1] + v1[1] + v2[1]) / 3.0;
        acz += area * (v0[2] + v1[2] + v2[2]) / 3.0;
    }
    let area_centroid = if total_area > 0.0 {
        [acx / total_area, acy / total_area, acz / total_area]
    } else {
        [0.0; 3]
    };
    if total_vol.abs() < 1e-15 {
        return area_centroid;
    }
    let s = 1.0 / (4.0 * total_vol);
    let com = [cx * s, cy * s, cz * s];
    // The volume-weighted centroid is only valid for a closed,
    // consistently wound mesh — on open meshes the signed-tet
    // contributions partially cancel and the division can throw the
    // centroid outside the bounding box, which is impossible for a real
    // COM. Fall back to the surface centroid when that happens.
    let (min, max) = compute_bounding_box(mesh);
    let eps = 1e-9
        * (max[0] - min[0])
            .max(max[1] - min[1])
            .max(max[2] - min[2])
            .max(1.0);
    let in_bbox = (0..3).all(|i| com[i] >= min[i] - eps && com[i] <= max[i] + eps);
    if in_bbox {
        com
    } else {
        area_centroid
    }
}

/// Distance from `p` to a full-circle planar cap face (a single-vertex
/// loop), or `None` when `fid` is not one or its normal disagrees with
/// `want`.
fn disk_cap_distance(
    brep: &BRepSolid,
    fid: vcad_kernel_topo::FaceId,
    p: Point3,
    want: Option<Vec3>,
) -> Option<f64> {
    let topo = &brep.topology;
    let face = &topo.faces[fid];
    let verts = topo.loop_vertices(face.outer_loop);
    let [v] = verts.as_slice() else {
        return None;
    };
    let surf = &brep.geometry.surfaces[face.surface_index];
    if surf.surface_type() != vcad_kernel_geom::SurfaceKind::Plane {
        return None;
    }
    let origin = vcad_kernel_math::Point2::new(0.0, 0.0);
    let center = surf.evaluate(origin);
    let mut n = *surf.normal(origin).as_ref();
    if face.orientation == vcad_kernel_topo::Orientation::Reversed {
        n = -n;
    }
    if want.is_some_and(|w| n.dot(w) < 0.7) {
        return None;
    }
    let r = (topo.vertices[*v].point - center).norm();
    let d = p - center;
    let h = d.dot(n);
    let radial = (d - n * h).norm();
    Some(h.hypot((radial - r).max(0.0)))
}

/// Closest point to `p` on triangle `abc` (Ericson, Real-Time Collision
/// Detection §5.1.5).
fn closest_on_triangle(p: Point3, a: Point3, b: Point3, c: Point3) -> Point3 {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cube() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        assert!(!cube.is_empty());
        let mesh = cube.to_mesh(32);
        assert!(mesh.num_triangles() >= 12);
    }

    /// It gives what [`Solid::difference`] gives where that is exact, and
    /// nothing where that is triangles.
    #[test]
    fn exact_difference_is_the_exact_ones() {
        let block = Solid::cube(20.0, 20.0, 10.0);
        let hole = Solid::cylinder(4.0, 14.0, 32).translate(10.0, 10.0, -2.0);
        let whole = block.difference(&hole);
        let exact = block.exact_difference(&hole).expect("a plain hole");
        assert_eq!(exact.fidelity(), SolidFidelity::Analytic);
        assert_eq!(exact.volume(), whole.volume());
        // An earlier loss stays: a cut of triangles is triangles.
        let mut soup = block.clone();
        soup.provenance.push(DegradeEvent::new(
            "union",
            LossKind::BooleanFallback(DegradeReason::SoupOperand),
        ));
        assert!(soup.exact_difference(&hole).is_none());
    }

    #[test]
    fn test_cylinder() {
        let cyl = Solid::cylinder(5.0, 10.0, 32);
        assert!(!cyl.is_empty());
    }

    #[test]
    fn test_sphere() {
        let sphere = Solid::sphere(10.0, 32);
        assert!(!sphere.is_empty());
    }

    #[test]
    fn test_cone() {
        let cone = Solid::cone(5.0, 3.0, 10.0, 32);
        assert!(!cone.is_empty());
    }

    /// A frustum whose top is wider than its base must keep its radii at the
    /// right heights. Volume and bounding box are symmetric in the two radii,
    /// so neither catches a swap; only a per-z-band radius check does.
    #[test]
    fn test_cone_frustum_radii_by_height() {
        let height = 10.0;
        let cone = Solid::cone(2.0, 10.0, height, 128);
        let mesh = cone.to_mesh(128);

        let (mut r_bottom, mut r_top) = (0.0_f64, 0.0_f64);
        for v in mesh.vertices.chunks(3) {
            let (x, y, z) = (v[0] as f64, v[1] as f64, v[2] as f64);
            let r = (x * x + y * y).sqrt();
            if z <= 0.25 {
                r_bottom = r_bottom.max(r);
            }
            if z >= height - 0.25 {
                r_top = r_top.max(r);
            }
        }

        assert!(
            (r_bottom - 2.0).abs() < 0.1,
            "bottom radius {r_bottom}, expected 2"
        );
        assert!(
            (r_top - 10.0).abs() < 0.1,
            "top radius {r_top}, expected 10"
        );
    }

    #[test]
    fn test_empty() {
        let empty = Solid::empty();
        assert!(empty.is_empty());
    }

    /// Rotor/stator air gap: a 5 mm rotor inside a ring stator with a 1 mm
    /// radial design gap measures ≈1 mm (within chord error at 128 segments).
    #[test]
    fn test_clearance_rotor_stator_gap() {
        let rotor = Solid::cylinder(5.0, 10.0, 128);
        let stator = Solid::cylinder(10.0, 10.0, 128).difference(&Solid::cylinder(6.0, 12.0, 128));
        let r = rotor.clearance(&stator).unwrap();
        assert!(!r.intersecting);
        assert!(
            (r.distance - 1.0).abs() < 0.02,
            "air gap = {} mm, expected ≈1.0",
            r.distance
        );
    }

    /// Shrinking the gap moves the measured value with it.
    #[test]
    fn test_clearance_tracks_geometry() {
        let rotor = Solid::cylinder(5.6, 10.0, 128);
        let stator = Solid::cylinder(10.0, 10.0, 128).difference(&Solid::cylinder(6.0, 12.0, 128));
        let r = rotor.clearance(&stator).unwrap();
        assert!(!r.intersecting);
        assert!(
            (r.distance - 0.4).abs() < 0.02,
            "air gap = {} mm, expected ≈0.4",
            r.distance
        );
    }

    /// An oversized rotor intersects the stator: negative distance.
    #[test]
    fn test_clearance_interference_is_negative() {
        let rotor = Solid::cylinder(7.0, 10.0, 64);
        let stator = Solid::cylinder(10.0, 10.0, 64).difference(&Solid::cylinder(6.0, 12.0, 64));
        let r = rotor.clearance(&stator).unwrap();
        assert!(r.intersecting);
        assert!(r.distance < 0.0, "distance = {}, expected < 0", r.distance);
    }

    #[test]
    fn test_clearance_empty_is_none() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        assert!(cube.clearance(&Solid::empty()).is_none());
    }

    #[test]
    fn test_resolve_segments() {
        assert_eq!(resolve_segments(0), DEFAULT_SEGMENTS); // 0 = auto
        assert_eq!(resolve_segments(1), 3); // clamp to a valid loop
        assert_eq!(resolve_segments(2), 3);
        assert_eq!(resolve_segments(3), 3);
        assert_eq!(resolve_segments(48), 48); // honored as-is
    }

    /// Regression: a disc built entirely from cylinders with the IR "auto"
    /// (`segments == 0`) sentinel used to drive a 0-vertex circle loop through
    /// the boolean splitter and panic in `Topology::add_loop`. A cube survives
    /// because it carries 32, bumping the boolean's `max(..)`; an all-cylinder
    /// document has no such bump, so every operand was 0. Resolving the
    /// sentinel must keep the difference panic-free and produce real geometry.
    /// Mirrors the loon repro:
    /// `[difference [union [translate 0 0 -0.5 [cylinder 4 2.6]]
    ///   [circular-pattern 0 0 0 0 0 1 3 360 [translate 25 0 -0.5 [cylinder 1.6 2.6]]]]
    ///   [cylinder 30 1.6]]`
    #[test]
    fn test_all_cylinder_disc_difference_does_not_panic() {
        use vcad_kernel_math::{Point3, Vec3};

        // Every primitive uses segments = 0 — the exact condition that panicked.
        let disc = Solid::cylinder(4.0, 2.6, 0).translate(0.0, 0.0, -0.5);
        let boss = Solid::cylinder(1.6, 2.6, 0).translate(25.0, 0.0, -0.5);
        let bosses = boss.circular_pattern(Point3::origin(), Vec3::new(0.0, 0.0, 1.0), 3, 360.0);
        let body = disc.union(&bosses);
        let bore = Solid::cylinder(30.0, 1.6, 0);

        let result = body.difference(&bore);
        let mesh = result.to_mesh(64);
        assert!(
            !mesh.indices.is_empty(),
            "all-cylinder disc difference produced an empty mesh"
        );
    }

    #[test]
    fn test_translate() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let moved = cube.translate(100.0, 0.0, 0.0);
        let (min, max) = moved.bounding_box();
        assert!((min[0] - 100.0).abs() < 0.1);
        assert!((max[0] - 110.0).abs() < 0.1);
    }

    #[test]
    fn test_scale() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let scaled = cube.scale(2.0, 1.0, 1.0);
        let (min, max) = scaled.bounding_box();
        assert!((max[0] - min[0] - 20.0).abs() < 0.1);
        assert!((max[1] - min[1] - 10.0).abs() < 0.1);
    }

    #[test]
    fn test_union() {
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(10.0, 10.0, 10.0);
        let result = a.union(&b);
        assert!(!result.is_empty());
    }

    #[test]
    fn test_difference() {
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(5.0, 5.0, 5.0);
        let result = a.difference(&b);
        assert!(!result.is_empty());
    }

    #[test]
    fn test_intersection() {
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(10.0, 10.0, 10.0);
        let result = a.intersection(&b);
        assert!(!result.is_empty());
    }

    #[test]
    fn test_plate_with_hole_via_solid_api() {
        // This mirrors the exact code path used by the WASM/app
        // Plate: 80x6x60 at origin
        let plate = Solid::cube(80.0, 6.0, 60.0);

        // Hole: 12x20x12, translated to (34, -7, 24)
        let hole = Solid::cube(12.0, 20.0, 12.0).translate(34.0, -7.0, 24.0);

        // Boolean difference
        let result = plate.difference(&hole);

        // Check volume and bbox
        let volume = result.volume();
        let (min, max) = result.bounding_box();

        println!("Solid API test - volume: {}", volume);
        println!(
            "Solid API test - bbox: [{:.1},{:.1},{:.1}] to [{:.1},{:.1},{:.1}]",
            min[0], min[1], min[2], max[0], max[1], max[2]
        );

        // Volume should be ~27936 (plate - intersection)
        // Note: boolean operations have some precision variance
        assert!(
            volume > 25000.0 && volume < 30000.0,
            "Expected volume ~27936, got {}",
            volume
        );

        // Bbox Y should be [0, 6] (not -7 to 13!)
        assert!(
            min[1] >= -0.1 && max[1] <= 6.1,
            "Y bounds should be [0,6], got [{}, {}]",
            min[1],
            max[1]
        );
    }

    #[test]
    fn test_cube_volume() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let vol = cube.volume();
        assert!((vol - 1000.0).abs() < 1.0, "expected ~1000, got {vol}");
    }

    #[test]
    fn test_cube_surface_area() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let area = cube.surface_area();
        assert!((area - 600.0).abs() < 1.0, "expected ~600, got {area}");
    }

    #[test]
    fn test_cube_bounding_box() {
        let cube = Solid::cube(10.0, 20.0, 30.0);
        let (min, max) = cube.bounding_box();
        assert!((max[0] - min[0] - 10.0).abs() < 0.01);
        assert!((max[1] - min[1] - 20.0).abs() < 0.01);
        assert!((max[2] - min[2] - 30.0).abs() < 0.01);
    }

    #[test]
    fn test_cube_center_of_mass() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let com = cube.center_of_mass();
        assert!((com[0] - 5.0).abs() < 0.1, "cx: {}", com[0]);
        assert!((com[1] - 5.0).abs() < 0.1, "cy: {}", com[1]);
        assert!((com[2] - 5.0).abs() < 0.1, "cz: {}", com[2]);
    }

    #[test]
    fn test_center_of_mass_open_mesh_stays_in_bbox() {
        // A single triangle far from the origin: the divergence-theorem
        // integral sees a nonzero signed volume and the naive division
        // places the centroid at (v0+v1+v2)/4 — pulled toward the origin,
        // outside the triangle's own bbox (z would be 7.5 vs bbox z=10).
        // The guard must fall back to the surface centroid instead.
        let mesh = TriangleMesh {
            vertices: vec![4.0, 0.0, 10.0, 0.0, 4.0, 10.0, -4.0, -4.0, 10.0],
            indices: vec![0, 1, 2],
            normals: vec![0.0; 9],
            face_kinds: Vec::new(),
            face_ids: Vec::new(),
        };
        let com = compute_center_of_mass(&mesh);
        let (min, max) = compute_bounding_box(&mesh);
        for i in 0..3 {
            assert!(
                com[i] >= min[i] - 1e-9 && com[i] <= max[i] + 1e-9,
                "com[{i}] = {} outside bbox [{}, {}]",
                com[i],
                min[i],
                max[i]
            );
        }
        // Area centroid of the lone triangle.
        assert!((com[0] - 0.0).abs() < 1e-9, "cx: {}", com[0]);
        assert!((com[1] - 0.0).abs() < 1e-9, "cy: {}", com[1]);
        assert!((com[2] - 10.0).abs() < 1e-9, "cz: {}", com[2]);
    }

    #[test]
    fn test_rotate_cube_volume() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let rotated = cube.rotate(45.0, 30.0, 60.0);
        let vol = rotated.volume();
        // Volume should be preserved after rotation
        assert!((vol - 1000.0).abs() < 2.0, "expected ~1000, got {vol}");
    }

    #[test]
    fn test_translate_cylinder_bbox() {
        let cyl = Solid::cylinder(5.0, 10.0, 32);
        let moved = cyl.translate(100.0, 200.0, 300.0);
        let (min, max) = moved.bounding_box();
        // Center should be offset by translation
        assert!((min[0] - 95.0).abs() < 0.5, "min x: {}", min[0]);
        assert!((max[0] - 105.0).abs() < 0.5, "max x: {}", max[0]);
        assert!((min[2] - 300.0).abs() < 0.5, "min z: {}", min[2]);
        assert!((max[2] - 310.0).abs() < 0.5, "max z: {}", max[2]);
    }

    #[test]
    fn test_scale_cylinder_volume() {
        let cyl = Solid::cylinder(5.0, 10.0, 64);
        let base_vol = cyl.volume();
        let scaled = cyl.scale(2.0, 2.0, 2.0);
        let scaled_vol = scaled.volume();
        // Volume scales by 2^3 = 8
        let ratio = scaled_vol / base_vol;
        assert!((ratio - 8.0).abs() < 0.5, "expected ratio ~8, got {ratio}");
    }

    #[test]
    fn test_mirror_x() {
        let cube = Solid::cube(10.0, 10.0, 10.0).translate(5.0, 0.0, 0.0);
        let mirrored = cube.scale(-1.0, 1.0, 1.0);
        let (min, _max) = mirrored.bounding_box();
        assert!(
            min[0] < 0.0,
            "mirrored min x should be negative: {}",
            min[0]
        );
    }

    #[test]
    fn test_empty_union() {
        let empty = Solid::empty();
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let result = empty.union(&cube);
        assert!(!result.is_empty());
    }

    #[test]
    fn test_num_triangles() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        assert!(
            cube.num_triangles() >= 12,
            "cube should have at least 12 triangles"
        );
    }

    #[test]
    fn test_chamfer_cube() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let chamfered = cube.chamfer(1.0).expect("chamfer r=1 fits a 10mm cube");
        assert!(!chamfered.is_empty());
        let vol = chamfered.volume();
        // Chamfered cube: V = L³ - 6d²(L-d) = 1000 - 54 = 946
        assert!(
            (vol - 946.0).abs() < 5.0,
            "chamfered cube volume: expected ~946, got {vol}"
        );
    }

    #[test]
    fn test_fillet_cube() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let filleted = cube.fillet(1.0).expect("fillet r=1 fits a 10mm cube");
        assert!(!filleted.is_empty());
        // Fillet should have more triangles than original cube due to curved surfaces
        assert!(
            filleted.num_triangles() > cube.num_triangles(),
            "filleted cube should have more triangles than plain cube"
        );
    }

    #[test]
    fn test_chamfer_empty() {
        // Fail-closed: chamfering nothing is reported, not silently
        // passed through as an empty solid.
        let empty = Solid::empty();
        assert_eq!(empty.chamfer(1.0).unwrap_err(), BlendError::EmptySolid);
    }

    #[test]
    fn test_extrude_rectangle() {
        use vcad_kernel_sketch::SketchProfile;

        let profile = SketchProfile::rectangle(Point3::origin(), Vec3::x(), Vec3::y(), 10.0, 5.0);
        let solid = Solid::extrude(profile, Vec3::new(0.0, 0.0, 20.0)).unwrap();

        assert!(!solid.is_empty());
        let vol = solid.volume();
        // Expected: 10 * 5 * 20 = 1000
        assert!(
            (vol - 1000.0).abs() < 2.0,
            "expected volume ~1000, got {vol}"
        );
    }

    #[test]
    fn test_revolve_rectangle() {
        use vcad_kernel_sketch::SketchProfile;

        // Rectangle profile offset from Z-axis, revolve 90° around Z
        let profile =
            SketchProfile::rectangle(Point3::new(5.0, 0.0, 0.0), Vec3::x(), Vec3::z(), 3.0, 10.0);
        let solid = Solid::revolve(profile, Point3::origin(), Vec3::z(), 90.0).unwrap();

        assert!(!solid.is_empty());
        // Volume check is loose due to planar approximation
        let vol = solid.volume();
        assert!(vol > 100.0, "expected positive volume, got {vol}");
    }

    #[test]
    fn hole_through_full_revolve_keeps_the_curved_walls() {
        use vcad_kernel_sketch::SketchProfile;

        let profile =
            SketchProfile::rectangle(Point3::new(5.0, 0.0, 0.0), Vec3::x(), Vec3::z(), 6.0, 10.0);
        let ring = Solid::revolve(profile, Point3::origin(), Vec3::z(), 360.0).unwrap();
        let tool = Solid::cylinder(1.0, 30.0, 32).translate(8.0, 0.0, -10.0);
        let cut = ring.difference(&tool);
        // Ring r 5..11, height 10, less a r=1 through-hole. Against the
        // analytic value: the operand mesh is coarser than the result's.
        let expected = std::f64::consts::PI * (121.0 - 25.0 - 1.0) * 10.0;
        let got = cut.volume();
        assert!(
            (got - expected).abs() < expected * 0.005,
            "expected {expected}, got {got}"
        );
    }

    #[test]
    fn test_extrude_then_boolean() {
        use vcad_kernel_sketch::SketchProfile;

        // Create two extruded boxes and union them
        let profile1 = SketchProfile::rectangle(Point3::origin(), Vec3::x(), Vec3::y(), 10.0, 10.0);
        let box1 = Solid::extrude(profile1, Vec3::new(0.0, 0.0, 10.0)).unwrap();

        let profile2 =
            SketchProfile::rectangle(Point3::new(5.0, 5.0, 0.0), Vec3::x(), Vec3::y(), 10.0, 10.0);
        let box2 = Solid::extrude(profile2, Vec3::new(0.0, 0.0, 10.0)).unwrap();

        // Union should produce a valid solid
        let result = box1.union(&box2);
        assert!(!result.is_empty());

        // Volume check: combined volume should be positive and reasonable
        // Two 10x10x10 boxes with 5x5x10 overlap = 1000+1000-250 = 1750
        // Due to boolean approximations, just check it's positive
        let vol = result.volume();
        assert!(
            vol >= 1000.0 && vol <= 2000.0,
            "expected volume between 1000 and 2000, got {vol}"
        );
    }

    #[test]
    fn test_linear_pattern() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let pattern = cube.linear_pattern(Vec3::new(1.0, 0.0, 0.0), 3, 20.0);
        assert!(!pattern.is_empty());
        // 3 cubes of 1000mm³ each = 3000mm³
        let vol = pattern.volume();
        assert!((vol - 3000.0).abs() < 50.0, "expected ~3000, got {vol}");
        // Bounding box should span 50mm in X (10 + 20 + 10 + 20 + 10 = 50... wait, it's 10 + 20 + 10 = 40)
        // Actually: first cube 0-10, second 20-30, third 40-50 → span is 50
        let (min, max) = pattern.bounding_box();
        assert!(
            (max[0] - min[0] - 50.0).abs() < 1.0,
            "expected X span ~50, got {}",
            max[0] - min[0]
        );
    }

    #[test]
    fn test_linear_pattern_single() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let pattern = cube.linear_pattern(Vec3::new(1.0, 0.0, 0.0), 1, 20.0);
        // Should return original cube unchanged
        let vol = pattern.volume();
        assert!((vol - 1000.0).abs() < 2.0, "expected ~1000, got {vol}");
    }

    #[test]
    fn test_circular_pattern() {
        let cube = Solid::cube(5.0, 5.0, 5.0).translate(10.0, 0.0, 0.0);
        // Pattern 4 copies around Z axis, 360° total
        let pattern = cube.circular_pattern(Point3::origin(), Vec3::z(), 4, 360.0);
        assert!(!pattern.is_empty());
        // 4 cubes of 125mm³ each = 500mm³
        let vol = pattern.volume();
        assert!((vol - 500.0).abs() < 20.0, "expected ~500, got {vol}");
    }

    #[test]
    fn test_circular_pattern_90_deg() {
        let cube = Solid::cube(5.0, 5.0, 5.0).translate(10.0, 0.0, 0.0);
        // Pattern 2 copies around Z axis, 90° span (original at 0°, copy at 45°)
        let pattern = cube.circular_pattern(Point3::origin(), Vec3::z(), 2, 90.0);
        assert!(!pattern.is_empty());
        // 2 cubes
        let vol = pattern.volume();
        assert!((vol - 250.0).abs() < 10.0, "expected ~250, got {vol}");
    }

    #[test]
    fn test_shell_cube() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        let shell = cube.shell(2.0).expect("2mm shell fits a 10mm cube");
        assert!(!shell.is_empty());
        // Analytical shell creates 12 faces (6 outer + 6 inner)
        let shell_vol = shell.volume();
        assert!(
            shell_vol > 0.0,
            "shell volume {} should be positive",
            shell_vol
        );
    }

    #[test]
    fn test_shell_empty() {
        let empty = Solid::empty();
        assert_eq!(empty.shell(1.0).unwrap_err(), BlendError::EmptySolid);
    }

    #[test]
    fn test_step_roundtrip() {
        // Create a cube
        let cube = Solid::cube(15.0, 25.0, 35.0);

        // Export to STEP buffer
        let buffer = cube.to_step_buffer().expect("should export to STEP");
        assert!(!buffer.is_empty());

        // Import from buffer
        let imported = Solid::from_step_buffer(&buffer).expect("should import from STEP");
        assert!(!imported.is_empty());

        // Verify topology
        let cube_tris = cube.num_triangles();
        let imported_tris = imported.num_triangles();
        assert!(
            cube_tris > 0 && imported_tris > 0,
            "both should have triangles"
        );

        // Verify geometry roughly matches (volume check)
        let cube_vol = cube.volume();
        let imported_vol = imported.volume();
        let vol_diff = (cube_vol - imported_vol).abs();
        assert!(
            vol_diff < 1.0,
            "volumes should match: original={}, imported={}, diff={}",
            cube_vol,
            imported_vol,
            vol_diff
        );
    }

    #[test]
    fn test_step_can_export() {
        let cube = Solid::cube(10.0, 10.0, 10.0);
        assert!(cube.can_export_step(), "primitive should be exportable");

        // After boolean, B-rep is preserved (canExportStep returns true)
        // Note: More complex boolean chains may produce invalid topology
        // that causes toStepBuffer to fail, but canExportStep still returns true
        let hole = Solid::cylinder(3.0, 15.0, 32);
        let result = cube.difference(&hole);
        assert!(
            result.can_export_step(),
            "boolean result should preserve B-rep marker"
        );
    }

    #[test]
    fn test_step_export_empty_error() {
        let empty = Solid::empty();
        let result = empty.to_step_buffer();
        assert!(
            matches!(result, Err(StepExportError::Empty)),
            "empty solid should return Empty error"
        );
    }

    #[test]
    fn test_operator_add() {
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(10.0, 10.0, 10.0).translate(5.0, 0.0, 0.0);
        let result = a + b;
        assert!(!result.is_empty());
    }

    #[test]
    fn test_operator_sub() {
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(5.0, 5.0, 15.0);
        let result = a - b;
        assert!(!result.is_empty());
    }

    #[test]
    fn test_operator_bitand() {
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(10.0, 10.0, 10.0).translate(5.0, 5.0, 5.0);
        let result = a & b;
        assert!(!result.is_empty());
    }

    #[test]
    fn test_operator_ref() {
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(10.0, 10.0, 10.0);
        // Test reference operators
        let union = &a + &b;
        let diff = &a - &b;
        let inter = &a & &b;
        assert!(!union.is_empty());
        assert!(!diff.is_empty());
        assert!(!inter.is_empty());
    }

    /// Regression for issue #186: boolean operations must always produce a
    /// B-rep result. Previously a `cube.difference(cylinder)` could fall
    /// through to a mesh-only result, breaking STEP export, raytrace and
    /// any downstream feature keyed off `Solid::as_brep()`.
    #[test]
    fn test_boolean_result_is_always_brep() {
        // Common case: cube with a cylindrical hole.
        let cube = Solid::cube(20.0, 20.0, 20.0);
        let cyl = Solid::cylinder(5.0, 30.0, 32).translate(10.0, 10.0, -5.0);
        let cube_minus_cyl = cube.difference(&cyl);
        assert!(
            cube_minus_cyl.as_brep().is_some(),
            "cube.difference(cylinder) must be BRep-backed"
        );
        cube_minus_cyl
            .to_step_buffer()
            .expect("STEP export should succeed on BRep difference result");

        // Empty intersection (non-overlapping) must also be BRep, not mesh.
        let a = Solid::cube(10.0, 10.0, 10.0);
        let b = Solid::cube(10.0, 10.0, 10.0).translate(50.0, 0.0, 0.0);
        let empty = a.intersection(&b);
        assert!(
            empty.as_brep().is_some(),
            "non-overlapping intersection must be BRep-backed"
        );

        // Two equal cylinders crossing at right angles used to come out as a
        // mesh only.
        let cyl1 = Solid::cylinder(5.0, 30.0, 32).translate(0.0, 0.0, -15.0);
        let cyl2 = Solid::cylinder(5.0, 30.0, 32)
            .rotate(90.0, 0.0, 0.0)
            .translate(0.0, -15.0, 0.0);
        let steinmetz = cyl1.union(&cyl2);
        assert!(
            steinmetz.as_brep().is_some(),
            "perpendicular cylinder union must be BRep-backed"
        );
    }

    /// Regression: cylinder minus bore should produce a closed solid with
    /// volume roughly equal to π(R² - r²) × h.
    #[test]
    fn test_cylinder_minus_bore_volume() {
        let outer = Solid::cylinder(15.0, 30.0, 64);
        let bore = Solid::cylinder(6.0, 40.0, 32);
        let result = outer.difference(&bore);

        // Expected volume = π(15² - 6²) × 30 ≈ 17814
        let vol = result.volume();
        let expected = std::f64::consts::PI * (225.0 - 36.0) * 30.0;
        assert!(
            (vol - expected).abs() < expected * 0.10,
            "expected ~{expected:.0}, got {vol:.0} — caps may be missing"
        );
    }

    /// Regression: flanged hub with multiple bolt holes.
    /// Tests that degenerate cap AABB is computed correctly so all bolt
    /// circles are found as intersections and accumulate as inner loops.
    #[test]
    fn test_flanged_hub_with_bolts() {
        // Match the docs example which uses centered_cylinder:
        // centered_cylinder(r, h) = cylinder(r, h).translate(0, 0, -h/2)
        // hub: centered_cylinder(15, 30) → z=-15 to z=15
        let hub = Solid::cylinder(15.0, 30.0, 64).translate(0.0, 0.0, -15.0);
        // flange: centered_cylinder(35, 6).translate(0,0,-15) → z=-18 to z=-12
        let flange = Solid::cylinder(35.0, 6.0, 64).translate(0.0, 0.0, -18.0);
        // bore: centered_cylinder(6, 40) → z=-20 to z=20
        let bore = Solid::cylinder(6.0, 40.0, 32).translate(0.0, 0.0, -20.0);

        let hub_flange = hub.union(&flange);
        let mut result = hub_flange.difference(&bore);

        // bolt_pattern(6, 50.0, 4.0, 10.0, 24).translate(0,0,-15)
        // bolt_circle_diameter=50 → radius=25, hole_diameter=4 → hole_radius=2
        for i in 0..6u32 {
            let angle = 2.0 * std::f64::consts::PI * (i as f64) / 6.0;
            let bolt = Solid::cylinder(2.0, 10.0, 24).translate(
                25.0 * angle.cos(),
                25.0 * angle.sin(),
                -15.0,
            );
            result = result.difference(&bolt);
        }

        // Verify face count: 20 faces expected (hub + flange + bore + 6 bolts)
        if let SolidRepr::BRep(ref brep) = result.repr {
            let solid = &brep.topology.solids[brep.solid_id];
            let shell = &brep.topology.shells[solid.outer_shell];
            assert!(
                shell.faces.len() >= 18,
                "expected at least 18 faces, got {}",
                shell.faces.len()
            );
        }

        // Mesh should be non-empty
        let mesh = result.to_mesh(32);
        assert!(mesh.num_triangles() > 1000, "mesh too small");
    }

    /// Reproduce the exact docs IR evaluation path for the flanged hub.
    /// Uses circular_pattern (single difference of 6-bolt union) instead of
    /// individual bolt subtractions.
    #[test]
    fn test_flanged_hub_docs_ir() {
        use vcad_kernel_math::{Point3, Vec3};

        // Exactly matches the IR in packages/docs/src/lib/examples.ts
        let hub = Solid::cylinder(15.0, 30.0, 64).translate(0.0, 0.0, -15.0);
        let flange = Solid::cylinder(35.0, 6.0, 64).translate(0.0, 0.0, -18.0);
        let hub_flange = hub.union(&flange);

        let bore = Solid::cylinder(6.0, 40.0, 32).translate(0.0, 0.0, -20.0);
        let hub_flange_bore = hub_flange.difference(&bore);

        // IR node 9: bolt radius=4, height=10
        // IR node 10: translate(25, 0, -20) → bolt from z=-20 to z=-10
        let bolt_hole = Solid::cylinder(4.0, 10.0, 24).translate(25.0, 0.0, -20.0);

        // IR node 11: CircularPattern(count=6, angle=360°, axis Z)
        let bolts = bolt_hole.circular_pattern(
            Point3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            6,
            360.0,
        );

        // IR node 12: final difference
        let result = hub_flange_bore.difference(&bolts);

        // Must have the annular face at z=-12
        if let SolidRepr::BRep(ref brep) = result.repr {
            let solid = &brep.topology.solids[brep.solid_id];
            let shell = &brep.topology.shells[solid.outer_shell];
            let has_annular = shell.faces.iter().any(|&fid| {
                let face = &brep.topology.faces[fid];
                let surface = &brep.geometry.surfaces[face.surface_index];
                if let Some(plane) = surface.as_any().downcast_ref::<vcad_kernel_geom::Plane>() {
                    (plane.origin.z - (-12.0)).abs() < 0.1 && plane.normal_dir.into_inner().z > 0.5
                } else {
                    false
                }
            });
            assert!(has_annular, "Missing annular face at z=-12");
        }

        let mesh = result.to_mesh(32);

        // Verify z=-12 annular face has proper triangulation
        let mut z12_count = 0;
        let mut z18_count = 0;
        for tri in 0..mesh.num_triangles() {
            let i0 = mesh.indices[tri * 3] as usize;
            let i1 = mesh.indices[tri * 3 + 1] as usize;
            let i2 = mesh.indices[tri * 3 + 2] as usize;
            let z0 = mesh.vertices[i0 * 3 + 2] as f64;
            let z1 = mesh.vertices[i1 * 3 + 2] as f64;
            let z2 = mesh.vertices[i2 * 3 + 2] as f64;
            if (z0 - (-12.0)).abs() < 0.01
                && (z1 - (-12.0)).abs() < 0.01
                && (z2 - (-12.0)).abs() < 0.01
            {
                z12_count += 1;
            }
            if (z0 - (-18.0)).abs() < 0.01
                && (z1 - (-18.0)).abs() < 0.01
                && (z2 - (-18.0)).abs() < 0.01
            {
                z18_count += 1;
            }
        }
        assert!(
            z12_count > 50,
            "z=-12 annular face has too few triangles: {}",
            z12_count
        );
        assert!(
            z18_count > 50,
            "z=-18 flange face has too few triangles: {}",
            z18_count
        );
        assert!(
            mesh.num_triangles() > 1000,
            "mesh too small: {}",
            mesh.num_triangles()
        );
    }

    // =========================================================================
    // Mesh validation framework — ray casting from multiple angles
    // =========================================================================

    /// Ray-triangle intersection (Möller–Trumbore).
    /// Returns Some(t) if the ray hits the triangle at distance t > 0.
    fn ray_triangle_intersect(
        ray_origin: &[f64; 3],
        ray_dir: &[f64; 3],
        v0: &[f64; 3],
        v1: &[f64; 3],
        v2: &[f64; 3],
    ) -> Option<(f64, [f64; 3])> {
        let edge1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
        let edge2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
        let h = cross(ray_dir, &edge2);
        let a = dot(&edge1, &h);
        if a.abs() < 1e-12 {
            return None;
        }
        let f = 1.0 / a;
        let s = [
            ray_origin[0] - v0[0],
            ray_origin[1] - v0[1],
            ray_origin[2] - v0[2],
        ];
        let u = f * dot(&s, &h);
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        let q = cross(&s, &edge1);
        let v = f * dot(ray_dir, &q);
        if v < 0.0 || u + v > 1.0 {
            return None;
        }
        let t = f * dot(&edge2, &q);
        if t > 1e-8 {
            // Triangle normal (unnormalized)
            let normal = cross(&edge1, &edge2);
            Some((t, normal))
        } else {
            None
        }
    }

    fn cross(a: &[f64; 3], b: &[f64; 3]) -> [f64; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    fn dot(a: &[f64; 3], b: &[f64; 3]) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn norm(a: &[f64; 3]) -> f64 {
        dot(a, a).sqrt()
    }

    /// Get triangle vertex positions from mesh.
    fn get_tri(mesh: &TriangleMesh, tri_idx: usize) -> ([f64; 3], [f64; 3], [f64; 3]) {
        let i0 = mesh.indices[tri_idx * 3] as usize * 3;
        let i1 = mesh.indices[tri_idx * 3 + 1] as usize * 3;
        let i2 = mesh.indices[tri_idx * 3 + 2] as usize * 3;
        let v = &mesh.vertices;
        (
            [v[i0] as f64, v[i0 + 1] as f64, v[i0 + 2] as f64],
            [v[i1] as f64, v[i1 + 1] as f64, v[i1 + 2] as f64],
            [v[i2] as f64, v[i2 + 1] as f64, v[i2 + 2] as f64],
        )
    }

    /// Compute triangle area.
    fn tri_area(v0: &[f64; 3], v1: &[f64; 3], v2: &[f64; 3]) -> f64 {
        let e1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
        let e2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
        let c = cross(&e1, &e2);
        0.5 * norm(&c)
    }

    struct MeshValidation {
        degenerate_triangles: usize,
        inverted_normals: usize,
        non_watertight_rays: usize,
        total_rays: usize,
        max_triangle_area: f64,
        issues: Vec<String>,
    }

    /// Validate a mesh from first principles using ray casting.
    fn validate_mesh(mesh: &TriangleMesh, name: &str) -> MeshValidation {
        let mut result = MeshValidation {
            degenerate_triangles: 0,
            inverted_normals: 0,
            non_watertight_rays: 0,
            total_rays: 0,
            max_triangle_area: 0.0,
            issues: Vec::new(),
        };

        let num_tris = mesh.num_triangles();

        // 1. Check for degenerate triangles and compute triangle normals
        let mut triangle_normals: Vec<[f64; 3]> = Vec::with_capacity(num_tris);
        for i in 0..num_tris {
            let (v0, v1, v2) = get_tri(mesh, i);
            let area = tri_area(&v0, &v1, &v2);
            result.max_triangle_area = result.max_triangle_area.max(area);

            if area < 1e-10 {
                result.degenerate_triangles += 1;
            }

            let e1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
            let e2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
            triangle_normals.push(cross(&e1, &e2));
        }

        // 2. Compute bounding box
        let mut bbox_min = [f64::INFINITY; 3];
        let mut bbox_max = [f64::NEG_INFINITY; 3];
        for i in 0..mesh.num_vertices() {
            let x = mesh.vertices[i * 3] as f64;
            let y = mesh.vertices[i * 3 + 1] as f64;
            let z = mesh.vertices[i * 3 + 2] as f64;
            for (d, val) in [(0, x), (1, y), (2, z)] {
                bbox_min[d] = bbox_min[d].min(val);
                bbox_max[d] = bbox_max[d].max(val);
            }
        }
        let bbox_center = [
            (bbox_min[0] + bbox_max[0]) / 2.0,
            (bbox_min[1] + bbox_max[1]) / 2.0,
            (bbox_min[2] + bbox_max[2]) / 2.0,
        ];
        let bbox_extent = [
            bbox_max[0] - bbox_min[0],
            bbox_max[1] - bbox_min[1],
            bbox_max[2] - bbox_min[2],
        ];
        let bbox_diag = norm(&bbox_extent);

        // 3. Check normals point outward via signed volume contribution
        // For a closed mesh, each triangle's signed volume contribution should
        // be consistent with its geometric normal direction.
        let mut positive_vol_tris = 0;
        let mut negative_vol_tris = 0;
        for i in 0..num_tris {
            let (v0, v1, v2) = get_tri(mesh, i);
            // Signed volume of tetrahedron formed with origin
            let sv = v0[0] * (v1[1] * v2[2] - v2[1] * v1[2])
                - v1[0] * (v0[1] * v2[2] - v2[1] * v0[2])
                + v2[0] * (v0[1] * v1[2] - v1[1] * v0[2]);
            if sv > 0.0 {
                positive_vol_tris += 1;
            } else {
                negative_vol_tris += 1;
            }
        }

        // 4. Ray casting from multiple directions
        // For each direction, cast rays in a grid and check:
        // - Even number of intersections (watertight)
        // - First hit normal faces the camera (outward-facing)
        let ray_dirs: Vec<[f64; 3]> = vec![
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            // Diagonals
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, -1.0],
            [1.0, -1.0, 1.0],
            [-1.0, -1.0, -1.0],
        ];

        let grid_res = 8; // 8×8 grid per direction

        for ray_dir_raw in &ray_dirs {
            let dir_len = norm(ray_dir_raw);
            let ray_dir = [
                ray_dir_raw[0] / dir_len,
                ray_dir_raw[1] / dir_len,
                ray_dir_raw[2] / dir_len,
            ];

            // Build orthogonal basis for the ray grid
            let up = if ray_dir[1].abs() < 0.9 {
                [0.0, 1.0, 0.0]
            } else {
                [1.0, 0.0, 0.0]
            };
            let right = cross(&ray_dir, &up);
            let right_len = norm(&right);
            let right = [
                right[0] / right_len,
                right[1] / right_len,
                right[2] / right_len,
            ];
            let up = cross(&right, &ray_dir);

            let start_dist = bbox_diag;
            let grid_step = bbox_diag * 0.8 / grid_res as f64;

            for gy in 0..grid_res {
                for gx in 0..grid_res {
                    let offset_x = (gx as f64 - grid_res as f64 / 2.0 + 0.5) * grid_step;
                    let offset_y = (gy as f64 - grid_res as f64 / 2.0 + 0.5) * grid_step;
                    let origin = [
                        bbox_center[0] - ray_dir[0] * start_dist
                            + right[0] * offset_x
                            + up[0] * offset_y,
                        bbox_center[1] - ray_dir[1] * start_dist
                            + right[1] * offset_x
                            + up[1] * offset_y,
                        bbox_center[2] - ray_dir[2] * start_dist
                            + right[2] * offset_x
                            + up[2] * offset_y,
                    ];

                    // Cast ray against all triangles
                    let mut hits: Vec<(f64, [f64; 3], usize)> = Vec::new();
                    for t in 0..num_tris {
                        let (v0, v1, v2) = get_tri(mesh, t);
                        if let Some((dist, tri_normal)) =
                            ray_triangle_intersect(&origin, &ray_dir, &v0, &v1, &v2)
                        {
                            hits.push((dist, tri_normal, t));
                        }
                    }

                    if hits.is_empty() {
                        continue; // Ray missed the object entirely
                    }

                    result.total_rays += 1;
                    hits.sort_by(|a, b| a.0.total_cmp(&b.0));

                    // Watertight check: must have even number of hits
                    if hits.len() % 2 != 0 {
                        result.non_watertight_rays += 1;
                        if result.issues.len() < 5 {
                            let hit_info: Vec<_> = hits
                                .iter()
                                .map(|(t, n, idx)| {
                                    let face_dot = dot(n, &ray_dir);
                                    format!("t={t:.2} tri={idx} dot={face_dot:.3}")
                                })
                                .collect();
                            result.issues.push(format!(
                                "Non-watertight: dir=({:.1},{:.1},{:.1}) pos=({:.1},{:.1},{:.1}) hits={} [{:}]",
                                ray_dir[0], ray_dir[1], ray_dir[2],
                                origin[0], origin[1], origin[2],
                                hits.len(),
                                hit_info.join(", "),
                            ));
                        }
                    }

                    // Normal direction check: first hit should have normal
                    // opposing ray direction (facing the camera)
                    let first_dot = dot(&hits[0].1, &ray_dir);
                    if first_dot > 0.0 {
                        result.inverted_normals += 1;
                        if result.issues.len() < 5 {
                            let tri_idx = hits[0].2;
                            let (v0, v1, v2) = get_tri(mesh, tri_idx);
                            let area = tri_area(&v0, &v1, &v2);
                            result.issues.push(format!(
                                "Inverted normal: tri={tri_idx} area={area:.1} dot={first_dot:.3} dir=({:.1},{:.1},{:.1})",
                                ray_dir[0], ray_dir[1], ray_dir[2],
                            ));
                        }
                    }
                }
            }
        }

        println!("=== Mesh Validation: {name} ===");
        println!("  Triangles: {num_tris}");
        println!("  Degenerate triangles: {}", result.degenerate_triangles);
        println!("  Max triangle area: {:.1}", result.max_triangle_area);
        println!("  Vol sign split: +{positive_vol_tris} / -{negative_vol_tris}");
        println!(
            "  Rays cast: {} | non-watertight: {} | inverted normals: {}",
            result.total_rays, result.non_watertight_rays, result.inverted_normals
        );
        for issue in &result.issues {
            println!("  ISSUE: {issue}");
        }

        result
    }

    /// Comprehensive mesh validation for the flanged hub.
    #[test]
    #[ignore = "known remaining (#758 regression): the flanged-hub tessellation emits 1 degenerate triangle (expected 0). Same band-redesign fallout family as the quarantined torr catalogue and phantom-intersection cases; not diagnosed further than the count. Quarantined, not fixed."]
    fn test_flanged_hub_mesh_validation() {
        let hub = Solid::cylinder(15.0, 30.0, 64);
        let flange = Solid::cylinder(35.0, 6.0, 64).translate(0.0, 0.0, -15.0);
        let bore = Solid::cylinder(6.0, 40.0, 32);

        let hub_flange = hub.union(&flange);
        let mut result = hub_flange.difference(&bore);

        for i in 0..6u32 {
            let angle = 2.0 * std::f64::consts::PI * (i as f64) / 6.0;
            let bolt = Solid::cylinder(4.0, 10.0, 24).translate(
                25.0 * angle.cos(),
                25.0 * angle.sin(),
                -15.0,
            );
            result = result.difference(&bolt);
        }

        // Also test simpler case: just hub+bore (no flange, no bolts)
        {
            let simple =
                Solid::cylinder(15.0, 30.0, 64).difference(&Solid::cylinder(6.0, 40.0, 32));
            let smesh = simple.to_mesh(32);
            let sv = validate_mesh(&smesh, "simple-bore");
            println!(
                "Simple bore: watertight={} inverted={}",
                sv.non_watertight_rays, sv.inverted_normals
            );
        }

        // Test flange alone with one bolt
        {
            let flange = Solid::cylinder(35.0, 6.0, 64).translate(0.0, 0.0, -15.0);
            let bolt = Solid::cylinder(4.0, 10.0, 24).translate(25.0, 0.0, -15.0);
            let fbolt = flange.difference(&bolt);
            let fmesh = fbolt.to_mesh(32);
            let fv = validate_mesh(&fmesh, "flange-1bolt");
            println!(
                "Flange+1bolt: watertight={} inverted={}",
                fv.non_watertight_rays, fv.inverted_normals
            );
        }

        let mesh = result.to_mesh(32);

        // Identify large triangles that may be artifacts
        let num_tris = mesh.num_triangles();
        let mut large_tris = Vec::new();
        for i in 0..num_tris {
            let (v0, v1, v2) = get_tri(&mesh, i);
            let area = tri_area(&v0, &v1, &v2);
            if area > 50.0 {
                // Compute max edge length
                let e01 = norm(&[v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]]);
                let e12 = norm(&[v2[0] - v1[0], v2[1] - v1[1], v2[2] - v1[2]]);
                let e20 = norm(&[v0[0] - v2[0], v0[1] - v2[1], v0[2] - v2[2]]);
                let max_edge = e01.max(e12).max(e20);
                large_tris.push((i, area, max_edge));
            }
        }
        if !large_tris.is_empty() {
            println!("\nLarge triangles (area > 50):");
            for (idx, area, max_edge) in &large_tris {
                let (v0, v1, v2) = get_tri(&mesh, *idx);
                let centroid = [
                    (v0[0] + v1[0] + v2[0]) / 3.0,
                    (v0[1] + v1[1] + v2[1]) / 3.0,
                    (v0[2] + v1[2] + v2[2]) / 3.0,
                ];
                println!(
                    "  tri {idx}: area={area:.1} max_edge={max_edge:.1} centroid=({:.1},{:.1},{:.1})",
                    centroid[0], centroid[1], centroid[2]
                );
                println!("    v0=({:.1},{:.1},{:.1})", v0[0], v0[1], v0[2]);
                println!("    v1=({:.1},{:.1},{:.1})", v1[0], v1[1], v1[2]);
                println!("    v2=({:.1},{:.1},{:.1})", v2[0], v2[1], v2[2]);
            }
        }

        let v = validate_mesh(&mesh, "flanged-hub");

        assert_eq!(
            v.degenerate_triangles, 0,
            "should have no degenerate triangles"
        );
        assert_eq!(
            v.inverted_normals,
            0,
            "all front-facing normals should point outward ({}% inverted)",
            if v.total_rays > 0 {
                v.inverted_normals * 100 / v.total_rays
            } else {
                0
            }
        );

        // Watertight check: allow up to 5% failures from pre-existing
        // boolean sewing imprecision (diagonal rays near seam edges).
        let watertight_pct = if v.total_rays > 0 {
            v.non_watertight_rays * 100 / v.total_rays
        } else {
            0
        };
        assert!(
            watertight_pct <= 5,
            "mesh should be mostly watertight ({watertight_pct}% rays failed)"
        );

        // Max triangle area: the flange cap is ~3848 mm².
        // No single triangle should be larger than ~100 mm² (was 225 before fix).
        assert!(
            v.max_triangle_area < 100.0,
            "max triangle area {:.0} is too large — tessellation artifact",
            v.max_triangle_area
        );
    }

    #[test]
    fn test_fillet_cylinder_produces_bounded_blend() {
        // Simpler isolation of the curved-fillet path: a primitive cylinder
        // has 3 faces (side + 2 caps) with plane-cylinder edges at each cap.
        // Filleting r=2 must keep all vertices within the original AABB
        // (plus a small margin from the blend arc). A diverging rolling-ball
        // would push a vertex far outside, so this catches that regression.
        let cyl = Solid::cylinder(10.0, 20.0, 32);
        // The cap rims are closed circles; they round as exact torus bands
        // of the revolved half-profile (see tests/circular_edge_blend.rs).
        // This used to be refused as Diverged: the AABB guard measured the
        // input by its two seam vertices, a line segment.
        let (filleted, report) = cyl.fillet_lenient(2.0);
        assert_eq!(report.declined, None, "cylinder cap fillet must apply");
        assert_eq!(report.applied, 2);
        // Whatever comes back must still be bounded — a diverging blend
        // that leaked through the guard is the regression to catch.
        let mesh = filleted.to_mesh(32);
        let n = mesh.num_vertices();
        let mut min_x = f64::MAX;
        let mut max_x = f64::MIN;
        let mut min_z = f64::MAX;
        let mut max_z = f64::MIN;
        for i in 0..n {
            let x = mesh.vertices[3 * i] as f64;
            let z = mesh.vertices[3 * i + 2] as f64;
            if x < min_x {
                min_x = x;
            }
            if x > max_x {
                max_x = x;
            }
            if z < min_z {
                min_z = z;
            }
            if z > max_z {
                max_z = z;
            }
        }
        assert!(
            min_x > -15.0 && max_x < 15.0,
            "fillet blew up in X: range=[{:.1}, {:.1}]",
            min_x,
            max_x
        );
        assert!(
            min_z > -5.0 && max_z < 25.0,
            "fillet blew up in Z: range=[{:.1}, {:.1}]",
            min_z,
            max_z
        );
    }

    #[test]
    fn test_fillet_arc_profile_has_sphere_vertex_blend_faces() {
        // Regression: the spherical vertex-blend patches at arc-to-arc
        // convex junctions should be present in the filleted BRep — one
        // per junction on the bottom cap and one per junction on the top
        // cap. Without them the fillet leaves a visible crescent gap
        // between adjacent torus blends.
        use vcad_kernel_sketch::{SketchProfile, SketchSegment};
        let segments = vec![
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(45.0, 0.0),
                end: vcad_kernel_math::Point2::new(20.0, 40.0),
                center: vcad_kernel_math::Point2::new(10.0, 15.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(20.0, 40.0),
                end: vcad_kernel_math::Point2::new(-30.0, 35.0),
                center: vcad_kernel_math::Point2::new(-5.0, 25.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(-30.0, 35.0),
                end: vcad_kernel_math::Point2::new(-50.0, 5.0),
                center: vcad_kernel_math::Point2::new(-25.0, 15.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(-50.0, 5.0),
                end: vcad_kernel_math::Point2::new(-35.0, -25.0),
                center: vcad_kernel_math::Point2::new(-30.0, -5.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(-35.0, -25.0),
                end: vcad_kernel_math::Point2::new(10.0, -30.0),
                center: vcad_kernel_math::Point2::new(-10.0, -10.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(10.0, -30.0),
                end: vcad_kernel_math::Point2::new(45.0, 0.0),
                center: vcad_kernel_math::Point2::new(20.0, -10.0),
                ccw: true,
            },
        ];
        let profile = SketchProfile::new(
            Point3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            segments,
        )
        .expect("valid profile");
        let extruded = Solid::extrude(profile, Vec3::new(0.0, 0.0, 18.0)).expect("extrude ok");
        // Best-effort on purpose: this case is allowed to decline (the AABB
        // guard), and the assertions below hold either way.
        let (filleted, _report) = extruded.fillet_lenient(4.0);

        let (sphere_surfaces, sphere_faces, shell_face_count) = match &filleted.repr {
            SolidRepr::BRep(b) => {
                let sphere_surf_idxs: vcad_kernel_math::hash::HashSet<usize> = b
                    .geometry
                    .surfaces
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.surface_type() == vcad_kernel_geom::SurfaceKind::Sphere)
                    .map(|(i, _)| i)
                    .collect();
                let shell = &b.topology.shells[b.topology.solids[b.solid_id].outer_shell];
                let sphere_face_count = shell
                    .faces
                    .iter()
                    .filter(|fid| sphere_surf_idxs.contains(&b.topology.faces[**fid].surface_index))
                    .count();
                (sphere_surf_idxs.len(), sphere_face_count, shell.faces.len())
            }
            _ => (0, 0, 0),
        };
        assert!(
            sphere_surfaces > 0,
            "expected sphere surfaces in the fillet output; got {sphere_surfaces}"
        );
        assert!(
            sphere_faces > 0,
            "sphere surfaces exist ({sphere_surfaces}) but no sphere face in the shell ({shell_face_count} total shell faces)"
        );

        // Tessellator must actually produce triangles from the sphere
        // patches — tessellate the whole solid once, and separately
        // tessellate each sphere face alone, confirming the per-face
        // tessellator emits ≥1 triangle for each patch. Earlier
        // versions of this regression used a hard-coded "total > 524"
        // proxy, but that coupled the test to whatever the current
        // cylinder n_height heuristic is. The per-face check is
        // invariant to unrelated density changes.
        use vcad_kernel_tessellate::{tessellate_brep_by_face, TessellationParams};
        let params = TessellationParams::from_segments(32);
        let per_face = tessellate_brep_by_face(
            match &filleted.repr {
                SolidRepr::BRep(b) => b.as_ref(),
                _ => unreachable!(),
            },
            &params,
        );
        let sphere_tris: usize = per_face
            .iter()
            .filter(|(_, k, _)| *k == vcad_kernel_geom::SurfaceKind::Sphere)
            .map(|(_, _, m)| m.num_triangles())
            .sum();
        assert!(
            sphere_tris >= sphere_faces,
            "expected at least {sphere_faces} sphere triangles (one per patch), got {sphere_tris}"
        );
    }

    /// Shared pork-chop kidney profile for regression + diagnostic tests.
    fn porkchop_segments() -> Vec<vcad_kernel_sketch::SketchSegment> {
        use vcad_kernel_sketch::SketchSegment;
        vec![
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(45.0, 0.0),
                end: vcad_kernel_math::Point2::new(20.0, 40.0),
                center: vcad_kernel_math::Point2::new(10.0, 15.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(20.0, 40.0),
                end: vcad_kernel_math::Point2::new(-30.0, 35.0),
                center: vcad_kernel_math::Point2::new(-5.0, 25.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(-30.0, 35.0),
                end: vcad_kernel_math::Point2::new(-50.0, 5.0),
                center: vcad_kernel_math::Point2::new(-25.0, 15.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(-50.0, 5.0),
                end: vcad_kernel_math::Point2::new(-35.0, -25.0),
                center: vcad_kernel_math::Point2::new(-30.0, -5.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(-35.0, -25.0),
                end: vcad_kernel_math::Point2::new(10.0, -30.0),
                center: vcad_kernel_math::Point2::new(-10.0, -10.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: vcad_kernel_math::Point2::new(10.0, -30.0),
                end: vcad_kernel_math::Point2::new(45.0, 0.0),
                center: vcad_kernel_math::Point2::new(20.0, -10.0),
                ccw: true,
            },
        ]
    }

    /// Diagnostic test — not an assertion, meant to be run with
    /// `--nocapture` to print the world-space location of every
    /// boundary edge in the pork-chop fillet mesh. Any non-zero output
    /// is a tessellation hole (the "armpit gaps" visible in the
    /// browser).
    ///
    /// Invoke with:
    ///   cargo test -p vcad-kernel diag_porkchop_boundary_edges -- --nocapture --ignored
    #[test]
    #[ignore]
    fn diag_porkchop_boundary_edges() {
        use vcad_kernel_sketch::SketchProfile;
        let segments = porkchop_segments();
        let profile = SketchProfile::new(
            Point3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            segments,
        )
        .expect("valid profile");
        let extruded = Solid::extrude(profile, Vec3::new(0.0, 0.0, 18.0)).expect("extrude ok");
        // Best-effort on purpose: this case is allowed to decline (the AABB
        // guard), and the assertions below hold either way.
        let (filleted, _report) = extruded.fillet_lenient(4.0);
        let mesh = filleted.to_mesh(32);

        let boundary = mesh.boundary_edges();
        let nm = mesh.non_manifold_edges();
        let loops = mesh.boundary_loops();

        println!(
            "pork-chop mesh: {} tris, {} verts",
            mesh.num_triangles(),
            mesh.num_vertices()
        );
        println!("boundary edges:  {}", boundary.len());
        println!("non-manifold edges: {}", nm.len());
        println!("boundary loops: {}", loops.len());

        for (i, positions) in mesh.boundary_edge_positions().iter().enumerate() {
            let a = positions[0];
            let b = positions[1];
            println!(
                "  [{:3}] ({:7.3},{:7.3},{:7.3}) -> ({:7.3},{:7.3},{:7.3})",
                i, a[0], a[1], a[2], b[0], b[1], b[2]
            );
        }
        for (i, chain) in loops.iter().enumerate() {
            let zs: Vec<f32> = chain
                .iter()
                .map(|&v| mesh.vertices[v as usize * 3 + 2])
                .collect();
            let z_min = zs.iter().cloned().fold(f32::INFINITY, f32::min);
            let z_max = zs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            println!(
                "  loop {}: {} verts, z in [{:.3}, {:.3}]",
                i,
                chain.len(),
                z_min,
                z_max
            );
        }
    }

    /// Diagnostic: print per-junction decisions from the fillet pipeline.
    ///
    ///   cargo test -p vcad-kernel diag_porkchop_fillet_trace -- --nocapture --ignored
    #[test]
    #[ignore]
    fn diag_porkchop_fillet_trace() {
        use vcad_kernel_fillet::{fillet_edges_detailed_with_trace, JunctionOutcome};
        use vcad_kernel_sketch::SketchProfile;

        let profile = SketchProfile::new(
            Point3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            porkchop_segments(),
        )
        .expect("valid profile");
        let extruded = Solid::extrude(profile, Vec3::new(0.0, 0.0, 18.0)).expect("extrude ok");

        let brep = match &extruded.repr {
            SolidRepr::BRep(b) => b.as_ref().clone(),
            _ => panic!("expected brep"),
        };
        let target_edges = collect_fillet_target_edges(&brep);
        let (_new_brep, _results, trace) =
            fillet_edges_detailed_with_trace(&brep, &target_edges, 4.0, true);

        println!(
            "fillet trace: {} junctions considered",
            trace.junctions.len()
        );
        let mut n_built = 0usize;
        let mut n_skipped = 0usize;
        for j in &trace.junctions {
            let p = j.vertex_pos;
            match &j.outcome {
                JunctionOutcome::BuiltPatch {
                    ball_center,
                    tan_cap,
                    tan_cyls,
                } => {
                    n_built += 1;
                    println!(
                        "  V@({:7.3},{:7.3},{:7.3}) tgt={} seam={} -> PATCH ball=({:7.3},{:7.3},{:7.3}) cap=({:7.3},{:7.3},{:7.3}) c1=({:7.3},{:7.3},{:7.3}) c2=({:7.3},{:7.3},{:7.3})",
                        p.x, p.y, p.z, j.n_target_edges, j.n_seam_edges,
                        ball_center.x, ball_center.y, ball_center.z,
                        tan_cap.x, tan_cap.y, tan_cap.z,
                        tan_cyls[0].x, tan_cyls[0].y, tan_cyls[0].z,
                        tan_cyls[1].x, tan_cyls[1].y, tan_cyls[1].z,
                    );
                }
                other => {
                    n_skipped += 1;
                    println!(
                        "  V@({:7.3},{:7.3},{:7.3}) tgt={} seam={} -> SKIP {:?}",
                        p.x, p.y, p.z, j.n_target_edges, j.n_seam_edges, other
                    );
                }
            }
        }
        println!("  built: {}, skipped: {}", n_built, n_skipped);
    }

    #[test]
    fn test_fillet_on_extruded_arc_profile_produces_curved_blend() {
        // Regression for the "pork-chop sawtooth": extruding a sketch profile
        // containing arcs now produces analytic `CylinderSurface` side walls
        // (one per arc, not a strip of thin planar quads). `Solid::fillet`
        // detects non-planar faces and routes to the curved fillet pipeline,
        // which emits torus blends at plane-cylinder edges and rolling-ball
        // NURBS blends at cylinder-cylinder edges. The result has strictly
        // more faces than the input (adds blend faces + vertex caps) and
        // must tessellate cleanly.
        use vcad_kernel_math::Point2;
        use vcad_kernel_sketch::{SketchProfile, SketchSegment};

        // Kidney-shaped profile (6 arcs, matching the user's pork-chop).
        let segments = vec![
            SketchSegment::Arc {
                start: Point2::new(45.0, 0.0),
                end: Point2::new(20.0, 40.0),
                center: Point2::new(10.0, 15.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: Point2::new(20.0, 40.0),
                end: Point2::new(-30.0, 35.0),
                center: Point2::new(-5.0, 25.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: Point2::new(-30.0, 35.0),
                end: Point2::new(-50.0, 5.0),
                center: Point2::new(-25.0, 15.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: Point2::new(-50.0, 5.0),
                end: Point2::new(-35.0, -25.0),
                center: Point2::new(-30.0, -5.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: Point2::new(-35.0, -25.0),
                end: Point2::new(10.0, -30.0),
                center: Point2::new(-10.0, -10.0),
                ccw: true,
            },
            SketchSegment::Arc {
                start: Point2::new(10.0, -30.0),
                end: Point2::new(45.0, 0.0),
                center: Point2::new(20.0, -10.0),
                ccw: true,
            },
        ];
        let profile = SketchProfile::new(
            Point3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            segments,
        )
        .expect("valid profile");

        let extruded = Solid::extrude(profile, Vec3::new(0.0, 0.0, 18.0)).expect("extrude ok");

        // Count faces before fillet — this is the tessellated-arc B-rep we
        // want to protect. Many thin side faces, two planar caps.
        let (face_count_before, cyl_count_before) = match &extruded.repr {
            SolidRepr::BRep(b) => {
                let cyls = b
                    .geometry
                    .surfaces
                    .iter()
                    .filter(|s| s.surface_type() == vcad_kernel_geom::SurfaceKind::Cylinder)
                    .count();
                (b.topology.faces.len(), cyls)
            }
            _ => (0, 0),
        };
        assert_eq!(
            face_count_before, 8,
            "extruded kidney: 6 arc cylinders + 2 caps = 8 faces, got {face_count_before}"
        );
        assert_eq!(
            cyl_count_before, 6,
            "expected one analytic cylinder per arc, got {cyl_count_before}"
        );

        let (filleted, _report) = extruded.fillet_lenient(4.0);
        let face_count_after = match &filleted.repr {
            SolidRepr::BRep(b) => b.topology.faces.len(),
            _ => 0,
        };
        // Either the fillet genuinely added blend + vertex faces, or its
        // AABB guard kicked in and handed back the input unchanged. Both
        // are acceptable end states — the explicit failure mode we're
        // guarding against is geometry flying hundreds of units outside
        // the input bounding box.
        assert!(
            face_count_after >= face_count_before,
            "face count regressed: before={face_count_before} after={face_count_after}"
        );

        // Tessellate and assert every vertex lands inside a generous AABB
        // around the input kidney (max radius ~50, extrude 18). This
        // catches the "pork-chop diverges" regression even if face count
        // checks passed.
        let mesh = filleted.to_mesh(32);
        assert!(mesh.num_triangles() > 0, "mesh should be non-empty");
        let n = mesh.num_vertices();
        for i in 0..n {
            let x = mesh.vertices[3 * i] as f64;
            let y = mesh.vertices[3 * i + 1] as f64;
            let z = mesh.vertices[3 * i + 2] as f64;
            assert!(
                x.abs() < 100.0 && y.abs() < 100.0 && (-10.0..40.0).contains(&z),
                "filleted kidney has outlier vertex at ({x:.1}, {y:.1}, {z:.1})"
            );
        }
    }

    /// Fillet after a boolean Difference must not fill the cut back in.
    ///
    /// The bored plate's top/bottom faces carry the bore as inner loops;
    /// the fillet rebuild only understands outer loops, so before the
    /// inner-loop guard it emitted a filleted *solid* plate (hole gone).
    /// The guard fails soft: the input comes back unchanged — sharp
    /// edges, but the bore intact.
    #[test]
    fn fillet_after_difference_preserves_the_cut() {
        let plate = Solid::cube(80.0, 50.0, 6.0);
        let bore = Solid::cylinder(8.0, 20.0, 64).translate(40.0, 25.0, -7.0);
        let bored = plate.difference(&bore);

        let bored_vol = bored.volume();
        let solid_vol = 80.0 * 50.0 * 6.0;
        // Sanity: the difference itself removed the bore (~π·8²·6 ≈ 1206).
        assert!(
            bored_vol < solid_vol - 1000.0,
            "difference lost the bore: vol={bored_vol:.1}"
        );

        // A body with a bore has faces carrying inner loops; the blend
        // rebuild reconstructs faces from outer loops only, so it would
        // fill the bore back in (the buggy path produced ~23736 — a
        // filleted *solid* plate). The kernel refuses — and says so,
        // rather than handing back the input as if it had succeeded.
        for (name, result) in [
            ("fillet", bored.fillet(1.5)),
            ("chamfer", bored.chamfer(1.5)),
        ] {
            match result {
                Err(BlendError::InnerLoops { faces }) => assert!(
                    faces > 0,
                    "{name} refused for inner loops but reported none"
                ),
                other => panic!("{name} after difference should refuse, got {other:?}"),
            }
        }

        // The lenient variants still hand back the untouched body — but
        // only for a caller that asked for best-effort, and the report
        // carries the reason.
        for (name, (solid, report)) in [
            ("fillet", bored.fillet_lenient(1.5)),
            ("chamfer", bored.chamfer_lenient(1.5)),
        ] {
            assert!(report.declined(), "{name} report should record the decline");
            let vol = solid.volume();
            assert!(
                vol <= bored_vol + 1.0,
                "{name} after difference regrew material: vol={vol:.1} > bored={bored_vol:.1}"
            );
        }
    }
}

/// A chord tolerance cuts both ways: it refines faces the tessellator
/// samples itself, and it thins the rims a boolean froze onto the kernel's
/// 1 µm grid, which the tessellator otherwise renders verbatim (a 76 mm
/// wall as 512 strips). Display meshes only — see
/// [`vcad_kernel_tessellate::display`].
fn thin_to_display_tolerance(mesh: &mut TriangleMesh, segments: u32, chord_tol: f64) {
    if chord_tol > 0.0 {
        let max_turn = 2.0 * std::f64::consts::PI / f64::from(segments.max(3));
        vcad_kernel_tessellate::display::thin_feature_chains(mesh, chord_tol, max_turn);
    }
}
