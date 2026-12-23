//! After a mesh fallback, displaced corners are moved back onto the sphere
//! or cylinder they came from. The cylinders are stored without their ends,
//! and "near one" used to be enough: corners of FLAT walls passing within
//! 0.75 mm of a cylinder's extension were dragged onto it. The result is
//! closed and its volume is hardly off, so only the corners show it.

use vcad_eval::{evaluate_document, EvalOptions};
use vcad_loon::eval_vcad;

/// Corners of the drawing's only part.
fn mesh(src: &str) -> (Vec<[f32; 3]>, Vec<u32>) {
    let doc = eval_vcad(src, None).expect("loon eval");
    let scene = evaluate_document(&doc, &EvalOptions::default()).expect("evaluation");
    assert_eq!(scene.parts.len(), 1);
    let m = &scene.parts[0].mesh;
    (
        m.positions
            .chunks_exact(3)
            .map(|p| [p[0], p[1], p[2]])
            .collect(),
        m.indices.clone(),
    )
}

/// A tube r 20 joined to a square flange whose top and bottom (z = ±20) are
/// tangent to it, then a slot down through both. The slot cut falls back to
/// the mesh boolean. 16 corners used to be off by up to 0.7 mm.
#[test]
fn walls_tangent_to_a_tube_stay_flat() {
    let (corners, _) = mesh(
        "[let tube [rotate 0 90 0 [difference [translate 0 0 -1 [cylinder 17 24]] [cylinder 20 22]]]]
         [let bore [rotate 0 90 0 [translate 0 0 16 [cylinder 15 7]]]]
         [let flange [difference bore [translate 17 -20 -20 [cube 5 50 40]]]]
         [pipe tube [union flange] [difference [translate 21 0 -23 [cylinder 2 46]]]]",
    );
    // Inside the flange, between the bore and the flat walls, a corner can
    // only lie on the slot's wall or on one of the two sides.
    let stray: Vec<_> = corners
        .iter()
        .filter(|[x, y, z]| {
            let on_slot = ((x - 21.0).hypot(*y) - 2.0).abs() < 0.03;
            let on_side = (y + 20.0).abs() < 1e-3 || (y - 30.0).abs() < 1e-3;
            *x > 17.01
                && *x < 21.99
                && y.hypot(*z) > 17.1
                && z.abs() < 19.99
                && !on_slot
                && !on_side
        })
        .collect();
    assert!(
        stray.is_empty(),
        "{} corners pulled off the flat walls: {stray:?}",
        stray.len()
    );
}

/// The other side: corners of a cylinder's OWN wall do need the move. This
/// ball seat, with a wider upper half and an entry bore of the seat's radius,
/// opens up (5 open edges) when cylinders are left out altogether.
#[test]
fn a_ball_seat_with_a_bore_of_its_own_radius_stays_closed() {
    let (corners, indices) = mesh(
        "[let body [translate 0 -14 0 [rotate -90 0 0 [cylinder 18 26]]]]
         [let upper [intersection [sphere 13] [translate -60 -60 1 [cube 120 120 60]]]]
         [let entry [rotate -90 0 0 [cylinder 12 14]]]
         [let rod [translate 0 -15 0 [rotate -90 0 0 [cylinder 7.2 14]]]]
         [pipe body [difference [sphere 12]] [difference upper] [difference entry] [difference rod]]",
    );
    let mut edges = std::collections::HashMap::new();
    let key = |i: u32| corners[i as usize].map(f32::to_bits);
    for t in indices.chunks_exact(3) {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (a, b) = (key(a), key(b));
            *edges.entry((a.min(b), a.max(b))).or_insert(0i32) += if a < b { 1 } else { -1 };
        }
    }
    let open = edges.values().filter(|n| **n != 0).count();
    assert_eq!(open, 0, "open edges");
}
