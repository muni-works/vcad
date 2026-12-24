//! A bent part's flat pattern with everything a shop needs beside it: the DXF,
//! the bend table and the measures to check the cut and the bent part by.
//!
//! Both ways in end in the same gate: the finished DXF is folded back up and
//! compared with the part ([`vcad_kernel_sheet::fold_check`]), and there is no
//! result when it doesn't give the part.

pub use crate::sheet_json::edge_hole_text;
use crate::sheet_json::{checked_dxf, checked_dxf_of_model, folded_triangles, FoldCheckDto};
use crate::Solid;
use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_sheet::{
    bend_table::BendTable, dxf_facts, flatten_solid, BendRow, DrawingPose, DrawnCountersink,
    DxfFacts, EdgeHole, FlatPattern, FlattenOptions, MeshView, SheetMetalModel, FOLD_CHECK_TOL_MM,
};

/// Facets per turn a solid is meshed with before it is unfolded.
const SEGMENTS: u32 = 96;

/// One row of the bend table.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportBend {
    /// How far the sheet is bent from flat (radians).
    pub angle: f64,
    /// Inside radius (mm).
    pub radius: f64,
    /// Where the radius comes from.
    pub radius_source: String,
    /// Which of the model's bends this is.
    pub id: usize,
    /// K-factor.
    pub k_factor: f64,
    /// Where the K-factor comes from (`manual`, `builtin:<row>`, …).
    pub k_factor_source: String,
    /// `angle · (radius + K · thickness)` (mm).
    pub allowance: f64,
}

/// A checked flat pattern.
#[derive(Debug, Clone)]
pub struct SheetExport {
    /// The DXF.
    pub dxf: String,
    /// Thickness of the sheet (mm).
    pub thickness: f64,
    /// Material key, as the part names it.
    pub material: String,
    /// Bend table, in the order of the DXF's bend lines.
    pub bends: Vec<ExportBend>,
    /// Which way the face faces that the drawing shows, in the part's
    /// coordinates.
    pub seen_from: [f64; 3],
    /// Measured in the DXF.
    pub facts: DxfFacts,
    /// Largest distance between the folded DXF and the part (mm).
    pub fold_off: f64,
    /// Accepted up to here (mm).
    pub fold_limit: f64,
    /// Outside size of the folded part along its own X, Y and Z (mm).
    pub folded_size: [f64; 3],
    /// Name of the shop the part names and how near to a bend it allows a hole
    /// (mm).
    pub shop_hole_limit: Option<(String, f64)>,
    /// Holes and grooves in the sheet's edge. They are not in the DXF.
    pub edge_holes: Vec<EdgeHole>,
    /// Countersinks. The DXF has their through holes as cuts and their large
    /// diameters on layers of their own.
    pub countersinks: Vec<DrawnCountersink>,
    /// What was noticed while reading a solid.
    pub warnings: Vec<String>,
}

fn size(part: &[[Point3; 3]]) -> [f64; 3] {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in part.iter().flatten() {
        for (axis, x) in [p.x, p.y, p.z].into_iter().enumerate() {
            lo[axis] = lo[axis].min(x);
            hi[axis] = hi[axis].max(x);
        }
    }
    [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
}

fn finish(
    dxf: String,
    check: FoldCheckDto,
    flat: &FlatPattern,
    model: &SheetMetalModel,
    part: &[[Point3; 3]],
) -> Result<SheetExport, String> {
    let rows: Vec<BendRow> = flat
        .creases
        .iter()
        .map(|c| BendRow {
            angle: c.angle,
            radius: c.radius,
            k_factor: c.k_factor,
        })
        .collect();
    let normal = flat.drawn_from.normal;
    Ok(SheetExport {
        facts: dxf_facts(&dxf, &rows, flat.thickness)?,
        dxf,
        thickness: flat.thickness,
        material: model.material.clone(),
        bends: flat
            .creases
            .iter()
            .map(|c| ExportBend {
                angle: c.angle,
                radius: c.radius,
                radius_source: "measured on the solid".into(),
                id: c.bend_id,
                k_factor: c.k_factor,
                k_factor_source: c.k_factor_source.clone().unwrap_or("unknown".into()),
                allowance: c.angle * (c.radius + c.k_factor * flat.thickness),
            })
            .collect(),
        seen_from: [normal.x + 0.0, normal.y + 0.0, normal.z + 0.0],
        fold_off: check.max_off_mm,
        fold_limit: FOLD_CHECK_TOL_MM,
        folded_size: size(part),
        shop_hole_limit: None,
        edge_holes: check.edge_holes,
        countersinks: check.countersinks,
        warnings: Vec::new(),
    })
}

/// Flat pattern of a part drawn as sheet metal. `side` is for plates without
/// bends, see [`SheetMetalModel::draw_plate_from`].
pub fn export_sheet_model(
    mut model: SheetMetalModel,
    side: Option<Vec3>,
) -> Result<SheetExport, String> {
    vcad_kernel_sheet::unfold(&mut model).map_err(|e| format!("unfold: {e:?}"))?;
    if side.is_some() {
        model.draw_plate_from(side)?;
    }
    let flat = FlatPattern::from_model(&model);
    let (dxf, check) = checked_dxf_of_model(&model, &flat)?;
    let part = folded_triangles(&model)?;
    finish(dxf, check, &flat, &model, &part)
}

/// Flat pattern of an ordinary solid. `k_factor` holds for every bend; without
/// it the built-in table is used, and the rows say so. `side` is for plates
/// without bends.
pub fn export_sheet_solid(
    solid: &Solid,
    material: &str,
    k_factor: Option<f64>,
    side: Option<Vec3>,
) -> Result<SheetExport, String> {
    let mesh = solid.to_mesh(SEGMENTS);
    let positions: Vec<f64> = mesh.vertices.iter().map(|&x| x.into()).collect();
    let options = FlattenOptions {
        material: material.into(),
        manual_k: k_factor,
        draw_from: side,
        ..Default::default()
    };
    let view = MeshView {
        positions: &positions,
        indices: &mesh.indices,
    };
    let sheet = flatten_solid(view, &BendTable::builtin(), &options).map_err(|e| e.to_string())?;
    let flat = FlatPattern::from_model(&sheet.model);
    let corner = |i: u32| {
        let p = &positions[3 * i as usize..][..3];
        Point3::new(p[0], p[1], p[2])
    };
    let part: Vec<[Point3; 3]> = mesh
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| t.map(corner))
        .collect();
    let root = &sheet.model.panels[sheet.model.root].frame_flat;
    let pose = DrawingPose {
        origin: root.origin,
        x: root.x_dir,
        y: root.y_dir,
    };
    let (dxf, check) = checked_dxf(&flat, pose, &part, Some(&sheet.countersinks))?;
    let mut out = finish(dxf, check, &flat, &sheet.model, &part)?;
    out.warnings = sheet.warnings;
    Ok(out)
}
