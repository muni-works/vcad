//! A KiCad zone with `(connect_pads (clearance 0))` fills at the net's rule
//! clearance in KiCad. vcad's fill reads only the zone's own value, so the
//! importer must store the larger one; otherwise the imported pour runs right
//! up to (or into) other nets' copper.
use vcad_ecad_pcb::fill_zones;
use vcad_ecad_symbols::parse_kicad_pcb;

/// A GND pour over the whole board with zone clearance 0, and one SIG pad in
/// the middle of it. No net classes: the board's default clearance applies.
const BOARD: &str = r#"(kicad_pcb (version 20240108) (generator test)
  (general (thickness 1.6))
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (setup (clearance 0.2))
  (net 0 "")
  (net 1 "SIG")
  (net 2 "GND")
  (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 40 0) (end 40 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 40 20) (end 0 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 0 20) (end 0 0) (layer "Edge.Cuts") (width 0.05))
  (footprint "R" (layer "F.Cu") (at 20 10)
    (property "Reference" "R1")
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
  )
  (zone (net 2) (net_name "GND") (layer "F.Cu")
    (connect_pads (clearance 0)) (min_thickness 0.25)
    (polygon (pts (xy 1 1) (xy 39 1) (xy 39 19) (xy 1 19))))
)"#;

/// Exact distance between two segments (0 when they cross).
fn seg_seg(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> f64 {
    let cross = |o: (f64, f64), p: (f64, f64), q: (f64, f64)| {
        (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0)
    };
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
        return 0.0;
    }
    let pt_seg = |p: (f64, f64), s: (f64, f64), e: (f64, f64)| {
        let (vx, vy) = (e.0 - s.0, e.1 - s.1);
        let len2 = vx * vx + vy * vy;
        let t = if len2 == 0.0 {
            0.0
        } else {
            (((p.0 - s.0) * vx + (p.1 - s.1) * vy) / len2).clamp(0.0, 1.0)
        };
        ((p.0 - s.0 - t * vx).powi(2) + (p.1 - s.1 - t * vy).powi(2)).sqrt()
    };
    pt_seg(a, c, d)
        .min(pt_seg(b, c, d))
        .min(pt_seg(c, a, b))
        .min(pt_seg(d, a, b))
}

/// Exact distance from segment `a`–`b` to the axis-aligned rectangle centred
/// at `c` with half-sizes `h` (0 when the segment touches or enters it).
fn seg_to_rect(a: (f64, f64), b: (f64, f64), c: (f64, f64), h: (f64, f64)) -> f64 {
    let inside = |p: (f64, f64)| (p.0 - c.0).abs() <= h.0 && (p.1 - c.1).abs() <= h.1;
    if inside(a) || inside(b) {
        return 0.0;
    }
    let k = [
        (c.0 - h.0, c.1 - h.1),
        (c.0 + h.0, c.1 - h.1),
        (c.0 + h.0, c.1 + h.1),
        (c.0 - h.0, c.1 + h.1),
    ];
    (0..4)
        .map(|i| seg_seg(a, b, k[i], k[(i + 1) % 4]))
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn zero_clearance_zone_fills_clear_of_another_nets_pad() {
    let pcb = parse_kicad_pcb(BOARD).unwrap();
    let rule = pcb.rules.default_rules.clearance;
    assert!(rule > 0.0);
    assert_eq!(pcb.zones.len(), 1);

    // Nearest point of the pour's outline to the pad, exactly, over every
    // edge (a square void's corners sit √2 × the clearance away, its edges
    // exactly at it).
    let filled = fill_zones(&pcb);
    let mut gap = f64::INFINITY;
    for ring in filled.iter().flat_map(|z| z.polygons.iter()) {
        for (i, a) in ring.iter().enumerate() {
            let b = &ring[(i + 1) % ring.len()];
            gap = gap.min(seg_to_rect(
                (a.x, a.y),
                (b.x, b.y),
                (20.0, 10.0),
                (0.5, 0.5),
            ));
        }
    }
    // A void with rounded corners is polygonised: allow a few microns.
    assert!(
        gap >= rule - 0.005,
        "pour comes within {gap} mm of the SIG pad (rule {rule})"
    );
    assert!(
        gap < rule + 0.05,
        "no void found near the pad: nearest {gap}"
    );
    assert!(
        (pcb.zones[0].clearance - rule).abs() < 1e-9,
        "{}",
        pcb.zones[0].clearance
    );
}
