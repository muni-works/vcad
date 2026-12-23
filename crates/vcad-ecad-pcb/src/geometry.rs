//! PCB geometry utilities.
//!
//! Layer Z offsets, pad dimensions, coordinate conversion, and related helpers.

use vcad_ir::ecad::{PadShape, PcbLayer};
use vcad_ir::Vec2;

// ============================================================================
// Layer Z offsets
// ============================================================================

/// Base Z offset for each layer (normalized, not physical mm).
fn layer_z_base(layer: PcbLayer) -> f64 {
    match layer {
        PcbLayer::FCu => 0.8,
        PcbLayer::In1Cu => 0.6,
        PcbLayer::In2Cu => 0.4,
        PcbLayer::In3Cu => 0.2,
        PcbLayer::In4Cu => 0.0,
        PcbLayer::In5Cu => -0.2,
        PcbLayer::In6Cu => -0.4,
        PcbLayer::In7Cu => -0.53,
        PcbLayer::In8Cu => -0.66,
        PcbLayer::BCu => -0.8,
        PcbLayer::FSilkS => 0.9,
        PcbLayer::BSilkS => -0.9,
        PcbLayer::FMask => 0.85,
        PcbLayer::BMask => -0.85,
        PcbLayer::EdgeCuts => 0.0,
        PcbLayer::FCrtYd => 0.95,
        PcbLayer::BCrtYd => -0.95,
        PcbLayer::FFab => 0.92,
        PcbLayer::BFab => -0.92,
        // In9..In30: spread evenly between In8 (-0.66) and BCu (-0.8) so
        // every copper layer keeps a distinct, ordered Z.
        l => match l.inner_index() {
            Some(n) if n > 8 => -0.66 - 0.14 * (n - 8) as f64 / 23.0,
            _ => 0.0,
        },
    }
}

/// Z offset for a layer in kernel Z-up space.
pub fn layer_z_offset(layer: PcbLayer, explosion: f64) -> f64 {
    let base = layer_z_base(layer);
    base * (1.0 + explosion * 4.0)
}

/// Z position in kernel space (board surface + layer offset).
pub fn layer_z(layer: PcbLayer, board_thickness: f64, explosion: f64) -> f64 {
    board_thickness / 2.0 + layer_z_offset(layer, explosion)
}

// ============================================================================
// Pad geometry
// ============================================================================

/// Pad dimensions `(width, height)` for scaling a unit geometry.
pub fn pad_dimensions(shape: &PadShape) -> (f64, f64) {
    match shape {
        PadShape::Circle { diameter } => (*diameter, *diameter),
        PadShape::Rect { width, height }
        | PadShape::Oval { width, height }
        | PadShape::RoundRect { width, height, .. } => (*width, *height),
        PadShape::Custom { .. } => (2.0, 2.0),
    }
}

/// Pad radius (half the max dimension) for hit testing.
pub fn pad_radius(shape: &PadShape) -> f64 {
    match shape {
        PadShape::Circle { diameter } => diameter / 2.0,
        PadShape::Rect { width, height }
        | PadShape::Oval { width, height }
        | PadShape::RoundRect { width, height, .. } => width.max(*height) / 2.0,
        PadShape::Custom { .. } => 1.0,
    }
}

/// Absolute board-frame center of a pad: the footprint origin plus the pad's
/// local offset rotated by the footprint rotation (degrees, CCW).
///
/// This is the canonical pad placement transform — the same one the Gerber /
/// Excellon writers and the TypeScript `get_pad_positions` MCP tool apply:
/// `world = fp + R(θ)·pad`. Every consumer that positions pad copper must go
/// through it; adding `fp.position + pad.position` without the rotation
/// misplaces every pad on a rotated footprint.
pub fn pad_world_position(fp: &vcad_ir::ecad::Footprint, pad: &vcad_ir::ecad::Pad) -> Vec2 {
    let (sin_r, cos_r) = fp.rotation.to_radians().sin_cos();
    Vec2::new(
        fp.position.x + pad.position.x * cos_r - pad.position.y * sin_r,
        fp.position.y + pad.position.x * sin_r + pad.position.y * cos_r,
    )
}

/// A pad's drilled hole on the board: a tool of `radius` run from `a` to `b`.
/// Both ends are the same point for a round hole.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PadHole {
    /// The middle of the hole.
    pub center: Vec2,
    /// Where the tool starts.
    pub a: Vec2,
    /// Where the tool ends.
    pub b: Vec2,
    /// Half the narrow side.
    pub radius: f64,
}

impl PadHole {
    /// A round hole.
    pub fn round(center: Vec2, radius: f64) -> Self {
        PadHole {
            center,
            a: center,
            b: center,
            radius,
        }
    }

    /// The hole of a pad as it lies on the board, `None` for a pad without one.
    pub fn of(fp: &vcad_ir::ecad::Footprint, pad: &vcad_ir::ecad::Pad) -> Option<Self> {
        let (w, h) = hole_sides(pad.drill.as_ref()?);
        let center = pad_world_position(fp, pad);
        let radius = w.min(h) / 2.0;
        if w == h {
            return Some(Self::round(center, radius));
        }
        let half = (w - h).abs() / 2.0;
        let (sin, cos) = (fp.rotation + pad.rotation).to_radians().sin_cos();
        let (dx, dy) = if w > h {
            (half * cos, half * sin)
        } else {
            (-half * sin, half * cos)
        };
        Some(PadHole {
            center,
            a: Vec2::new(center.x - dx, center.y - dy),
            b: Vec2::new(center.x + dx, center.y + dy),
            radius,
        })
    }

    /// Radius of the circle around `center` that holds the whole hole.
    pub fn reach(&self) -> f64 {
        crate::spatial::vec_dist(self.center, self.b) + self.radius
    }

    /// Material left between two holes, below zero when they overlap.
    pub fn gap(&self, other: &PadHole) -> f64 {
        let between = if self.a == self.b && other.a == other.b {
            crate::spatial::vec_dist(self.a, other.a)
        } else {
            crate::spatial::segment_segment_distance(self.a, self.b, other.a, other.b)
        };
        between - self.radius - other.radius
    }
}

/// The two sides of a pad's hole along the pad's own x and y. One size on an
/// oval hole means a round one, as in KiCad.
pub(crate) fn hole_sides(drill: &vcad_ir::ecad::DrillSpec) -> (f64, f64) {
    match drill.oval_height {
        Some(h) if drill.oval => (drill.diameter, h),
        _ => (drill.diameter, drill.diameter),
    }
}

/// The narrowest copper left around a pad's hole, below zero when the hole
/// breaks out of the pad. Pad and hole share their middle and turn together, so
/// the sides are compared pairwise. That holds for round ends too.
pub(crate) fn pad_ring(pad: &vcad_ir::ecad::Pad, drill: &vcad_ir::ecad::DrillSpec) -> f64 {
    let (hole_w, hole_h) = hole_sides(drill);
    let (w, h) = match &pad.shape {
        PadShape::Circle { diameter } => (*diameter, *diameter),
        PadShape::Rect { width, height }
        | PadShape::Oval { width, height }
        | PadShape::RoundRect { width, height, .. } => (*width, *height),
        PadShape::Custom { vertices } => {
            let radius = hole_w.min(hole_h) / 2.0;
            let end = Vec2::new(hole_w / 2.0 - radius, hole_h / 2.0 - radius);
            let start = Vec2::new(-end.x, -end.y);
            if !crate::spatial::point_in_polygon(Vec2::new(0.0, 0.0), vertices) {
                return -radius;
            }
            return (0..vertices.len())
                .map(|i| {
                    let next = vertices[(i + 1) % vertices.len()];
                    crate::spatial::segment_segment_distance(start, end, vertices[i], next)
                })
                .fold(f64::MAX, f64::min)
                - radius;
        }
    };
    ((w - hole_w) / 2.0).min((h - hole_h) / 2.0)
}

/// Keep-outs for footprint art: copper and solder-mask graphics a footprint
/// draws on its own (a logo, a text badge), which carry no net and are not
/// pads, so the router would otherwise lay copper straight through them.
///
/// Each graphic becomes its board-frame bounding box grown by half its stroke
/// plus `clearance`:
/// - on a copper layer: no tracks and no vias on that layer;
/// - on a mask layer (an opening that exposes whatever copper is under it):
///   no tracks on the matching outer copper layer and no vias at all.
///
/// Text is boxed at 0.8 × height per character, a conservative glyph advance.
pub fn footprint_art_keepouts(
    pcb: &vcad_ir::ecad::Pcb,
    clearance: f64,
) -> Vec<vcad_ir::ecad::Keepout> {
    use vcad_ir::ecad::{FootprintGraphic as G, Keepout, PcbLayer};
    let copper: Vec<PcbLayer> = pcb
        .stackup
        .layers
        .iter()
        .map(|l| l.layer)
        .filter(|l| l.is_copper())
        .collect();
    let mut out = Vec::new();
    for fp in &pcb.footprints {
        let (sin_r, cos_r) = fp.rotation.to_radians().sin_cos();
        let world = |p: Vec2| {
            Vec2::new(
                fp.position.x + p.x * cos_r - p.y * sin_r,
                fp.position.y + p.x * sin_r + p.y * cos_r,
            )
        };
        for g in &fp.graphics {
            let (pts, width, layer): (Vec<Vec2>, f64, PcbLayer) = match g {
                G::Line {
                    start,
                    end,
                    width,
                    layer,
                } => (vec![*start, *end], *width, *layer),
                G::Rect {
                    start,
                    end,
                    width,
                    layer,
                } => (
                    vec![
                        *start,
                        Vec2::new(end.x, start.y),
                        *end,
                        Vec2::new(start.x, end.y),
                    ],
                    *width,
                    *layer,
                ),
                G::Polygon {
                    vertices,
                    width,
                    layer,
                } => (vertices.clone(), *width, *layer),
                G::Circle {
                    center,
                    radius,
                    width,
                    layer,
                }
                | G::Arc {
                    center,
                    radius,
                    width,
                    layer,
                    ..
                } => (
                    vec![
                        Vec2::new(center.x - radius, center.y - radius),
                        Vec2::new(center.x + radius, center.y + radius),
                    ],
                    *width,
                    *layer,
                ),
                G::Text {
                    text,
                    position,
                    rotation,
                    height,
                    width,
                    layer,
                } => {
                    let hw = 0.4 * height * text.chars().count().max(1) as f64;
                    let hh = height / 2.0;
                    let (s, c) = rotation.to_radians().sin_cos();
                    let corner = |x: f64, y: f64| {
                        Vec2::new(position.x + x * c - y * s, position.y + x * s + y * c)
                    };
                    (
                        vec![
                            corner(-hw, -hh),
                            corner(hw, -hh),
                            corner(hw, hh),
                            corner(-hw, hh),
                        ],
                        *width,
                        *layer,
                    )
                }
            };
            let (tracks_on, vias): (Vec<PcbLayer>, bool) = match layer {
                l if l.is_copper() => (vec![l], true),
                PcbLayer::FMask => (vec![PcbLayer::FCu], true),
                PcbLayer::BMask => (vec![PcbLayer::BCu], true),
                _ => continue,
            };
            if pts.is_empty() {
                continue;
            }
            let pts: Vec<Vec2> = pts.into_iter().map(world).collect();
            let grow = width.max(0.0) / 2.0 + clearance;
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for p in &pts {
                x0 = x0.min(p.x);
                y0 = y0.min(p.y);
                x1 = x1.max(p.x);
                y1 = y1.max(p.y);
            }
            let (x0, y0, x1, y1) = (x0 - grow, y0 - grow, x1 + grow, y1 + grow);
            let outline = vec![
                Vec2::new(x0, y0),
                Vec2::new(x1, y0),
                Vec2::new(x1, y1),
                Vec2::new(x0, y1),
            ];
            out.push(Keepout {
                outline: outline.clone(),
                layers: tracks_on,
                no_tracks: true,
                no_vias: vias,
                no_pour: false,
                no_components: false,
                part: None,
            });
            // a via is drilled through every layer: block it on all of them
            if vias {
                out.push(Keepout {
                    outline,
                    layers: copper.clone(),
                    no_tracks: false,
                    no_vias: true,
                    no_pour: false,
                    no_components: false,
                    part: None,
                });
            }
        }
    }
    out
}

// ============================================================================
// Coordinate conversion
// ============================================================================

/// Convert a point in kernel space to PCB coordinates with optional grid snap.
pub fn world_to_pcb(x: f64, y: f64, grid_size: f64, snap: bool) -> Vec2 {
    if snap && grid_size > 0.0 {
        Vec2::new(
            (x / grid_size).round() * grid_size,
            (y / grid_size).round() * grid_size,
        )
    } else {
        Vec2::new(x, y)
    }
}

// ============================================================================
// Layer helpers
// ============================================================================

/// Copper layer ordering for Z offset computation.
const COPPER_LAYER_ORDER: [PcbLayer; 32] = PcbLayer::COPPER_STACK;

/// Copper layer index for consistent ordering.
pub fn copper_layer_index(layer: PcbLayer) -> usize {
    COPPER_LAYER_ORDER
        .iter()
        .position(|&l| l == layer)
        .unwrap_or(99)
}

/// Compute bounding box of a footprint's pads: `(min, max)`.
pub fn footprint_bounds(fp: &vcad_ir::ecad::Footprint) -> (Vec2, Vec2) {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;

    for pad in &fp.pads {
        let Vec2 { x: wx, y: wy } = pad_world_position(fp, pad);
        let (pw, ph) = pad_dimensions(&pad.shape);
        let r = pw.max(ph) / 2.0;

        min_x = min_x.min(wx - r);
        min_y = min_y.min(wy - r);
        max_x = max_x.max(wx + r);
        max_y = max_y.max(wy + r);
    }

    if min_x > max_x {
        // No pads — use footprint position
        return (fp.position, fp.position);
    }

    (Vec2::new(min_x, min_y), Vec2::new(max_x, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::ecad::{Footprint, Pad, PadType};

    fn rotated_fixture() -> Footprint {
        Footprint {
            reference: "J1".to_string(),
            value: "CONN".to_string(),
            footprint_name: "JST_XH_4".to_string(),
            position: Vec2::new(10.0, 20.0),
            rotation: 190.0,
            front: true,
            pads: vec![
                Pad {
                    number: "1".to_string(),
                    pad_type: PadType::THT,
                    shape: PadShape::Circle { diameter: 1.7 },
                    position: Vec2::new(7.62, 0.0),
                    rotation: 0.0,
                    drill: None,
                    net: Some("1".to_string()),
                    layers: vec![PcbLayer::FCu],
                },
                Pad {
                    number: "2".to_string(),
                    pad_type: PadType::THT,
                    shape: PadShape::Circle { diameter: 1.7 },
                    position: Vec2::new(2.54, -1.27),
                    rotation: 0.0,
                    drill: None,
                    net: Some("2".to_string()),
                    layers: vec![PcbLayer::FCu],
                },
            ],
            graphics: vec![],
            model_3d: None,
            properties: std::collections::HashMap::new(),
        }
    }

    /// Cross-language regression: these constants are also asserted by the
    /// TypeScript `get_pad_positions` test ("agrees with the Rust
    /// pad_world_position transform") in
    /// `packages/mcp/src/__tests__/ecad.test.ts`. Both sides pin the same
    /// footprint fixture (origin (10, 20), rotation 190°) to the same world
    /// coordinates, so the Rust copper pipeline and the TS reporting tool
    /// cannot silently drift apart. If you change one, change both.
    #[test]
    fn pad_world_position_rotated_matches_ts_tool() {
        let fp = rotated_fixture();
        let a = pad_world_position(&fp, &fp.pads[0]);
        assert!((a.x - 2.495764922046975).abs() < 1e-9, "a.x = {}", a.x);
        assert!((a.y - 18.67680088617799).abs() < 1e-9, "a.y = {}", a.y);
        let b = pad_world_position(&fp, &fp.pads[1]);
        assert!((b.x - 7.27805512171199).abs() < 1e-9, "b.x = {}", b.x);
        assert!((b.y - 20.8096394750515).abs() < 1e-9, "b.y = {}", b.y);
    }

    #[test]
    fn pad_world_position_zero_rotation_is_plain_offset() {
        let mut fp = rotated_fixture();
        fp.rotation = 0.0;
        let a = pad_world_position(&fp, &fp.pads[0]);
        assert!((a.x - 17.62).abs() < 1e-12);
        assert!((a.y - 20.0).abs() < 1e-12);
    }

    #[test]
    fn layer_z_fcu() {
        let z = layer_z(PcbLayer::FCu, 1.6, 0.0);
        assert!((z - 1.6).abs() < 0.01); // thickness/2 + 0.8
    }

    #[test]
    fn layer_z_bcu() {
        let z = layer_z(PcbLayer::BCu, 1.6, 0.0);
        assert!((z - 0.0).abs() < 0.01); // thickness/2 + (-0.8) = 0.0
    }

    #[test]
    fn layer_z_explosion() {
        let normal = layer_z(PcbLayer::FCu, 1.6, 0.0);
        let exploded = layer_z(PcbLayer::FCu, 1.6, 1.0);
        assert!(exploded > normal);
    }

    #[test]
    fn pad_dims_circle() {
        let shape = PadShape::Circle { diameter: 2.0 };
        assert_eq!(pad_dimensions(&shape), (2.0, 2.0));
        assert!((pad_radius(&shape) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn pad_dims_rect() {
        let shape = PadShape::Rect {
            width: 1.0,
            height: 2.0,
        };
        assert_eq!(pad_dimensions(&shape), (1.0, 2.0));
        assert!((pad_radius(&shape) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn world_to_pcb_snap() {
        let p = world_to_pcb(1.3, 2.7, 1.0, true);
        assert!((p.x - 1.0).abs() < 1e-9);
        assert!((p.y - 3.0).abs() < 1e-9);
    }

    #[test]
    fn world_to_pcb_no_snap() {
        let p = world_to_pcb(1.3, 2.7, 1.0, false);
        assert!((p.x - 1.3).abs() < 1e-9);
        assert!((p.y - 2.7).abs() < 1e-9);
    }

    #[test]
    fn copper_layer_ordering() {
        assert_eq!(copper_layer_index(PcbLayer::FCu), 0);
        assert_eq!(copper_layer_index(PcbLayer::In8Cu), 8);
        assert_eq!(copper_layer_index(PcbLayer::BCu), 31);
        assert_eq!(copper_layer_index(PcbLayer::FSilkS), 99);
    }
}
