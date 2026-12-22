//! Turning board data between y up and y down.
//!
//! vcad's kernel is right-handed with z up, so a board seen from the front has
//! x to the right and y up. KiCad's y points down. Both describe the same
//! board: only the numbers change, never a side, a layer or an order of pads.

use crate::ecad::{FootprintGraphic, Pad, PadShape};
use crate::Vec2;

/// Turn a footprint's own contents from y down to y up, or back. Applying it
/// twice changes nothing.
///
/// Angles of pads and arcs turn from +x towards +y, so they change sign with
/// y. A text's angle is counter-clockwise as seen from the front either way,
/// as KiCad stores it, and stays.
///
/// The part's position and rotation on the board, and its properties, are not
/// touched.
pub fn flip_footprint_y(pads: &mut [Pad], graphics: &mut [FootprintGraphic]) {
    // `0.0 - v`, not `-v`: zero must not become `-0`.
    fn y(p: &mut Vec2) {
        p.y = 0.0 - p.y;
    }

    for pad in pads {
        y(&mut pad.position);
        pad.rotation = 0.0 - pad.rotation;
        // Every shape is listed: a new one that isn't its own mirror image must
        // not be forgotten here.
        match &mut pad.shape {
            PadShape::Custom { vertices } => vertices.iter_mut().for_each(y),
            PadShape::Circle { .. }
            | PadShape::Rect { .. }
            | PadShape::Oval { .. }
            | PadShape::RoundRect { .. } => {}
        }
    }
    for graphic in graphics {
        match graphic {
            FootprintGraphic::Line { start, end, .. }
            | FootprintGraphic::Rect { start, end, .. } => {
                y(start);
                y(end);
            }
            FootprintGraphic::Circle { center, .. } => y(center),
            FootprintGraphic::Arc {
                center,
                start_angle,
                end_angle,
                ..
            } => {
                y(center);
                // Arcs run from start to end with growing angles.
                (*start_angle, *end_angle) = (0.0 - *end_angle, 0.0 - *start_angle);
            }
            FootprintGraphic::Polygon { vertices, .. } => vertices.iter_mut().for_each(y),
            FootprintGraphic::Text { position, .. } => y(position),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecad::{PadType, PcbLayer};

    const LAYER: PcbLayer = PcbLayer::FSilkS;

    fn pad(shape: PadShape, position: Vec2, rotation: f64) -> Pad {
        Pad {
            number: "1".into(),
            pad_type: PadType::SMD,
            shape,
            position,
            rotation,
            drill: None,
            net: None,
            layers: vec![PcbLayer::FCu],
        }
    }

    fn v(x: f64, y: f64) -> Vec2 {
        Vec2::new(x, y)
    }

    fn turned(p: Vec2, deg: f64) -> Vec2 {
        let (s, c) = deg.to_radians().sin_cos();
        v(p.x * c - p.y * s, p.x * s + p.y * c)
    }

    /// Nothing here is its own mirror image.
    fn part() -> (Vec<Pad>, Vec<FootprintGraphic>) {
        let pads = vec![
            pad(
                PadShape::Rect {
                    width: 2.0,
                    height: 0.5,
                },
                v(1.0, 2.0),
                30.0,
            ),
            pad(
                PadShape::Custom {
                    vertices: vec![v(0.0, 0.0), v(2.0, 0.0), v(0.0, 1.0)],
                },
                v(-3.0, 0.5),
                45.0,
            ),
        ];
        let graphics = vec![
            FootprintGraphic::Line {
                start: v(1.0, 2.0),
                end: v(3.0, -4.0),
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Rect {
                start: v(-1.0, 1.0),
                end: v(2.0, 5.0),
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Circle {
                center: v(-2.0, 3.0),
                radius: 0.2,
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Arc {
                center: v(1.0, 2.0),
                radius: 2.0,
                start_angle: 10.0,
                end_angle: 100.0,
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Polygon {
                vertices: vec![v(0.0, 1.0), v(1.0, 1.0), v(0.0, 3.0)],
                width: 0.1,
                layer: LAYER,
            },
            FootprintGraphic::Text {
                text: "1".into(),
                position: v(0.5, -2.0),
                rotation: 90.0,
                height: 1.0,
                width: 0.15,
                layer: LAYER,
            },
        ];
        (pads, graphics)
    }

    /// Points that fix each shape, in order.
    fn points(pads: &[Pad], graphics: &[FootprintGraphic]) -> Vec<Vec2> {
        let mut out = Vec::new();
        for pad in pads {
            let local = match &pad.shape {
                PadShape::Rect { width, height } => {
                    // Opposite corners aren't enough to see a turned pad: the
                    // long axis is.
                    vec![v(width / 2.0, 0.0), v(-width / 2.0, 0.0), v(*height, 0.0)]
                }
                PadShape::Custom { vertices } => vertices.clone(),
                other => unreachable!("{other:?}"),
            };
            out.extend(local.iter().map(|p| {
                let p = turned(*p, pad.rotation);
                v(pad.position.x + p.x, pad.position.y + p.y)
            }));
        }
        for g in graphics {
            match g {
                FootprintGraphic::Line { start, end, .. }
                | FootprintGraphic::Rect { start, end, .. } => out.extend([*start, *end]),
                FootprintGraphic::Circle { center, .. } => out.push(*center),
                FootprintGraphic::Arc {
                    center,
                    radius,
                    start_angle,
                    end_angle,
                    ..
                } => {
                    assert!(end_angle > start_angle);
                    // The middle tells the arc from its complement. The ends
                    // swap, so they are listed lower x first.
                    let at = |deg: f64| {
                        let p = turned(v(*radius, 0.0), deg);
                        v(center.x + p.x, center.y + p.y)
                    };
                    let mut ends = [at(*start_angle), at(*end_angle)];
                    ends.sort_by(|a, b| a.x.total_cmp(&b.x));
                    out.extend(ends);
                    out.push(at((start_angle + end_angle) / 2.0));
                }
                FootprintGraphic::Polygon { vertices, .. } => out.extend(vertices),
                FootprintGraphic::Text { position, .. } => out.push(*position),
            }
        }
        out
    }

    #[test]
    fn every_shape_lands_on_its_mirror_image() {
        let (mut pads, mut graphics) = part();
        let before = points(&pads, &graphics);
        flip_footprint_y(&mut pads, &mut graphics);
        let after = points(&pads, &graphics);
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            assert!(
                (a.x - b.x).abs() < 1e-9 && (a.y + b.y).abs() < 1e-9,
                "{a:?} became {b:?}"
            );
        }
    }

    #[test]
    fn twice_is_the_original() {
        let (mut pads, mut graphics) = part();
        flip_footprint_y(&mut pads, &mut graphics);
        assert_ne!((&pads, &graphics), (&part().0, &part().1));
        flip_footprint_y(&mut pads, &mut graphics);
        assert_eq!((pads, graphics), part());
    }

    #[test]
    fn text_keeps_its_angle_and_zero_its_sign() {
        let (mut pads, mut graphics) = part();
        pads[0].position.y = 0.0;
        pads[0].rotation = 0.0;
        flip_footprint_y(&mut pads, &mut graphics);
        assert!(pads[0].position.y.is_sign_positive());
        assert!(pads[0].rotation.is_sign_positive());
        assert!(matches!(
            graphics.last(),
            Some(FootprintGraphic::Text { rotation, .. }) if *rotation == 90.0
        ));
    }
}
