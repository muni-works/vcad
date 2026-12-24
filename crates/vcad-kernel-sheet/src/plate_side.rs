//! Which side a flat plate is drawn from.
//!
//! Bent parts are drawn from the side of their base panel. A plate has no base
//! panel to go by, and its flat looks right from either side: only a stated
//! side keeps countersinks and other one-sided work off the wrong face.

use vcad_kernel_math::{Point2, Vec3};

use crate::model::{Frame, SheetMetalModel};

/// Cosine: how squarely the side asked for has to face the viewer (about 1°).
const SQUARE: f64 = 0.999_85;

impl SheetMetalModel {
    /// Lay a plate without bends out as seen from `side`, a direction in the
    /// part, or from +Z if none is given. A plate standing upright has no +Z
    /// side; it is drawn from +Y, or +X if it has no +Y side either.
    ///
    /// The part's X runs along the drawing's X (its Y, if the plate faces X)
    /// and the part's origin is the drawing's, so a hole has the place in the
    /// drawing that it has in the part.
    pub fn draw_plate_from(&mut self, side: Option<Vec3>) -> Result<(), String> {
        let [panel] = self.panels.as_mut_slice() else {
            return Err("only a flat plate can be drawn from a chosen side".into());
        };
        let old = panel.frame_flat;
        let face = old.normal();
        let face = face * (1.0 / face.norm());
        let normal = match side {
            Some(side) => {
                let cos = face.dot(side) / side.norm();
                if cos.is_nan() || cos.abs() < SQUARE {
                    return Err(format!(
                        "the plate can't be drawn from ({}, {}, {}): its two faces look toward \
                         ({:.3}, {:.3}, {:.3}) and the opposite way",
                        side.x,
                        side.y,
                        side.z,
                        face.x + 0.0,
                        face.y + 0.0,
                        face.z + 0.0
                    ));
                }
                face * cos.signum()
            }
            None => {
                let main = [face.z, face.y, face.x]
                    .into_iter()
                    .find(|c| c.abs() > 1e-3);
                face * main.map_or(1.0, f64::signum)
            }
        };
        let flipped = normal.dot(face) < 0.0;
        if flipped && !self.engravings.is_empty() {
            return Err("the plate is engraved on its other side; draw it from there".into());
        }
        let along = if normal.x.abs() < 0.9 {
            Vec3::new(1.0, 0.0, 0.0)
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        let x_dir = along - normal * along.dot(normal);
        let x_dir = x_dir * (1.0 / x_dir.norm());
        let origin = vcad_kernel_math::Point3::origin();
        let new = Frame {
            origin: origin + normal * (old.origin - origin).dot(normal),
            x_dir,
            y_dir: normal.cross(x_dir),
        };
        let moved = |p: &Point2| {
            let d = old.to_world(*p) - new.origin;
            Point2::new(d.dot(new.x_dir), d.dot(new.y_dir))
        };
        for ring in std::iter::once(&mut panel.outline).chain(&mut panel.holes) {
            *ring = ring.iter().map(moved).collect();
            if flipped {
                ring.reverse();
            }
        }
        for line in &mut self.engravings {
            *line = line.iter().map(moved).collect();
        }
        panel.frame_flat = new;
        panel.frame_bent = new;
        Ok(())
    }
}
