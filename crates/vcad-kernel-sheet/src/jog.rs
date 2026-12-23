//! Jog operations — refused for now.
//!
//! A jog is meant as a Z-shaped offset made by two 90° bends. The old
//! construction folded both bends the same way round, so the tail came back
//! under the parent as a U, and the planes ended up further apart than
//! `offset` (10 gave 13 at t = R = 1 mm). [`add_jog`] therefore returns an
//! error. For a Z use two edge flanges with the same direction: the planes
//! are then `length + 2·R + t` apart.

use crate::bend_table::BendTable;
use crate::edge_flange::EdgeFlangeError;
use crate::model::{BendDirection, BendId, PanelId, SheetMetalModel};
use serde::{Deserialize, Serialize};

/// Parameters for [`add_jog`].
#[derive(Debug, Clone)]
pub struct JogParams {
    /// Panel containing the edge to jog from.
    pub panel: PanelId,
    /// Edge index in that panel's outline.
    pub edge_index: usize,
    /// Distance between the parent plane and the tail plane (mm).
    pub offset: f64,
    /// Length of the tail panel (mm), measured perpendicular to the
    /// second bend.
    pub length: f64,
    /// Inside bend radius (mm) for both bends.
    pub bend_radius: f64,
    /// Direction of the first fold (the second is the opposite).
    pub direction: BendDirection,
}

/// Outcome of [`add_jog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JogResult {
    /// Panel id of the vertical riser.
    pub riser_panel: PanelId,
    /// Panel id of the tail (parallel to the parent).
    pub tail_panel: PanelId,
    /// First (rising) bend.
    pub bend_first: BendId,
    /// Second (returning) bend.
    pub bend_second: BendId,
}

/// Always [`EdgeFlangeError::JogRefused`]; the model is left as it is.
pub fn add_jog(
    _model: &mut SheetMetalModel,
    _table: &BendTable,
    _params: JogParams,
) -> Result<JogResult, EdgeFlangeError> {
    Err(EdgeFlangeError::JogRefused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base_flange::base_flange_rect;

    #[test]
    fn a_jog_is_refused_and_leaves_the_model_alone() {
        let mut m = base_flange_rect(120.0, 60.0, 1.0).unwrap();
        let jog = JogParams {
            panel: 0,
            edge_index: 0,
            offset: 5.0,
            length: 25.0,
            bend_radius: 1.0,
            direction: BendDirection::Up,
        };
        let why = add_jog(&mut m, &BendTable::builtin(), jog).unwrap_err();
        assert!(why.to_string().contains("two edge flanges"), "{why}");
        assert_eq!((m.panels.len(), m.bends.len()), (1, 0));
    }
}
