//! KiCad keeps a hole drawn into a zone as a second `(polygon ...)` of the same
//! zone. Import has to read it, the fill has to leave it bare, and the written
//! board has to contain it again.
use vcad_ecad_pcb::fill_zones;
use vcad_ecad_symbols::{parse_kicad_pcb, write_kicad_pcb};
use vcad_ir::Vec2;

/// A GND pour with a square and a triangular hole, and nothing else in it.
const BOARD: &str = r#"(kicad_pcb (version 20240108) (generator test)
  (general (thickness 1.6))
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (setup (clearance 0.2))
  (net 0 "")
  (net 1 "GND")
  (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 40 0) (end 40 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 40 20) (end 0 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 0 20) (end 0 0) (layer "Edge.Cuts") (width 0.05))
  (zone (net 1) (net_name "GND") (layer "F.Cu")
    (connect_pads (clearance 0.2)) (min_thickness 0.25)
    (polygon (pts (xy 2 2) (xy 38 2) (xy 38 18) (xy 2 18)))
    (polygon (pts (xy 6 6) (xy 14 6) (xy 14 14) (xy 6 14)))
    (polygon (pts (xy 24 6) (xy 34 6) (xy 24 14)))))
)"#;

/// Is there copper at `p`? Even-odd over the fill's rings.
fn copper(rings: &[Vec<Vec2>], p: (f64, f64)) -> bool {
    let mut inside = false;
    for ring in rings {
        for (i, a) in ring.iter().enumerate() {
            let b = &ring[(i + 1) % ring.len()];
            if (a.y > p.1) != (b.y > p.1) && p.0 < a.x + (p.1 - a.y) / (b.y - a.y) * (b.x - a.x) {
                inside = !inside;
            }
        }
    }
    inside
}

#[test]
fn holes_in_a_zone_survive_import_fill_and_export() {
    let pcb = parse_kicad_pcb(BOARD).unwrap();
    assert_eq!(pcb.zones.len(), 1);

    let again = parse_kicad_pcb(&write_kicad_pcb(&pcb)).unwrap();
    assert_eq!(again.zones[0].outline, pcb.zones[0].outline);
    assert_eq!(again.zones[0].holes, pcb.zones[0].holes);

    for board in [&pcb, &again] {
        let fill = &fill_zones(board)[0].polygons;
        for bare in [
            (10.0, 10.0),
            (6.1, 6.1),
            (13.9, 13.9),
            (25.0, 7.0),
            (24.5, 12.5),
        ] {
            assert!(!copper(fill, bare), "copper in the hole at {bare:?}");
        }
        for filled in [(4.0, 10.0), (18.0, 10.0), (32.0, 12.0), (36.0, 16.0)] {
            assert!(copper(fill, filled), "no copper at {filled:?}");
        }
    }
}
