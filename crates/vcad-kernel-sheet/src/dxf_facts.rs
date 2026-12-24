//! What a finished flat-pattern DXF says, measured in its text: the numbers a
//! shop can check with calipers before and after bending.

use crate::fold_check::{read_dxf, BendRow, Drawing, V2};
use crate::manufacturability::dist_segment_segment;
use vcad_kernel_math::Point2;

/// A hole as drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawnHole {
    /// Middle of the hole in the drawing (mm).
    pub at: [f64; 2],
    /// Size along the drawing's X and Y (mm).
    pub size: [f64; 2],
    /// Whether it is a true circle in the DXF.
    pub round: bool,
    /// The nearest bend's row in the bend table, from 0, and how far the
    /// hole's edge is from where the sheet starts to bend (mm). Negative if
    /// the hole reaches into the bend. `None` without bends.
    pub bend: Option<(usize, f64)>,
}

/// A bend line as drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawnBend {
    /// Both ends (mm).
    pub line: [[f64; 2]; 2],
    /// Whether it is on the `BEND_UP` layer.
    pub up: bool,
}

/// What [`dxf_facts`] read.
#[derive(Debug, Clone, PartialEq)]
pub struct DxfFacts {
    /// Size of the cut outline along the drawing's X and Y (mm).
    pub size: [f64; 2],
    /// The bend lines, in the order of the bend table.
    pub bends: Vec<DrawnBend>,
    /// Every hole, round ones first.
    pub holes: Vec<DrawnHole>,
}

fn edges(ring: &[V2]) -> impl Iterator<Item = (Point2, Point2)> + '_ {
    let p = |i: usize| Point2::new(ring[i % ring.len()][0], ring[i % ring.len()][1]);
    (0..ring.len()).map(move |i| (p(i), p(i + 1)))
}

fn bounds(ring: &[V2]) -> (V2, V2) {
    let pick = |f: fn(f64, f64) -> f64, start: f64| {
        ring.iter()
            .fold([start; 2], |m, p| [f(m[0], p[0]), f(m[1], p[1])])
    };
    (
        pick(f64::min, f64::INFINITY),
        pick(f64::max, -f64::INFINITY),
    )
}

/// Measure a flat-pattern DXF. `rows` is its bend table and `thickness` the
/// sheet's.
pub fn dxf_facts(dxf: &str, rows: &[BendRow], thickness: f64) -> Result<DxfFacts, String> {
    let drawing = read_dxf(dxf)?;
    if drawing.bends.len() != rows.len() {
        return Err(format!(
            "the DXF has {} bend lines and the bend table {} rows",
            drawing.bends.len(),
            rows.len()
        ));
    }
    let area = |r: &Vec<V2>| {
        let (lo, hi) = bounds(r);
        (hi[0] - lo[0]) * (hi[1] - lo[1])
    };
    let outer = (0..drawing.cuts.len())
        .max_by(|&i, &j| area(&drawing.cuts[i]).total_cmp(&area(&drawing.cuts[j])))
        .ok_or("the DXF has no outline")?;
    let (lo, hi) = bounds(&drawing.cuts[outer]);

    // From the bend line, which is the middle of the bend, to its edge.
    let half = |r: &BendRow| 0.5 * r.angle * (r.radius + r.k_factor * thickness);
    let Drawing {
        cuts,
        circles,
        bends,
        ..
    } = &drawing;
    let nearest = |to_line: &dyn Fn(Point2, Point2) -> f64| {
        (0..bends.len())
            .map(|i| {
                let ([ax, ay], [bx, by], _) = bends[i];
                let line = to_line(Point2::new(ax, ay), Point2::new(bx, by));
                (i, line - half(&rows[i]))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    };
    let shaped = cuts.iter().enumerate().filter(|&(i, _)| i != outer);
    let shaped = shaped.map(|(_, ring)| {
        let (lo, hi) = bounds(ring);
        DrawnHole {
            at: [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])],
            size: [hi[0] - lo[0], hi[1] - lo[1]],
            round: false,
            bend: nearest(&|a, b| {
                edges(ring)
                    .map(|(p, q)| dist_segment_segment(p, q, a, b))
                    .fold(f64::INFINITY, f64::min)
            }),
        }
    });
    let round = circles.iter().map(|&(c, r)| {
        let p = Point2::new(c[0], c[1]);
        DrawnHole {
            at: c,
            size: [2.0 * r; 2],
            round: true,
            bend: nearest(&|a, b| dist_segment_segment(p, p, a, b) - r),
        }
    });
    Ok(DxfFacts {
        size: [hi[0] - lo[0], hi[1] - lo[1]],
        holes: round.chain(shaped).collect(),
        bends: bends
            .iter()
            .map(|&(a, b, up)| DrawnBend { line: [a, b], up })
            .collect(),
    })
}
