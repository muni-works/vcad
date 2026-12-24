//! Two round posts run into each other and are cut from a block, or only what
//! they share with it is kept. Where they come out of the block's flat face,
//! that face got the full circle of each post, also the part that runs inside
//! the other one, where there is no wall.

use std::collections::HashMap;
use std::f64::consts::PI;

use vcad_kernel::Solid;

const SEGMENTS: u32 = 96;
const TALL: f64 = 20.0;
/// How deep the posts reach into the block.
const DEEP: f64 = 5.0;

/// Edges of the exact result that are not shared by exactly two faces.
fn unmatched_edges(s: &Solid) -> usize {
    let topo = &s.as_brep().expect("exact result").topology;
    let mut uses: HashMap<[[i64; 3]; 2], usize> = HashMap::new();
    for face in topo.faces.values() {
        for lp in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let pts: Vec<[i64; 3]> = topo
                .loop_half_edges(lp)
                .map(|h| {
                    let p = topo.vertices[topo.half_edges[h].origin].point;
                    [p.x, p.y, p.z].map(|c| (c * 1e4).round() as i64)
                })
                .collect();
            for (i, &p) in pts.iter().enumerate() {
                let q = pts[(i + 1) % pts.len()];
                *uses.entry(if p < q { [p, q] } else { [q, p] }).or_default() += 1;
            }
        }
    }
    uses.values().filter(|&&n| n != 2).count()
}

/// Area two circles have in common, their centres `apart`.
fn lens(a: f64, b: f64, apart: f64) -> f64 {
    let part = |r: f64, s: f64| {
        let d = (apart * apart + r * r - s * s) / (2.0 * apart);
        r * r * (d / r).acos() - d * (r * r - d * d).sqrt()
    };
    part(a, b) + part(b, a)
}

fn check(name: &str, got: &Solid, want: f64, post: f64) {
    let open = got.to_mesh(SEGMENTS).boundary_edges().len();
    assert_eq!(open, 0, "{name}: open edges");
    // Off by less than a hundredth of a millimetre all around the larger post.
    let volume = got.volume();
    assert!(
        (volume - want).abs() < 0.01 * 2.0 * PI * post * DEEP,
        "{name}: volume {volume}, expected {want}"
    );
    assert_eq!(unmatched_edges(got), 0, "{name}: edges not shared");
}

/// The second post starts `up` above the foot of the first.
fn posts(post: f64, second: f64, apart: f64) {
    let block = Solid::cube(180.0, 180.0, 100.0).translate(-90.0, -90.0, DEEP - 100.0);
    let shared = lens(post, second, apart);
    for up in [0.0, 1.0, -3.0] {
        let two = Solid::cylinder(post, TALL, SEGMENTS)
            .union(&Solid::cylinder(second, TALL + 4.0, SEGMENTS).translate(apart, 0.0, up));
        // Beside the first post, and below it where the second reaches deeper.
        let round = PI * second * second;
        let gone = PI * post * post * DEEP
            + (round - shared) * (DEEP - f64::max(up, 0.0))
            + round * f64::max(-up, 0.0);
        let name = format!("posts {post} and {second}, {apart} apart, {up} up");
        let pocket = block.difference(&two);
        check(&format!("pocket, {name}"), &pocket, 3.24e6 - gone, post);
        let common = block.intersection(&two);
        check(&format!("common, {name}"), &common, gone, post);
    }
}

#[test]
fn posts_of_one_size() {
    posts(10.0, 10.0, 12.0);
}

#[test]
fn a_wide_and_a_narrow_post() {
    posts(45.0, 20.0, 40.0);
}

#[test]
fn a_narrow_post_on_the_edge_of_a_wide_one() {
    posts(45.0, 6.4, 44.0);
    posts(45.0, 6.4, 41.0);
}
