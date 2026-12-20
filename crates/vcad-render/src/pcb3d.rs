//! Populated-PCB expansion for the 3D (photoreal) scene.
//!
//! A `PcbBoard` root evaluates to one merged, single-material solid — right
//! for STEP and clearance work, but slow to union (one boolean per footprint)
//! and a featureless slab to a path tracer. Here any `PcbBoard` root — bare or
//! wrapped in `Translate`/`Rotate`/`Scale` nodes — is intercepted before BRep
//! evaluation and expanded into the layered preview meshes from
//! [`vcad_eval::pcb_preview`] (laminate, copper under the mask, ENIG pads,
//! silkscreen, real component bodies), each as its own mesh-backed
//! [`SceneSolid`] with a PBR [`MaterialDef`]. They share the scene with every
//! mechanical part, so a populated board and its enclosure render together.
//!
//! The path tracer has no alpha blending, so the translucent soldermask shell
//! is not traced; its tint is folded into the laminate and masked-copper
//! materials instead (the same greens the shell produces over each).

use vcad_eval::pcb_preview::{pcb_preview_meshes, PcbPreviewMesh};
use vcad_ir::ecad::Pcb;
use vcad_ir::{CsgOp, Document, MaterialDef, NodeId};
use vcad_kernel::vcad_kernel_math::Transform;
use vcad_kernel::vcad_kernel_tessellate::TriangleMesh;
use vcad_kernel::Solid;

use crate::SceneSolid;

/// Laminate under a green mask (linear RGB): deep PCB emerald over FR4 weave.
const MASK_OVER_LAMINATE: [f64; 3] = [0.005, 0.055, 0.018];
/// Raw copper seen through the mask: lighter emerald routing contrast.
const MASK_OVER_COPPER: [f64; 3] = [0.018, 0.125, 0.038];

/// Walk a root node through any chain of `Translate`/`Rotate`/`Scale` ops;
/// if it terminates at a [`CsgOp::PcbBoard`], return the board and the
/// composed world transform (matching `vcad_eval::evaluate`'s transform order).
pub(crate) fn extract_pcb_chain(doc: &Document, root: NodeId) -> Option<(&Pcb, Transform)> {
    let mut composed = Transform::identity();
    let mut id = root;
    let mut hops = 0usize;
    loop {
        if hops > 128 {
            return None;
        }
        hops += 1;
        let node = doc.nodes.get(&id)?;
        match &node.op {
            CsgOp::PcbBoard { board } => return Some((board.as_ref(), composed)),
            CsgOp::Translate { child, offset } => {
                composed = composed.then(&Transform::translation(offset.x, offset.y, offset.z));
                id = *child;
            }
            CsgOp::Rotate { child, angles } => {
                let rx = Transform::rotation_x(angles.x.to_radians());
                let ry = Transform::rotation_y(angles.y.to_radians());
                let rz = Transform::rotation_z(angles.z.to_radians());
                composed = composed.then(&rx.then(&ry).then(&rz));
                id = *child;
            }
            CsgOp::Scale { child, factor } => {
                composed = composed.then(&Transform::scale(factor.x, factor.y, factor.z));
                id = *child;
            }
            _ => return None,
        }
    }
}

/// Expand `pcb` into one [`SceneSolid`] per preview mesh, placed by `transform`.
/// `id` and `name` are the root's, so `--focus` and part ids keep working;
/// each mesh's role is appended to its display name.
pub(crate) fn pcb_scene_solids(
    pcb: &Pcb,
    id: &str,
    name: Option<&str>,
    transform: &Transform,
) -> Vec<SceneSolid> {
    let is_identity = *transform == Transform::identity();
    pcb_preview_meshes(pcb)
        .into_iter()
        .filter(|m| m.role != "mask" && !m.indices.is_empty())
        .map(|m| {
            let material = material_for(&m);
            let role = m.role.clone();
            let raw = Solid::from_mesh(TriangleMesh {
                vertices: m.positions,
                indices: m.indices,
                normals: m.normals,
                face_kinds: Vec::new(),
                face_ids: Vec::new(),
            });
            let solid = if is_identity {
                raw
            } else {
                raw.apply_transform(transform)
            };
            SceneSolid {
                tint: Some(material.color),
                material: Some(material),
                labels: name.map(str::to_owned).into_iter().collect(),
                name: Some(match name {
                    Some(n) => format!("{n}:{role}"),
                    None => role,
                }),
                id: id.to_owned(),
                solid,
            }
        })
        .collect()
}

fn material_for(m: &PcbPreviewMesh) -> MaterialDef {
    let (color, roughness, clearcoat, clearcoat_roughness) = match m.role.as_str() {
        "laminate" => (MASK_OVER_LAMINATE, 0.34, Some(0.18), Some(0.28)),
        "copper_masked" => (MASK_OVER_COPPER, 0.28, Some(0.22), Some(0.24)),
        _ => (
            m.color.map(f64::from),
            f64::from(m.roughness),
            (m.clearcoat > 0.0).then(|| f64::from(m.clearcoat)),
            (m.clearcoat > 0.0).then(|| f64::from(m.clearcoat_roughness)),
        ),
    };
    let lit = m.emissive.iter().any(|&e| e > 0.0);
    MaterialDef {
        name: format!("pcb_{}", m.role),
        color,
        metallic: f64::from(m.metalness),
        roughness,
        clearcoat,
        clearcoat_roughness,
        emissive: lit.then(|| m.emissive.map(f64::from)),
        emissive_strength: lit.then_some(1.0),
        ..MaterialDef::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::ecad::*;
    use vcad_ir::{Node, SceneEntry, Vec2, Vec3};

    fn minimal_pcb() -> Pcb {
        Pcb {
            outline: BoardOutline {
                vertices: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(20.0, 0.0),
                    Vec2::new(20.0, 10.0),
                    Vec2::new(0.0, 10.0),
                ],
                cutouts: vec![],
                thickness: 1.6,
            },
            stackup: LayerStackup {
                layers: vec![
                    StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: PcbLayer::FCu,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: Some(1.5),
                        dielectric_er: Some(4.5),
                        material: Some("FR4".into()),
                    },
                    StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: PcbLayer::BCu,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: None,
                        dielectric_er: None,
                        material: None,
                    },
                ],
            },
            nets: vec![],
            rules: DesignRules {
                allow_stacked_microvias: false,
                inferred_floors: Vec::new(),
                rule_areas: Vec::new(),
                min_microvia_drill: 0.1,
                min_microvia_diameter: 0.2,
                default_rules: NetClassRules {
                    neck_width: None,
                    neck_length: None,
                    name: "Default".into(),
                    trace_width: 0.25,
                    clearance: 0.2,
                    via_diameter: 0.8,
                    via_drill: 0.4,
                    diff_pair_gap: None,
                    diff_pair_width: None,
                    target_impedance: None,
                    target_diff_impedance: None,
                },
                class_rules: vec![],
                net_class_assignments: Default::default(),
                edge_clearance: 0.5,
                hole_to_hole: 0.5,
                min_annular_ring: 0.15,
                min_drill: 0.2,
            },
            footprints: vec![],
            traces: vec![],
            trace_arcs: vec![],
            vias: vec![],
            zones: vec![],
            keepouts: vec![],
            net_ties: vec![],
        }
    }

    #[test]
    fn extract_pcb_chain_walks_transforms_and_places_meshes() {
        let mut doc = Document::new();
        doc.nodes.insert(
            1,
            Node {
                id: 1,
                name: Some("pcb_raw".into()),
                op: CsgOp::PcbBoard {
                    board: Box::new(minimal_pcb()),
                },
            },
        );
        doc.nodes.insert(
            2,
            Node {
                id: 2,
                name: Some("pcb_placed".into()),
                op: CsgOp::Translate {
                    child: 1,
                    offset: Vec3::new(10.0, 20.0, 30.0),
                },
            },
        );
        doc.roots.push(SceneEntry {
            root: 2,
            material: "default".into(),
            visible: None,
        });

        let (board, xf) = extract_pcb_chain(&doc, 2).expect("should unwrap Translate -> PcbBoard");
        let solids = pcb_scene_solids(board, "2", Some("pcb_placed"), &xf);
        assert!(!solids.is_empty());
        // Board z was centered at 0, translated by +30 -> every vertex z should be near 30.
        for s in &solids {
            let mesh = s.solid.to_mesh(16);
            for v in mesh.vertices.chunks_exact(3) {
                assert!(
                    (v[2] - 30.0).abs() < 2.0,
                    "expected translated z near 30, got {}",
                    v[2]
                );
            }
        }
    }

    #[test]
    fn combined_mechanical_and_transformed_pcb_evaluate_together() {
        let mut doc = Document::new();
        doc.nodes.insert(
            1,
            Node {
                id: 1,
                name: Some("enclosure_tray".into()),
                op: CsgOp::Cube {
                    size: Vec3::new(30.0, 20.0, 3.0),
                },
            },
        );
        doc.nodes.insert(
            2,
            Node {
                id: 2,
                name: Some("pcb_raw".into()),
                op: CsgOp::PcbBoard {
                    board: Box::new(minimal_pcb()),
                },
            },
        );
        doc.nodes.insert(
            3,
            Node {
                id: 3,
                name: Some("pcb_mounted".into()),
                op: CsgOp::Translate {
                    child: 2,
                    offset: Vec3::new(5.0, 5.0, 6.0),
                },
            },
        );
        doc.roots.push(SceneEntry {
            root: 1,
            material: "aluminum".into(),
            visible: None,
        });
        doc.roots.push(SceneEntry {
            root: 3,
            material: "default".into(),
            visible: None,
        });

        let json = doc.to_json().expect("serialize document");
        let eval =
            crate::evaluate_vcad_document_inner(&json, false, false).expect("evaluate combined");
        assert!(
            eval.statics
                .iter()
                .any(|s| s.name.as_deref() == Some("enclosure_tray")),
            "mechanical solid must survive PCB interception"
        );
        assert!(
            eval.statics
                .iter()
                .any(|s| s.material.as_ref().map(|m| m.name.as_str()) == Some("pcb_laminate")),
            "transformed PcbBoard must expand into layered PCB solids"
        );
    }
}
