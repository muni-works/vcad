//! Read a finished nested sheet back and compare it with the parts on it.
//!
//! Every part's own DXF has been folded up and compared with the 3D part (see
//! [`crate::fold_check`]). What a shop cuts is the nested sheet, so its text is
//! read as well: each part on it must be that same DXF, turned and moved but
//! never mirrored, lie where it was asked for, and keep clear of the others.

use crate::fold_check::{contains, dot2, read_dxf, sub2, Drawing, NARROW, V2};

/// How far a point may lie off (mm). The DXF is written to 1e-6 mm.
const TOL: f64 = 1e-3;

/// A part on the sheet, in the order they were written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedPart<'a> {
    /// The part's own, checked DXF.
    pub dxf: &'a str,
    /// Lower left corner of its box on the sheet (mm).
    pub corner: [f64; 2],
}

fn distance(a: V2, b: V2) -> f64 {
    let d = sub2(a, b);
    dot2(d, d).sqrt()
}

/// Every point of a drawing that has to turn and move with it, in order.
fn points(d: &Drawing) -> Vec<V2> {
    let lines = d.cuts.iter().chain(&d.marks).flatten().copied();
    let bends = d.bends.iter().flat_map(|b| [b.0, b.1]);
    lines
        .chain(d.circles.iter().map(|c| c.0))
        .chain(bends)
        .collect()
}

/// How `placed` differs from `own`, other than by turning and moving it.
fn difference(own: &Drawing, placed: &Drawing) -> Result<(), String> {
    let same_shape = |a: &[Vec<V2>], b: &[Vec<V2>]| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.len() == b.len())
    };
    if !same_shape(&own.cuts, &placed.cuts)
        || !same_shape(&own.marks, &placed.marks)
        || own.circles.len() != placed.circles.len()
        || own.bends.len() != placed.bends.len()
    {
        return Err("lines are missing or changed".into());
    }
    let radius = |(a, b): (&(V2, f64), &(V2, f64))| (a.1 - b.1).abs() > TOL;
    if let Some((a, b)) = own.circles.iter().zip(&placed.circles).find(|&x| radius(x)) {
        return Err(format!("a hole's radius is {} instead of {}", b.1, a.1));
    }
    if let Some(i) = (0..own.bends.len()).find(|&i| own.bends[i].2 != placed.bends[i].2) {
        return Err(format!("bend {i} folds the other way"));
    }
    let (from, to) = (points(own), points(placed));
    // Two points far apart give the turn. It can't be a mirroring.
    let Some(&a) = from.first() else {
        return Err("the part has no outline".into());
    };
    let far = (0..from.len())
        .max_by(|&i, &j| distance(from[i], a).total_cmp(&distance(from[j], a)))
        .expect("at least one point");
    let (u, v) = (sub2(from[far], a), sub2(to[far], to[0]));
    let length = dot2(u, u);
    if length < TOL {
        return Err("the part has no size".into());
    }
    let cos = dot2(u, v) / length;
    let sin = (u[0] * v[1] - u[1] * v[0]) / length;
    let size = cos.hypot(sin);
    if (size - 1.0).abs() * length.sqrt() > TOL {
        return Err(format!("it is {size:.6} times its size"));
    }
    let (cos, sin) = (cos / size, sin / size);
    let worst = from
        .iter()
        .zip(&to)
        .map(|(&p, &q)| {
            let [x, y] = sub2(p, a);
            let turned = [to[0][0] + cos * x - sin * y, to[0][1] + sin * x + cos * y];
            (distance(turned, q), q)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .expect("at least one point");
    // Also false for a number that is not one.
    let fits = worst.0 <= 3.0 * TOL;
    if !fits {
        return Err(format!(
            "it is {:.3} mm off at ({:.2}, {:.2}), or mirrored",
            worst.0, worst.1[0], worst.1[1]
        ));
    }
    Ok(())
}

fn bounds(ring: &[V2]) -> (V2, V2) {
    ring.iter().fold(
        ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]),
        |(lo, hi), p| {
            (
                [lo[0].min(p[0]), lo[1].min(p[1])],
                [hi[0].max(p[0]), hi[1].max(p[1])],
            )
        },
    )
}

fn boxes_apart(a: (V2, V2), b: (V2, V2)) -> bool {
    (0..2).any(|k| a.0[k] > b.1[k] + NARROW || b.0[k] > a.1[k] + NARROW)
}

fn to_segment(p: V2, a: V2, b: V2) -> f64 {
    let d = sub2(b, a);
    let l = dot2(d, d);
    let t = if l > 0.0 {
        (dot2(sub2(p, a), d) / l).clamp(0.0, 1.0)
    } else {
        0.0
    };
    distance(p, [a[0] + t * d[0], a[1] + t * d[1]])
}

fn edges(ring: &[V2]) -> impl Iterator<Item = (V2, V2)> + '_ {
    (0..ring.len()).map(|i| (ring[i], ring[(i + 1) % ring.len()]))
}

/// Whether two rings cross or come closer than [`NARROW`].
fn meet(a: &[V2], b: &[V2]) -> bool {
    let whole = bounds(b);
    edges(a)
        .filter(|&(p, q)| !boxes_apart(bounds(&[p, q]), whole))
        .any(|(p, q)| {
            let side = |a: V2, b: V2, c: V2| {
                let (d, e) = (sub2(b, a), sub2(c, a));
                d[0] * e[1] - d[1] * e[0]
            };
            edges(b).any(|(r, s)| {
                !boxes_apart(bounds(&[p, q]), bounds(&[r, s]))
                    && (side(p, q, r) * side(p, q, s) < 0.0 && side(r, s, p) * side(r, s, q) < 0.0
                        || to_segment(p, r, s) < NARROW
                        || to_segment(q, r, s) < NARROW
                        || to_segment(r, p, q) < NARROW
                        || to_segment(s, p, q) < NARROW)
            })
        })
}

/// A part's outer outline and its holes.
fn rings(d: &Drawing) -> (Vec<V2>, Vec<Vec<V2>>) {
    let mut all = d.all_cuts();
    let size = |r: &[V2]| {
        let (lo, hi) = bounds(r);
        (hi[0] - lo[0]) * (hi[1] - lo[1])
    };
    let outer = (0..all.len())
        .max_by(|&i, &j| size(&all[i]).total_cmp(&size(&all[j])))
        .expect("compared with a part that has an outline");
    let outline = all.remove(outer);
    (outline, all)
}

/// Compare a nested sheet with the parts that should be on it.
///
/// Returns what is wrong: a part that is not its own DXF turned and moved, one
/// in the wrong place, two that overlap or are closer than 0.1 mm, or lines
/// that belong to no part.
pub fn check_nested_dxf(sheet: &str, parts: &[PlacedPart<'_>]) -> Result<(), String> {
    let mut left = read_dxf(sheet)?;
    let mut placed = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        let own = read_dxf(part.dxf)?;
        if !own.sinks.is_empty() {
            return Err(format!(
                "part {i} has countersinks, and a nested sheet can't show them"
            ));
        }
        fn take<T>(from: &mut Vec<T>, count: usize) -> Vec<T> {
            from.drain(..count.min(from.len())).collect()
        }
        let here = Drawing {
            cuts: take(&mut left.cuts, own.cuts.len()),
            circles: take(&mut left.circles, own.circles.len()),
            bends: take(&mut left.bends, own.bends.len()),
            marks: take(&mut left.marks, own.marks.len()),
            sinks: Vec::new(),
        };
        difference(&own, &here).map_err(|why| format!("part {i} on the sheet: {why}"))?;
        let (outline, holes) = rings(&here);
        let (lo, _) = bounds(&outline);
        // The box is measured before the outline is rounded to its grid.
        if distance(lo, part.corner) > 0.02 {
            return Err(format!(
                "part {i} on the sheet lies at ({:.2}, {:.2}) instead of ({:.2}, {:.2})",
                lo[0], lo[1], part.corner[0], part.corner[1]
            ));
        }
        placed.push((outline, holes));
    }
    if !(left.cuts.is_empty()
        && left.circles.is_empty()
        && left.bends.is_empty()
        && left.marks.is_empty()
        && left.sinks.is_empty())
    {
        return Err("the sheet has lines that belong to no part".into());
    }
    for (i, (a, a_holes)) in placed.iter().enumerate() {
        for (j, (b, b_holes)) in placed.iter().enumerate().take(i) {
            if boxes_apart(bounds(a), bounds(b)) {
                continue;
            }
            // A small part may lie in the waste of a big one's hole.
            let inside = |p: V2, outline: &[V2], holes: &[Vec<V2>]| {
                contains(outline, p) && !holes.iter().any(|h| contains(h, p))
            };
            let near = |ring: &[V2], outline: &[V2], holes: &[Vec<V2>]| {
                meet(ring, outline) || holes.iter().any(|h| meet(ring, h))
            };
            if near(a, b, b_holes)
                || near(b, a, a_holes)
                || inside(a[0], b, b_holes)
                || inside(b[0], a, a_holes)
            {
                return Err(format!(
                    "parts {j} and {i} on the sheet overlap or are closer than {NARROW} mm"
                ));
            }
        }
    }
    Ok(())
}
