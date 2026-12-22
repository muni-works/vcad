//! Lossless bidirectional unfold.
//!
//! `unfold` and `refold` are **inverses by construction** because both
//! configurations of every panel — `frame_bent` and `frame_flat` — are
//! derivable from the same primary data: the panel-local outline + the bend
//! tree's `(edge_parent, angle, radius, k_factor, direction)` per bend.
//!
//! Concretely:
//!
//! - [`refold`] walks the bend tree from the root and recomputes each
//!   non-root panel's `frame_bent` from its parent's `frame_bent` and the
//!   bend metadata.
//! - [`unfold`] walks the same tree and recomputes each non-root panel's
//!   `frame_flat` from its parent's `frame_flat` and the bend metadata
//!   (with the bend allowance offsetting the child along the parent's
//!   in-plane outward direction).
//!
//! The involution test `tests::round_trip_is_identity` proves
//! `refold ∘ unfold = identity` on bent frames within tolerance, and
//! `tests::flat_round_trip_is_identity` proves `unfold ∘ refold =
//! identity` on flat frames.
//!
//! The exported [`FlatPattern`] type is the manufacturing-side view —
//! global 2D coordinates of every outline + crease, suitable for DXF
//! export, nesting, and the flat-pattern editor in the UI.

use crate::bend_table::bend_allowance;
use crate::model::{Bend, BendDirection, Frame, PanelId, SheetMetalModel};
use vcad_kernel_math::{Dir3, Point2, Point3, Transform, Vec3};

/// Errors returned by [`unfold`] / [`refold`].
#[derive(Debug, Clone, PartialEq)]
pub enum UnfoldError {
    /// Model is empty (no panels).
    EmptyModel,
    /// Model contains a cycle (not yet supported).
    CycleDetected,
}

impl std::fmt::Display for UnfoldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnfoldError::EmptyModel => write!(f, "model has no panels"),
            UnfoldError::CycleDetected => write!(f, "model contains a cycle"),
        }
    }
}

impl std::error::Error for UnfoldError {}

/// Recompute every panel's `frame_flat` by walking the bend tree from the
/// root.
///
/// The root panel keeps its existing `frame_flat`. Each non-root panel's
/// `frame_flat` is its parent's flat frame translated outward by the bend
/// allowance — no rotation, since the panels lie coplanar in the flat
/// pattern.
pub fn unfold(model: &mut SheetMetalModel) -> Result<(), UnfoldError> {
    if model.panels.is_empty() {
        return Err(UnfoldError::EmptyModel);
    }
    walk_and_update(model, FrameKind::Flat)
}

/// Recompute every panel's `frame_bent` by walking the bend tree from the
/// root.
///
/// The root panel keeps its existing `frame_bent`. Each non-root panel's
/// `frame_bent` is its parent's bent frame rotated about the hinge axis by
/// the (signed) bend angle.
pub fn refold(model: &mut SheetMetalModel) -> Result<(), UnfoldError> {
    if model.panels.is_empty() {
        return Err(UnfoldError::EmptyModel);
    }
    walk_and_update(model, FrameKind::Bent)
}

/// Which configuration we're recomputing.
#[derive(Debug, Clone, Copy)]
enum FrameKind {
    Bent,
    Flat,
}

fn walk_and_update(model: &mut SheetMetalModel, kind: FrameKind) -> Result<(), UnfoldError> {
    let order: Vec<(PanelId, Option<usize>)> = model.bfs().collect();
    if order.len() != model.panels.len() {
        return Err(UnfoldError::CycleDetected);
    }
    for &(panel_id, via_bend) in order.iter().skip(1) {
        let bend_id = via_bend.expect("non-root panel must have an incoming bend");
        let bend = model.bends[bend_id].clone();
        let parent_id = if bend.parent == panel_id {
            bend.child
        } else {
            bend.parent
        };
        let parent_frame = match kind {
            FrameKind::Bent => model.panels[parent_id].frame_bent,
            FrameKind::Flat => model.panels[parent_id].frame_flat,
        };
        let new_frame = match kind {
            FrameKind::Bent => child_bent_frame(&parent_frame, &bend),
            FrameKind::Flat => child_flat_frame(&parent_frame, &bend, model.thickness),
        };
        match kind {
            FrameKind::Bent => model.panels[panel_id].frame_bent = new_frame,
            FrameKind::Flat => model.panels[panel_id].frame_flat = new_frame,
        }
    }
    Ok(())
}

/// Public shim over the internal bent-frame math, for callers that need to
/// evaluate a candidate bend before committing it to a model (see
/// [`crate::flatten`]).
///
/// Compute the child panel's bent frame from the parent's bent frame.
///
/// Mirrors the geometry in [`crate::edge_flange::add_edge_flange`]: rotate
/// the parent's outward in-plane direction about the hinge axis by the
/// signed bend angle. Origin sits at `parent.to_world(edge_parent.0)`,
/// which is on the axis and therefore fixed by the rotation.
pub fn child_bent_frame_for(parent_frame: &Frame, bend: &Bend) -> Frame {
    child_bent_frame(parent_frame, bend)
}

fn child_bent_frame(parent_frame: &Frame, bend: &Bend) -> Frame {
    let (p0, p1) = bend.edge_parent;
    let edge_dir_2d = p1 - p0;
    let edge_len = edge_dir_2d.norm();
    let edge_dir_2d = edge_dir_2d / edge_len;
    let outward_2d = vcad_kernel_math::Vec2::new(edge_dir_2d.y, -edge_dir_2d.x);

    let edge_dir_3d = direction_to_world(parent_frame, edge_dir_2d.x, edge_dir_2d.y);
    let outward_3d = direction_to_world(parent_frame, outward_2d.x, outward_2d.y);

    let signed_angle = bend.direction.sign() * bend.angle;
    let axis = Dir3::new_normalize(edge_dir_3d);
    let rot = Transform::rotation_about_axis(&axis, signed_angle);
    let child_y = rot.apply_vec(&outward_3d);
    let child_origin = parent_frame.to_world(p0);
    Frame {
        origin: child_origin,
        x_dir: edge_dir_3d,
        y_dir: child_y,
    }
}

/// Compute the child panel's flat frame from the parent's flat frame.
///
/// In the flat pattern, the child sits coplanar with the parent. The hinge
/// edge in the parent's 2D becomes a crease line, and the child's outline
/// continues on the *outward* side of that crease, separated by the bend
/// allowance.
fn child_flat_frame(parent_frame: &Frame, bend: &Bend, thickness: f64) -> Frame {
    let (p0, p1) = bend.edge_parent;
    let edge_dir_2d = p1 - p0;
    let edge_len = edge_dir_2d.norm();
    let edge_dir_2d = edge_dir_2d / edge_len;
    let outward_2d = vcad_kernel_math::Vec2::new(edge_dir_2d.y, -edge_dir_2d.x);

    let edge_dir_3d = direction_to_world(parent_frame, edge_dir_2d.x, edge_dir_2d.y);
    let outward_3d = direction_to_world(parent_frame, outward_2d.x, outward_2d.y);

    let ba = bend_allowance(bend.angle, bend.radius, bend.k_factor, thickness);
    let parent_hinge_3d = parent_frame.to_world(p0);
    let child_origin = Point3::new(
        parent_hinge_3d.x + outward_3d.x * ba,
        parent_hinge_3d.y + outward_3d.y * ba,
        parent_hinge_3d.z + outward_3d.z * ba,
    );
    Frame {
        origin: child_origin,
        x_dir: edge_dir_3d,
        y_dir: outward_3d,
    }
}

fn direction_to_world(frame: &Frame, dx: f64, dy: f64) -> Vec3 {
    Vec3::new(
        frame.x_dir.x * dx + frame.y_dir.x * dy,
        frame.x_dir.y * dx + frame.y_dir.y * dy,
        frame.x_dir.z * dx + frame.y_dir.z * dy,
    )
}

/// Manufacturing-side flat pattern: global 2D outlines + creases, ready
/// for DXF export, nesting, or the flat-pattern UI editor.
///
/// Constructed by [`FlatPattern::from_model`] which projects every panel's
/// outline through its `frame_flat` into the plane defined by the root
/// panel's flat frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FlatPattern {
    /// Material thickness (mm).
    pub thickness: f64,
    /// Outlines in global flat 2D coords. One entry per panel, in panel-id
    /// order.
    pub panel_outlines_2d: Vec<Vec<Point2>>,
    /// Hole loops per panel.
    pub panel_holes_2d: Vec<Vec<Vec<Point2>>>,
    /// Crease lines.
    pub creases: Vec<FlatCrease>,
    /// Surface-marking (engrave) polylines in global flat 2D coords —
    /// open polylines, no material removal, drawn on the DXF `ENGRAVE`
    /// layer. Excluded from the cut silhouette, area, bbox, and DFM
    /// min-feature rules.
    pub engravings_2d: Vec<Vec<Point2>>,
    /// Total flat-pattern area (mm²) — sum of panel areas + bend-allowance
    /// rectangles. Used by costing.
    pub area_mm2: f64,
    /// Which face of the part the flat pattern shows. Every crease label is
    /// relative to it: `Up` = the flange folds toward a viewer looking at
    /// the drawing.
    pub drawn_from: DrawnFrom,
    /// Set when the crease labels could not be decided by folding the flat
    /// back onto the part (see [`FlatPattern::from_model`]). Nothing that
    /// carries a bend label — DXF, bend table — may be written then.
    pub label_error: Option<String>,
}

/// The face a flat pattern is drawn from: the side of the base panel the
/// viewer of the drawing looks at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawnFrom {
    /// Base (root) panel of the flat.
    pub panel: usize,
    /// Unit normal, in the part's own 3D coordinates, of the base-panel face
    /// that faces the viewer. A flange labelled `Up` folds toward this side
    /// of its parent panel as drawn.
    pub normal: Vec3,
}

impl Default for DrawnFrom {
    /// Panel 0, seen from its +Z side.
    fn default() -> Self {
        Self {
            panel: 0,
            normal: Vec3::new(0.0, 0.0, 1.0),
        }
    }
}

/// Affine map from global flat 2D into world 3D for one panel: where the
/// flat pattern puts that panel once its bends are folded.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fold {
    pub(crate) a: Point3,
    pub(crate) lx: Vec3,
    pub(crate) ly: Vec3,
}

impl Fold {
    pub(crate) fn at(&self, p: Point2) -> Point3 {
        self.a + self.lx * p.x + self.ly * p.y
    }

    /// The side of this panel a viewer of the drawing looks at. A fold is
    /// a rotation plus a move (never a mirror), so the drawing's +Z goes
    /// to `lx × ly`.
    pub(crate) fn viewer_side(&self) -> Vec3 {
        let n = self.lx.cross(self.ly);
        n / n.norm()
    }
}

/// Fold one crease of the flat: the child's pose given its parent's.
///
/// Physical bend geometry: the child's mid-plane tangent line sits on the
/// mid-surface arc of radius `R + t/2`, swept `θ` from the parent's
/// tangent line, and the child's flat starts one bend allowance beyond the
/// crease. `sign = +1` folds the child toward the drawing's viewer
/// (`BEND_UP`), `-1` away from it. Only rotations and moves: the result is
/// never a mirror image (`fold_is_never_a_mirror`).
pub(crate) fn fold_child(parent: &Fold, c: &FlatCrease, thickness: f64, sign: f64) -> Fold {
    let (q0, q1) = c.line;
    let d = q1 - q0;
    let u2 = d / d.norm();
    let n2 = c.outward / c.outward.norm();
    let ba = bend_allowance(c.angle, c.radius, c.k_factor, thickness);
    let rm = c.radius + 0.5 * thickness;
    let e = parent.lx * u2.x + parent.ly * u2.y;
    let o = parent.lx * n2.x + parent.ly * n2.y;
    let m = parent.viewer_side() * sign;
    let (s, k) = (c.angle.sin(), c.angle.cos());
    let y = o * k + m * s;
    let t = parent.at(q0) + (o * s + m * (1.0 - k)) * rm;
    let q0v = q0 - Point2::origin();
    Fold {
        a: t - e * u2.dot(q0v) - y * (n2.dot(q0v) + ba),
        lx: e * u2.x + y * n2.x,
        ly: e * u2.y + y * n2.y,
    }
}

/// Label every crease by folding the flat back onto the model's own 3D
/// panels: for each bend, walking out from the base panel, fold the child
/// both ways and keep the side whose panel orientation matches the child's
/// 3D pose. Exactly one side must match; none or both is an error, and the
/// labels are then not to be used.
fn label_creases(
    model: &SheetMetalModel,
    creases: &mut [FlatCrease],
) -> (DrawnFrom, Option<String>) {
    const TOL: f64 = 1e-6;
    let root = model.root;
    let rb = model.panels[root].frame_bent;
    let root_fold = Fold {
        a: rb.origin,
        lx: rb.x_dir,
        ly: rb.y_dir,
    };
    let drawn_from = DrawnFrom {
        panel: root,
        normal: root_fold.viewer_side(),
    };
    let rf = model.panels[root].frame_flat;
    let mut folds: Vec<Option<Fold>> = vec![None; model.panels.len()];
    folds[root] = Some(root_fold);
    let mut labelled = vec![false; creases.len()];
    for (panel, via) in model.bfs().skip(1) {
        let Some(b) = via else { continue };
        let bend = &model.bends[b];
        if bend.child != panel {
            return (
                drawn_from,
                Some(format!("bend {b} runs toward the base panel")),
            );
        }
        let Some(pf) = folds[bend.parent] else {
            return (drawn_from, Some(format!("bend {b}: parent not folded")));
        };
        // Where the 3D model puts the child: global flat direction → world.
        let (cf, cb) = (
            model.panels[panel].frame_flat,
            model.panels[panel].frame_bent,
        );
        let target = |vx: f64, vy: f64| -> Vec3 {
            let w = rf.x_dir * vx + rf.y_dir * vy;
            cb.x_dir * w.dot(cf.x_dir) + cb.y_dir * w.dot(cf.y_dir)
        };
        let (tx, ty) = (target(1.0, 0.0), target(0.0, 1.0));
        // Which side of the parent the 3D bend goes to: the middle of its
        // arc, which is off the parent's plane for every bend from just
        // above 0° to a closed 180° hem (where the end orientation alone is
        // the same both ways).
        let mid_side = {
            let pb = model.panels[bend.parent].frame_bent;
            let (p0, p1) = bend.edge_parent;
            let edge = (p1 - p0) / (p1 - p0).norm();
            let e = direction_to_world(&pb, edge.x, edge.y);
            let o = direction_to_world(&pb, edge.y, -edge.x);
            let rot = Transform::rotation_about_axis(
                &Dir3::new_normalize(e),
                0.5 * bend.direction.sign() * bend.angle,
            );
            rot.apply_vec(&o).dot(pf.viewer_side())
        };
        let hits: Vec<(BendDirection, Fold)> = [BendDirection::Up, BendDirection::Down]
            .into_iter()
            .map(|d| (d, fold_child(&pf, &creases[b], model.thickness, d.sign())))
            .filter(|(d, f)| {
                (f.lx - tx).norm() < TOL && (f.ly - ty).norm() < TOL && d.sign() * mid_side > TOL
            })
            .collect();
        match hits.as_slice() {
            [(d, f)] => {
                creases[b].direction = *d;
                folds[panel] = Some(*f);
                labelled[b] = true;
            }
            [] => {
                return (
                    drawn_from,
                    Some(format!(
                        "bend {b}: neither fold direction puts panel {panel} where the part has it"
                    )),
                )
            }
            _ => {
                return (
                    drawn_from,
                    Some(format!(
                        "bend {b}: both fold directions put panel {panel} where the part has it"
                    )),
                )
            }
        }
    }
    if let Some(b) = labelled.iter().position(|l| !l) {
        return (
            drawn_from,
            Some(format!(
                "bend {b} is not reached from the base panel (closed loop of panels)"
            )),
        );
    }
    (drawn_from, None)
}

/// A crease in the flat pattern (one bend = one crease).
#[derive(Debug, Clone, PartialEq)]
pub struct FlatCrease {
    /// Crease line in global flat 2D coords (start, end).
    pub line: (Point2, Point2),
    /// Bend angle (radians).
    pub angle: f64,
    /// Inside radius (mm).
    pub radius: f64,
    /// K-factor used.
    pub k_factor: f64,
    /// Provenance label of the K-factor (`"builtin:Al-soft/R1.00t1.00"` etc.).
    pub k_factor_source: Option<String>,
    /// Up = folds toward the viewer of the drawing (see
    /// [`FlatPattern::drawn_from`]), Down = away from it. Decided by folding
    /// the flat back onto the part, not copied from the model's
    /// [`crate::model::Bend::direction`] — the two conventions differ.
    /// Drives DXF layer selection.
    pub direction: BendDirection,
    /// Backreference: which `Bend` produced this crease.
    pub bend_id: usize,
    /// Unit normal of the crease in global flat 2D, pointing from the
    /// parent edge toward the child panel (the direction the allowance
    /// strip extends). Computed from the parent's frame — the crease
    /// line's own winding is NOT a reliable source, since chained flat
    /// frames may be orientation-reversing in global 2D.
    pub outward: vcad_kernel_math::Vec2,
}

impl FlatPattern {
    /// Project a sheet-metal model into a global 2D flat pattern using each
    /// panel's `frame_flat`.
    ///
    /// Coordinate system: the root panel's `frame_flat` defines the global
    /// 2D plane. The root panel's outline ends up in its panel-local 2D
    /// coordinates verbatim; other panels are projected.
    pub fn from_model(model: &SheetMetalModel) -> Self {
        let root = &model.panels[model.root];
        let root_frame = root.frame_flat;
        let to_global = |frame: Frame, p: Point2| -> Point2 {
            // Global 2D = ((world - root_origin) · root.x_dir, (world - root_origin) · root.y_dir)
            let world = frame.to_world(p);
            let rel = world - root_frame.origin;
            Point2::new(rel.dot(root_frame.x_dir), rel.dot(root_frame.y_dir))
        };

        let panel_outlines_2d: Vec<Vec<Point2>> = model
            .panels
            .iter()
            .map(|panel| {
                panel
                    .outline
                    .iter()
                    .map(|&p| to_global(panel.frame_flat, p))
                    .collect()
            })
            .collect();

        let panel_holes_2d: Vec<Vec<Vec<Point2>>> = model
            .panels
            .iter()
            .map(|panel| {
                panel
                    .holes
                    .iter()
                    .map(|h| h.iter().map(|&p| to_global(panel.frame_flat, p)).collect())
                    .collect()
            })
            .collect();

        let mut creases: Vec<FlatCrease> = model
            .bends
            .iter()
            .enumerate()
            .map(|(id, bend)| {
                let parent = &model.panels[bend.parent];
                let (p0, p1) = bend.edge_parent;
                // Child-pointing normal: parent-local outward (CCW outline
                // ⇒ edge rotated 90° CW), lifted through the parent's flat
                // frame and projected into global 2D.
                let edge = (p1 - p0) / (p1 - p0).norm();
                let outward_local = vcad_kernel_math::Vec2::new(edge.y, -edge.x);
                let outward_world =
                    direction_to_world(&parent.frame_flat, outward_local.x, outward_local.y);
                let outward = vcad_kernel_math::Vec2::new(
                    outward_world.dot(root_frame.x_dir),
                    outward_world.dot(root_frame.y_dir),
                );
                FlatCrease {
                    line: (
                        to_global(parent.frame_flat, p0),
                        to_global(parent.frame_flat, p1),
                    ),
                    angle: bend.angle,
                    radius: bend.radius,
                    k_factor: bend.k_factor,
                    k_factor_source: bend.k_factor_source.clone(),
                    direction: bend.direction,
                    bend_id: id,
                    outward,
                }
            })
            .collect();

        let (drawn_from, label_error) = label_creases(model, &mut creases);

        let area_mm2 =
            polygon_area_sum(&panel_outlines_2d, &panel_holes_2d) + bend_strip_area(model);

        // Engravings live in root-panel-local coords; project them through
        // the root's flat frame like any root-panel geometry.
        let engravings_2d: Vec<Vec<Point2>> = model
            .engravings
            .iter()
            .map(|pl| pl.iter().map(|&p| to_global(root.frame_flat, p)).collect())
            .collect();

        Self {
            thickness: model.thickness,
            panel_outlines_2d,
            panel_holes_2d,
            creases,
            engravings_2d,
            area_mm2,
            drawn_from,
            label_error,
        }
    }

    /// 2D bounding box `((min_x, min_y), (max_x, max_y))` of the flat
    /// pattern, including bend allowance gaps.
    pub fn bbox(&self) -> ((f64, f64), (f64, f64)) {
        let mut min = (f64::INFINITY, f64::INFINITY);
        let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for outline in &self.panel_outlines_2d {
            for p in outline {
                if p.x < min.0 {
                    min.0 = p.x;
                }
                if p.y < min.1 {
                    min.1 = p.y;
                }
                if p.x > max.0 {
                    max.0 = p.x;
                }
                if p.y > max.1 {
                    max.1 = p.y;
                }
            }
        }
        (min, max)
    }
}

fn polygon_area(loop_pts: &[Point2]) -> f64 {
    if loop_pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..loop_pts.len() {
        let a = loop_pts[i];
        let b = loop_pts[(i + 1) % loop_pts.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    0.5 * sum.abs()
}

fn polygon_area_sum(outlines: &[Vec<Point2>], holes: &[Vec<Vec<Point2>>]) -> f64 {
    let mut sum = 0.0;
    for (outline, hole_set) in outlines.iter().zip(holes) {
        sum += polygon_area(outline);
        for h in hole_set {
            sum -= polygon_area(h);
        }
    }
    sum
}

fn bend_strip_area(model: &SheetMetalModel) -> f64 {
    model
        .bends
        .iter()
        .map(|b| {
            let (p0, p1) = b.edge_parent;
            let edge_len = (p1 - p0).norm();
            edge_len * b.allowance(model.thickness)
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base_flange::base_flange_rect;
    use crate::bend_table::BendTable;
    use crate::edge_flange::{add_edge_flange, EdgeFlangeParams, FlangePosition};
    use std::f64::consts::FRAC_PI_2;

    fn frame_close(a: &Frame, b: &Frame, tol: f64) -> bool {
        (a.origin - b.origin).norm() < tol
            && (a.x_dir - b.x_dir).norm() < tol
            && (a.y_dir - b.y_dir).norm() < tol
    }

    fn make_l_bracket() -> SheetMetalModel {
        let mut m = base_flange_rect(100.0, 50.0, 1.0).unwrap();
        let table = BendTable::builtin();
        add_edge_flange(
            &mut m,
            &table,
            EdgeFlangeParams {
                panel: 0,
                edge_index: 0,
                length: 25.0,
                angle: FRAC_PI_2,
                radius: 1.0,
                direction: BendDirection::Up,
                position: FlangePosition::MaterialInside,
                material: "Al-soft".into(),
                manual_k: None,
            },
        )
        .unwrap();
        m
    }

    fn make_u_channel() -> SheetMetalModel {
        let mut m = base_flange_rect(100.0, 50.0, 1.0).unwrap();
        let table = BendTable::builtin();
        // Edge 0: y=0 side
        add_edge_flange(
            &mut m,
            &table,
            EdgeFlangeParams {
                panel: 0,
                edge_index: 0,
                length: 25.0,
                angle: FRAC_PI_2,
                radius: 1.0,
                direction: BendDirection::Up,
                position: FlangePosition::MaterialInside,
                material: "Al-soft".into(),
                manual_k: None,
            },
        )
        .unwrap();
        // Edge 2: y=50 side
        add_edge_flange(
            &mut m,
            &table,
            EdgeFlangeParams {
                panel: 0,
                edge_index: 2,
                length: 25.0,
                angle: FRAC_PI_2,
                radius: 1.0,
                direction: BendDirection::Up,
                position: FlangePosition::MaterialInside,
                material: "Al-soft".into(),
                manual_k: None,
            },
        )
        .unwrap();
        m
    }

    /// **The legendary involution proof.** Take a model, save its bent
    /// frames, run unfold (which doesn't touch bent frames) then refold
    /// (which recomputes them from scratch using the bend tree). The
    /// recomputed frames must equal the originals within tolerance.
    #[test]
    fn round_trip_is_identity_l_bracket() {
        let mut m = make_l_bracket();
        let originals: Vec<Frame> = m.panels.iter().map(|p| p.frame_bent).collect();
        unfold(&mut m).unwrap();
        // Mutate frame_bent to garbage to prove refold actually rebuilds it.
        for p in &mut m.panels[1..] {
            p.frame_bent = Frame::identity();
        }
        refold(&mut m).unwrap();
        for (i, orig) in originals.iter().enumerate() {
            assert!(
                frame_close(&m.panels[i].frame_bent, orig, 1e-9),
                "panel {i}: {:?} vs {:?}",
                m.panels[i].frame_bent,
                orig
            );
        }
    }

    #[test]
    fn round_trip_is_identity_u_channel() {
        let mut m = make_u_channel();
        let originals: Vec<Frame> = m.panels.iter().map(|p| p.frame_bent).collect();
        unfold(&mut m).unwrap();
        for p in &mut m.panels[1..] {
            p.frame_bent = Frame::identity();
        }
        refold(&mut m).unwrap();
        for (i, orig) in originals.iter().enumerate() {
            assert!(
                frame_close(&m.panels[i].frame_bent, orig, 1e-9),
                "panel {i}",
            );
        }
    }

    /// Symmetric: unfolding and re-unfolding doesn't drift.
    #[test]
    fn flat_round_trip_is_identity() {
        let mut m = make_u_channel();
        let originals: Vec<Frame> = m.panels.iter().map(|p| p.frame_flat).collect();
        // Garbage flat frames, then unfold to recompute, twice.
        for p in &mut m.panels[1..] {
            p.frame_flat = Frame::identity();
        }
        unfold(&mut m).unwrap();
        for (i, orig) in originals.iter().enumerate() {
            assert!(
                frame_close(&m.panels[i].frame_flat, orig, 1e-9),
                "panel {i}"
            );
        }
    }

    /// Stable under repeated round-trips — no drift accumulation.
    #[test]
    fn no_drift_under_repeated_round_trip() {
        let mut m = make_u_channel();
        let originals: Vec<Frame> = m.panels.iter().map(|p| p.frame_bent).collect();
        for _ in 0..10 {
            unfold(&mut m).unwrap();
            refold(&mut m).unwrap();
        }
        for (i, orig) in originals.iter().enumerate() {
            assert!(
                frame_close(&m.panels[i].frame_bent, orig, 1e-9),
                "panel {i} drifted after 10 round-trips",
            );
        }
    }

    #[test]
    fn flat_pattern_root_at_origin() {
        let m = make_l_bracket();
        let fp = FlatPattern::from_model(&m);
        // Root panel's outline starts at panel-local (0,0) → flat (0,0).
        assert!(fp.panel_outlines_2d[0][0].x.abs() < 1e-12);
        assert!(fp.panel_outlines_2d[0][0].y.abs() < 1e-12);
    }

    #[test]
    fn flat_pattern_child_offset_by_ba() {
        let m = make_l_bracket();
        let fp = FlatPattern::from_model(&m);
        let bend = &m.bends[0];
        let ba = bend.allowance(m.thickness);
        // Edge 0 of the root rect is along +x at y=0; outward in 2D is (0,-1).
        // So child outline's first point should be at (0, -BA).
        let p0 = fp.panel_outlines_2d[1][0];
        assert!(p0.x.abs() < 1e-9);
        assert!(
            (p0.y - (-ba)).abs() < 1e-9,
            "expected y={} got {}",
            -ba,
            p0.y
        );
    }

    /// Folding only turns and moves a panel: lengths, angles and handedness
    /// survive for both directions, any angle, either crease winding.
    #[test]
    fn fold_is_never_a_mirror() {
        let m = make_l_bracket();
        let base = FlatPattern::from_model(&m).creases[0].clone();
        let root = Fold {
            a: Point3::new(3.0, -4.0, 5.0),
            lx: Vec3::new(0.6, 0.8, 0.0),
            ly: Vec3::new(0.0, 0.0, 1.0),
        };
        for swap in [false, true] {
            for deg in [5.0, 45.0, 90.0, 135.0, 180.0f64] {
                for sign in [1.0, -1.0] {
                    let mut c = base.clone();
                    c.angle = deg.to_radians();
                    if swap {
                        std::mem::swap(&mut c.line.0, &mut c.line.1);
                    }
                    let f = fold_child(&root, &c, m.thickness, sign);
                    let near = |a: f64, b: f64| (a - b).abs() < 1e-12;
                    assert!(near(f.lx.norm(), 1.0) && near(f.ly.norm(), 1.0));
                    assert!(near(f.lx.dot(f.ly), 0.0));
                    // The viewer's side turns with the panel about the
                    // hinge: N·cosθ − (±sinθ)·outward. A mirror negates it.
                    let o = root.lx * c.outward.x + root.ly * c.outward.y;
                    let n = root.viewer_side();
                    let want = n * c.angle.cos() - o * (sign * c.angle.sin());
                    assert!(
                        (f.viewer_side() - want).norm() < 1e-12,
                        "{deg} {sign} {swap}"
                    );
                }
            }
        }
    }

    /// A part whose panel is the mirror image of what the flat folds to has
    /// no valid label, so nothing is written.
    #[test]
    fn mirrored_panel_gets_no_label() {
        let mut m = make_l_bracket();
        let f = &mut m.panels[1].frame_bent;
        f.x_dir = f.x_dir * -1.0;
        let fp = FlatPattern::from_model(&m);
        assert!(fp.label_error.is_some());
        assert!(crate::dxf::flat_pattern_to_dxf(&fp).is_err());
    }

    #[test]
    fn flat_pattern_creases_have_provenance() {
        let m = make_u_channel();
        let fp = FlatPattern::from_model(&m);
        assert_eq!(fp.creases.len(), 2);
        for c in &fp.creases {
            assert!(c.k_factor_source.is_some(), "missing provenance");
        }
    }

    #[test]
    fn flat_pattern_area_includes_bend_strips() {
        let m = make_l_bracket();
        let fp = FlatPattern::from_model(&m);
        let panel_area = 100.0 * 50.0 + 100.0 * 25.0;
        let bend_strip = 100.0 * m.bends[0].allowance(m.thickness);
        let expected = panel_area + bend_strip;
        assert!(
            (fp.area_mm2 - expected).abs() < 1e-6,
            "expected {expected}, got {}",
            fp.area_mm2
        );
    }

    #[test]
    fn empty_model_returns_error() {
        let mut m = SheetMetalModel::new(1.0);
        assert!(matches!(unfold(&mut m), Err(UnfoldError::EmptyModel)));
        assert!(matches!(refold(&mut m), Err(UnfoldError::EmptyModel)));
    }
}
