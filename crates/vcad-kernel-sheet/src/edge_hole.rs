//! Holes and grooves in the sheet's edge, between its two faces.
//!
//! They change nothing in the flat pattern and are made after cutting, so
//! whoever drills them needs their size, direction and depth.

use crate::cut::round_hole;
use crate::fold_check::{along3, centre, corner_key, cross3, dot3, sub3, Facet, V3};
use std::collections::{BTreeMap, BTreeSet};
use vcad_kernel_math::Point2;

/// How far a wall of a round hole may lean from its axis (cosine).
const ALONG: f64 = 0.02;

/// A round hole's size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundHole {
    /// Diameter (mm).
    pub diameter: f64,
    /// The way it is drilled, from its first opening into the sheet.
    pub direction: [f64; 3],
    /// Along the axis, from the middle of the opening to the end of the round
    /// wall or to the middle of the other opening (mm). A drill's tip is not
    /// counted.
    pub depth: f64,
}

/// A hole or groove in the sheet's edge.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeHole {
    /// Middle of each opening, in the part: one for a hole that ends in the
    /// sheet, two for one that goes through to another edge or a cut-out.
    pub openings: Vec<[f64; 3]>,
    /// Its size, if it is one round hole.
    pub round: Option<RoundHole>,
}

/// Closed edges around a patch of facets.
fn rims(patch: &[Facet]) -> Vec<Vec<V3>> {
    let sides = |f: &Facet| {
        let c = f.corners;
        [(c[0], c[1]), (c[1], c[2]), (c[2], c[0])]
    };
    let all: BTreeSet<_> = patch
        .iter()
        .flat_map(sides)
        .map(|(a, b)| (corner_key(a), corner_key(b)))
        .collect();
    let mut next: BTreeMap<[i64; 3], (V3, [i64; 3])> = BTreeMap::new();
    for (a, b) in patch.iter().flat_map(sides) {
        let (ka, kb) = (corner_key(a), corner_key(b));
        if !all.contains(&(kb, ka)) {
            next.insert(ka, (a, kb));
        }
    }
    let mut rings = Vec::new();
    while let Some((&first, _)) = next.iter().next() {
        let (mut ring, mut at) = (Vec::new(), first);
        while let Some((p, to)) = next.remove(&at) {
            ring.push(p);
            at = to;
        }
        if at == first && ring.len() > 2 {
            rings.push(ring);
        }
    }
    rings
}

/// The axis of a round wall: its direction, a point on it and the radius, and
/// how far the wall reaches along it.
fn round_wall(patch: &[Facet]) -> Option<(V3, V3, f64, [f64; 2])> {
    let first = patch.iter().max_by(|a, b| a.area.total_cmp(&b.area))?;
    let beside = |axis: V3| {
        let wall = patch
            .iter()
            .filter(move |f| dot3(f.normal, axis).abs() < ALONG);
        wall
    };
    let (axis, _) = patch
        .iter()
        .filter_map(|f| {
            let c = cross3(first.normal, f.normal);
            let size = dot3(c, c).sqrt();
            (size > 0.2).then(|| c.map(|x| x / size))
        })
        .map(|axis| (axis, beside(axis).map(|f| f.area).sum::<f64>()))
        .fold(None, |best: Option<(V3, f64)>, next| match best {
            Some(b) if b.1 >= next.1 * (1.0 - 1e-6) => Some(b),
            _ => Some(next),
        })?;
    let helper = if axis[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let x = cross3(axis, helper);
    let x = x.map(|c| c / dot3(x, x).sqrt());
    let y = cross3(axis, x);

    // Corners of the wall as seen along the axis, once each and in order.
    let corners: Vec<V3> = beside(axis).flat_map(|f| f.corners).collect();
    let middle = centre(&corners);
    let mut around: Vec<Point2> = corners
        .iter()
        .map(|p| sub3(*p, middle))
        .map(|d| Point2::new(dot3(d, x), dot3(d, y)))
        .collect();
    let mean = around
        .iter()
        .fold([0.0; 2], |m, p| [m[0] + p.x, m[1] + p.y]);
    let mean = mean.map(|s| s / around.len() as f64);
    let turn = |p: &Point2| (p.y - mean[1]).atan2(p.x - mean[0]);
    around.sort_by(|a, b| turn(a).total_cmp(&turn(b)));
    around.dedup_by(|a, b| (*a - *b).norm() < 0.02);
    if around.len() > 1 && (around[0] - around[around.len() - 1]).norm() < 0.02 {
        around.pop();
    }
    let (c, radius) = round_hole(&around)?;
    let on_axis = along3(along3(middle, x, c.x), y, c.y);
    let reach = corners
        .iter()
        .map(|p| dot3(sub3(*p, on_axis), axis))
        .fold([f64::INFINITY, f64::NEG_INFINITY], |r, h| {
            [r[0].min(h), r[1].max(h)]
        });
    Some((axis, on_axis, radius, reach))
}

/// Read a hole or groove from its facets. `opens` tells whether a corner lies
/// on a cut wall of the sheet.
pub(crate) fn read_edge_hole(patch: &[Facet], opens: impl Fn(V3) -> bool) -> EdgeHole {
    let rings: Vec<Vec<V3>> = rims(patch)
        .into_iter()
        .filter(|ring| ring.iter().all(|p| opens(*p)))
        .collect();
    if let (Some((axis, on_axis, radius, reach)), 1..=2) = (round_wall(patch), rings.len()) {
        let height = |ring: &Vec<V3>| {
            let h = ring.iter().map(|p| dot3(sub3(*p, on_axis), axis));
            let (lo, hi) = h.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), h| {
                (lo.min(h), hi.max(h))
            });
            0.5 * (lo + hi)
        };
        let from = height(&rings[0]);
        let to = match rings.get(1) {
            Some(other) => height(other),
            None if reach[1] - from > from - reach[0] => reach[1],
            None => reach[0],
        };
        let way = if to > from { 1.0 } else { -1.0 };
        let place = |h: f64| along3(on_axis, axis, h).map(|x| x + 0.0);
        let mut openings = vec![place(from)];
        openings.extend(rings.get(1).map(|_| place(to)));
        return EdgeHole {
            openings,
            round: Some(RoundHole {
                diameter: 2.0 * radius,
                direction: axis.map(|x| way * x + 0.0),
                depth: (to - from).abs(),
            }),
        };
    }
    let openings = if rings.is_empty() {
        let mouth: Vec<V3> = patch
            .iter()
            .flat_map(|f| f.corners)
            .filter(|p| opens(*p))
            .collect();
        vec![centre(&mouth)]
    } else {
        rings.iter().map(|r| centre(r)).collect()
    };
    EdgeHole {
        openings,
        round: None,
    }
}
