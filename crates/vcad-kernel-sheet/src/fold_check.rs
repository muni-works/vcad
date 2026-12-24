//! Fold a finished flat-pattern DXF back up and compare it with the part.
//!
//! This is the last gate before a DXF leaves the kernel, and it is kept apart
//! from the unfolding on purpose: a mistake shared by both would cancel out.
//! It works from what a shop gets, the DXF text and the bend table, and from
//! the 3D part as a plain triangle mesh. It parses the text itself and has its
//! own bend geometry. Nothing in here may use [`crate::unfold`],
//! [`crate::silhouette()`], [`crate::poly2d`] or the panels of the model.
//!
//! The drawing is read as a shop reads it: seen from above, `BEND_UP` folds
//! toward the viewer. The caller says where on the part the drawing lies. A
//! wrong answer cannot hide a fault: the pose may only turn and move the
//! drawing, never mirror it, so the comparison just fails.
//!
//! Both directions are compared. Every point of the cut outline must land on
//! the part's surface, and every edge point of the part must be met by the
//! folded outline. The second half finds what the first cannot see: a hole in
//! the wrong place, a missing hole, a missing flange.

use crate::countersink::Countersink;
use crate::dxf::{LAYER_COUNTERSINK_BACK, LAYER_COUNTERSINK_FRONT};
use crate::edge_hole::{read_edge_hole, EdgeHole};
use std::f64::consts::{FRAC_PI_2, TAU};
use vcad_kernel_math::{Point3, Vec3};

/// One row of the bend table, in the order of the bend lines in the DXF.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BendRow {
    /// Bend angle (radians).
    pub angle: f64,
    /// Inside radius (mm).
    pub radius: f64,
    /// K-factor.
    pub k_factor: f64,
}

/// Where the drawing lies on the part: its origin and its X and Y axes, at
/// half the sheet's thickness.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawingPose {
    /// Where the drawing's origin lies.
    pub origin: Point3,
    /// The drawing's X axis on the part.
    pub x: Vec3,
    /// The drawing's Y axis on the part.
    pub y: Vec3,
}

/// How far a point may lie off (mm).
pub const FOLD_CHECK_TOL_MM: f64 = 0.1;

/// Pieces a quarter turn is divided into where the outline runs over a bend.
const QUARTER_STEPS: f64 = 32.0;

/// A step in a face lower than this is no edge of the part (mm).
const SMALL_STEP: f64 = 0.05;

/// Corners a circle in the drawing is divided into.
const CIRCLE_CORNERS: usize = 180;

/// Nearer than this there is no need to look for anything nearer (mm).
const CLOSE_ENOUGH: f64 = 1e-3;

/// A gap or web in the outline narrower than this is a fault (mm).
pub(crate) const NARROW: f64 = 0.1;

/// A sharper turn between two facets is an edge, not a curved face (radians).
const FACET_LIMIT: f64 = 0.8;

pub(crate) type V2 = [f64; 2];
pub(crate) type V3 = [f64; 3];

pub(crate) fn sub2(a: V2, b: V2) -> V2 {
    [a[0] - b[0], a[1] - b[1]]
}
pub(crate) fn dot2(a: V2, b: V2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
fn lerp2(a: V2, b: V2, t: f64) -> V2 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}
pub(crate) fn sub3(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn along3(a: V3, d: V3, t: f64) -> V3 {
    [a[0] + d[0] * t, a[1] + d[1] * t, a[2] + d[2] * t]
}
pub(crate) fn dot3(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn cross3(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// What the DXF says, as drawn.
#[derive(Default)]
pub(crate) struct Drawing {
    /// Closed cut outlines.
    pub cuts: Vec<Vec<V2>>,
    /// Round holes: centre and radius.
    pub circles: Vec<(V2, f64)>,
    /// Bend lines, and whether they fold up.
    pub bends: Vec<(V2, V2, bool)>,
    /// Engraved lines.
    pub marks: Vec<Vec<V2>>,
    /// Countersinks: middle, large radius, and whether on the side drawn.
    pub sinks: Vec<(V2, f64, bool)>,
}

impl Drawing {
    /// Every cut, circles divided into corners.
    pub(crate) fn all_cuts(&self) -> Vec<Vec<V2>> {
        let circle = |&([x, y], r): &(V2, f64)| {
            (0..CIRCLE_CORNERS)
                .map(|i| TAU * i as f64 / CIRCLE_CORNERS as f64)
                .map(|a| [x + r * a.cos(), y + r * a.sin()])
                .collect()
        };
        let circles = self.circles.iter().map(circle);
        self.cuts.iter().cloned().chain(circles).collect()
    }
}

pub(crate) fn read_dxf(text: &str) -> Result<Drawing, String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let pairs: Vec<(&str, &str)> = lines
        .chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| (c[0], c[1]))
        .collect();
    let mut drawing = Drawing::default();
    let start = pairs
        .iter()
        .position(|p| *p == ("2", "ENTITIES"))
        .ok_or("the DXF has no entities")?;
    let mut i = start + 1;
    while i < pairs.len() {
        let kind = pairs[i].1;
        let end = (i + 1..pairs.len())
            .find(|&k| pairs[k].0 == "0")
            .unwrap_or(pairs.len());
        let body = &pairs[i + 1..end];
        let numbers = |code: &str| -> Result<Vec<f64>, String> {
            body.iter()
                .filter(|p| p.0 == code)
                .map(|p| p.1.parse().map_err(|_| format!("bad number {}", p.1)))
                .collect()
        };
        let layer = body.iter().find(|p| p.0 == "8").map_or("", |p| p.1);
        match (kind, layer) {
            ("LWPOLYLINE", "CUT") => {
                let (x, y) = (numbers("10")?, numbers("20")?);
                if x.len() != y.len() || x.len() < 3 {
                    return Err("a cut outline is incomplete".into());
                }
                drawing
                    .cuts
                    .push(x.into_iter().zip(y).map(|(x, y)| [x, y]).collect());
            }
            ("CIRCLE", "CUT" | LAYER_COUNTERSINK_FRONT | LAYER_COUNTERSINK_BACK) => {
                let one = |code| {
                    numbers(code)?
                        .first()
                        .copied()
                        .ok_or("a circle is cut short".to_string())
                };
                let (x, y, r) = (one("10")?, one("20")?, one("40")?);
                if r.is_nan() || r <= 0.0 {
                    return Err(format!("a circle has the radius {r}"));
                }
                match layer {
                    "CUT" => drawing.circles.push(([x, y], r)),
                    _ => drawing
                        .sinks
                        .push(([x, y], r, layer == LAYER_COUNTERSINK_FRONT)),
                }
            }
            ("LWPOLYLINE", "ENGRAVE") => {
                let (x, y) = (numbers("10")?, numbers("20")?);
                drawing
                    .marks
                    .push(x.into_iter().zip(y).map(|(x, y)| [x, y]).collect());
            }
            ("LINE", "BEND_UP" | "BEND_DOWN") => {
                let one = |code| {
                    numbers(code)?
                        .first()
                        .copied()
                        .ok_or("a bend line is cut short".to_string())
                };
                drawing.bends.push((
                    [one("10")?, one("20")?],
                    [one("11")?, one("21")?],
                    layer == "BEND_UP",
                ));
            }
            (_, "CUT" | "BEND_UP" | "BEND_DOWN") => {
                return Err(format!("{kind} on layer {layer} is not understood"));
            }
            _ => {}
        }
        i = end;
    }
    Ok(drawing)
}

/// A bend, in the drawing.
struct Fold {
    a: V2,
    /// Along the line, and across it.
    u: V2,
    n: V2,
    length: f64,
    /// Width of the strip that becomes the bend.
    width: f64,
    angle: f64,
    /// Middle of the sheet in the bend.
    mean_radius: f64,
    up: bool,
}

impl Fold {
    fn across(&self, p: V2) -> f64 {
        dot2(sub2(p, self.a), self.n)
    }
    fn in_strip(&self, p: V2) -> bool {
        let s = dot2(sub2(p, self.a), self.u);
        s > -0.02 && s < self.length + 0.02 && self.across(p).abs() < 0.5 * self.width - 1e-7
    }

    /// Bend the sheet here. `side` is the side of the line (`+1` along `n`)
    /// that moves. A point `in_strip` is rolled up part of the way, any other
    /// one turns with the flat behind the bend, even if it reaches over the
    /// strip's edge beside a relief notch.
    fn bend(&self, p: V3, side: f64, in_strip: bool) -> V3 {
        let m = [self.n[0] * side, self.n[1] * side];
        // Distance past the edge of the strip on the side that stays.
        let d = dot2(sub2([p[0], p[1]], self.a), m) + 0.5 * self.width;
        let part = if in_strip { d / self.width } else { 1.0 };
        let turn = self.angle * part;
        let beyond = d - self.width * part;
        // The bend's axis is on the side the sheet turns to.
        let z = if self.up { 1.0 } else { -1.0 };
        let height = p[2] * z;
        let r = self.mean_radius - height;
        let out = r * turn.sin() + beyond * turn.cos();
        let rise = self.mean_radius - r * turn.cos() + beyond * turn.sin();
        [p[0] + m[0] * (out - d), p[1] + m[1] * (out - d), rise * z]
    }
}

/// Where the outline runs back along itself closer than [`NARROW`]: a slit or
/// web no cutter can make, and always a fault of the drawing. Folding does not
/// show it, both its sides land on the part.
fn narrow_place(outline: &[V2]) -> Option<V2> {
    let n = outline.len();
    let edge = |i: usize| (outline[i % n], outline[(i + 1) % n]);
    for i in 0..n {
        let (a, b) = edge(i);
        let d = sub2(b, a);
        let length = dot2(d, d).sqrt();
        if length < 5.0 * NARROW {
            continue;
        }
        let u = [d[0] / length, d[1] / length];
        for j in 0..n {
            let (p, q) = edge(j);
            let e = sub2(q, p);
            // Side by side, in opposite directions.
            if j == i || dot2(e, u) > -0.99 * dot2(e, e).sqrt() {
                continue;
            }
            let (s, t) = (dot2(sub2(p, a), u), dot2(sub2(q, a), u));
            let (from, to) = (t.max(0.0), s.min(length));
            if to - from < 5.0 * NARROW {
                continue;
            }
            let at = |x: f64| lerp2(p, q, (x - s) / (t - s));
            let mid = at(0.5 * (from + to));
            let off = sub2(mid, a);
            if (off[0] * u[1] - off[1] * u[0]).abs() < NARROW {
                return Some(mid);
            }
        }
    }
    None
}

/// A flat region of the drawing between bends: the pieces of the outline
/// around it, in order. Each ends at a bend line, where the next one goes on.
type Pieces = Vec<Vec<V2>>;

pub(crate) fn contains(poly: &[V2], p: V2) -> bool {
    let mut inside = false;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
        {
            inside = !inside;
        }
    }
    inside
}

/// Cut the outline along the bend lines. Each line meets the outline at both
/// ends; between those places the outline belongs to one region.
///
/// Returns the regions and, for each bend, the region on its `-n` and `+n`
/// side.
fn regions(outline: &[V2], folds: &[Fold]) -> Result<(Vec<Pieces>, Vec<[usize; 2]>), String> {
    let n = outline.len();
    if folds.is_empty() {
        let closed = (0..=n).map(|i| outline[i % n]).collect();
        return Ok((vec![vec![closed]], Vec::new()));
    }
    // Where the outline crosses: (edge, along it, bend, end of the bend).
    let mut breaks: Vec<(usize, f64, usize, usize)> = Vec::new();
    for (b, f) in folds.iter().enumerate() {
        let mut best = [None::<(f64, usize, f64)>; 2];
        for i in 0..n {
            let (p, q) = (outline[i], outline[(i + 1) % n]);
            let (dp, dq) = (f.across(p), f.across(q));
            if (dp >= 0.0) == (dq >= 0.0) {
                continue;
            }
            let t = dp / (dp - dq);
            let s = dot2(sub2(lerp2(p, q, t), f.a), f.u);
            for (end, off) in [s.abs(), (s - f.length).abs()].into_iter().enumerate() {
                if best[end].is_none_or(|x| off < x.0) {
                    best[end] = Some((off, i, t));
                }
            }
        }
        for (end, hit) in best.into_iter().enumerate() {
            let Some((_, i, t)) = hit else {
                return Err(format!("bend line {b} does not cross the outline"));
            };
            breaks.push((i, t, b, end));
        }
    }
    breaks.sort_by(|x, y| (x.0, x.1).partial_cmp(&(y.0, y.1)).expect("finite"));
    let count = breaks.len();
    let place = |b: usize, end: usize| {
        breaks
            .iter()
            .position(|x| (x.2, x.3) == (b, end))
            .expect("both ends are in the list")
    };
    // Arc k runs from break k to break k+1.
    let arc = |k: usize| -> Vec<V2> {
        let (from, to) = (breaks[k], breaks[(k + 1) % count]);
        let at = |x: (usize, f64, usize, usize)| lerp2(outline[x.0], outline[(x.0 + 1) % n], x.1);
        let corners = if from.0 == to.0 && to.1 >= from.1 {
            0
        } else {
            (to.0 + n - from.0 - 1) % n + 1
        };
        let mut points = vec![at(from)];
        points.extend((1..=corners).map(|s| outline[(from.0 + s) % n]));
        points.push(at(to));
        points
    };
    // At its end an arc jumps along the bend line to the line's other end.
    let mut region_of = vec![usize::MAX; count];
    let mut found: Vec<Pieces> = Vec::new();
    for first in 0..count {
        if region_of[first] != usize::MAX {
            continue;
        }
        let mut pieces = Vec::new();
        let mut k = first;
        while region_of[k] == usize::MAX {
            region_of[k] = found.len();
            pieces.push(arc(k));
            let (_, _, b, end) = breaks[(k + 1) % count];
            k = place(b, 1 - end);
        }
        found.push(pieces);
    }
    if found.len() != folds.len() + 1 {
        return Err(format!(
            "{} bend lines divide the outline into {} pieces",
            folds.len(),
            found.len()
        ));
    }
    let sides = (0..folds.len())
        .map(|b| {
            let k = place(b, 0);
            let (before, after) = (region_of[(k + count - 1) % count], region_of[k]);
            let (i, _, _, _) = breaks[k];
            // The outline crosses toward +n if the next corner is there.
            if folds[b].across(outline[(i + 1) % n]) >= 0.0 {
                [before, after]
            } else {
                [after, before]
            }
        })
        .collect();
    Ok((found, sides))
}

fn segment_distance(p: V3, a: V3, b: V3) -> f64 {
    let d = sub3(b, a);
    let l = dot3(d, d);
    let t = if l > 0.0 {
        (dot3(sub3(p, a), d) / l).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let e = sub3(p, along3(a, d, t));
    dot3(e, e).sqrt()
}

fn triangle_distance(p: V3, [a, b, c]: [V3; 3]) -> f64 {
    let normal = cross3(sub3(b, a), sub3(c, a));
    let l = dot3(normal, normal);
    if l > 0.0 {
        let inside = [(a, b), (b, c), (c, a)]
            .iter()
            .all(|&(q, r)| dot3(cross3(sub3(r, q), sub3(p, q)), normal) >= 0.0);
        if inside {
            return dot3(sub3(p, a), normal).abs() / l.sqrt();
        }
    }
    segment_distance(p, a, b)
        .min(segment_distance(p, b, c))
        .min(segment_distance(p, c, a))
}

/// Things in space that can be asked for the nearest one, up to a distance.
struct Near<const N: usize> {
    items: Vec<[V3; N]>,
    boxes: Vec<(V3, V3)>,
    distance: fn(V3, [V3; N]) -> f64,
    /// The nearest one of the last question, likely this one's too.
    last: std::cell::Cell<usize>,
}

impl<const N: usize> Near<N> {
    fn new(items: Vec<[V3; N]>, distance: fn(V3, [V3; N]) -> f64) -> Self {
        let boxes = items
            .iter()
            .map(|t| {
                let (mut lo, mut hi) = (t[0], t[0]);
                for p in t {
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
                (lo, hi)
            })
            .collect();
        Self {
            items,
            boxes,
            distance,
            last: Default::default(),
        }
    }

    fn to(&self, p: V3) -> f64 {
        self.to_those(p, |_| true)
    }

    /// Distance to the nearest item that `counts`.
    fn to_those(&self, p: V3, counts: impl Fn(usize) -> bool) -> f64 {
        let last = self.last.get();
        let mut best = match self.items.get(last) {
            Some(item) if counts(last) => (self.distance)(p, *item),
            _ => f64::INFINITY,
        };
        for (i, (item, (lo, hi))) in self.items.iter().zip(&self.boxes).enumerate() {
            if best < CLOSE_ENOUGH {
                break;
            }
            let gap = (0..3)
                .map(|k| (lo[k] - p[k]).max(p[k] - hi[k]).max(0.0))
                .fold(0.0, f64::max);
            if gap < best && counts(i) {
                let d = (self.distance)(p, *item);
                if d < best {
                    best = d;
                    self.last.set(i);
                }
            }
        }
        best
    }
}

/// Corners of the part that lie on a real edge: not inside a face, and not on
/// a step too small to matter, like the lip where a bend meets its flat.
fn edge_points(triangles: &[[V3; 3]]) -> Vec<V3> {
    // At each corner: the triangles there, with double their area and normal.
    type Around = Vec<(f64, V3, usize)>;
    let mut at: std::collections::BTreeMap<[i64; 3], (V3, Around)> = Default::default();
    for (i, t) in triangles.iter().enumerate() {
        let normal = cross3(sub3(t[1], t[0]), sub3(t[2], t[0]));
        let l = dot3(normal, normal).sqrt();
        if l < 1e-9 {
            continue;
        }
        let normal = normal.map(|x| x / l);
        for p in t {
            let key = p.map(|x| (x * 1e3).round() as i64);
            at.entry(key)
                .or_insert((*p, Vec::new()))
                .1
                .push((l, normal, i));
        }
    }
    at.into_values()
        .filter(|(_, around)| {
            let (_, main, _) = around
                .iter()
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .expect("at least one triangle");
            around.iter().any(|(_, normal, i)| {
                let h = triangles[*i].map(|p| dot3(p, *main));
                let step = h[0].max(h[1]).max(h[2]) - h[0].min(h[1]).min(h[2]);
                dot3(*normal, *main) < 0.5 && step > SMALL_STEP
            })
        })
        .map(|(p, _)| p)
        .collect()
}

#[derive(Clone, Copy)]
pub(crate) struct Facet {
    pub(crate) corners: [V3; 3],
    middle: V3,
    pub(crate) normal: V3,
    pub(crate) area: f64,
    /// Longest side.
    longest: f64,
    /// How far the normal may be off, with corners a small step out (radians).
    doubt: f64,
}

/// The patch with the narrow facets between its own, which can't be judged on
/// their own. `on_wall` tells where a cut wall of the sheet is.
fn whole_patch(patch: &[Facet], triangles: &[[V3; 3]], on_wall: impl Fn(V3) -> bool) -> Vec<Facet> {
    let sides = |f: &Facet| {
        let k = f.corners.map(corner_key);
        [[k[0], k[1]], [k[1], k[2]], [k[2], k[0]]].map(|[a, b]| [a.min(b), a.max(b)])
    };
    let narrow = |f: &Facet| 2.0 * f.area <= SMALL_STEP * f.longest;
    let mut left: Vec<Facet> = facets(triangles, 0.0);
    left.retain(|f| narrow(f) && !on_wall(f.middle));
    let mut all = patch.to_vec();
    let mut own: std::collections::BTreeSet<_> = patch.iter().flat_map(sides).collect();
    loop {
        let (more, rest): (Vec<Facet>, Vec<Facet>) = left
            .into_iter()
            .partition(|f| sides(f).iter().any(|s| own.contains(s)));
        if more.is_empty() {
            return all;
        }
        own.extend(more.iter().flat_map(sides));
        all.extend(more);
        left = rest;
    }
}

/// Every facet that is not narrower than `least` (mm).
fn facets(triangles: &[[V3; 3]], least: f64) -> Vec<Facet> {
    let sized = |t: &[V3; 3]| {
        let sides = [sub3(t[1], t[0]), sub3(t[2], t[1]), sub3(t[0], t[2])];
        let normal = cross3(sides[0], sides[1]);
        let double_area = dot3(normal, normal).sqrt();
        let longest = sides.map(|s| dot3(s, s)).into_iter().fold(0.0, f64::max);
        if double_area <= least.max(1e-6) * longest.sqrt() {
            return None;
        }
        let middle = [0, 1, 2].map(|k| (t[0][k] + t[1][k] + t[2][k]) / 3.0);
        Some(Facet {
            corners: *t,
            middle,
            normal: normal.map(|x| x / double_area),
            area: 0.5 * double_area,
            longest: longest.sqrt(),
            doubt: SMALL_STEP * longest.sqrt() / double_area,
        })
    };
    triangles.iter().filter_map(sized).collect()
}

/// How far a facet and the one on the sheet's other face may be from parallel
/// (radians): in a bend their facets need not line up.
const OPPOSITE: f64 = 0.45;

/// How far a countersink's facets may lie off it (mm).
const SINK_TOL: f64 = 0.03;

/// How many places of a kind are listed in an error.
const LISTED: usize = 12;

pub(crate) fn corner_key(p: V3) -> [i64; 3] {
    p.map(|x| (x * 1e3).round() as i64)
}

/// Middle of the box around some points.
pub(crate) fn centre(points: &[V3]) -> V3 {
    [0, 1, 2].map(|k| {
        let lo = points.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
        let hi = points
            .iter()
            .map(|p| p[k])
            .fold(f64::NEG_INFINITY, f64::max);
        0.5 * (lo + hi) + 0.0
    })
}

/// Facets that hang together by their corners.
fn patches(facets: &[Facet]) -> Vec<Vec<Facet>> {
    let mut at: std::collections::BTreeMap<[i64; 3], Vec<usize>> = Default::default();
    for (i, f) in facets.iter().enumerate() {
        for p in f.corners {
            at.entry(corner_key(p)).or_default().push(i);
        }
    }
    let mut seen = vec![false; facets.len()];
    let mut all = Vec::new();
    for first in 0..facets.len() {
        if std::mem::replace(&mut seen[first], true) {
            continue;
        }
        let mut patch = vec![first];
        let mut next = 0;
        while let Some(&i) = patch.get(next) {
            next += 1;
            for p in facets[i].corners {
                for &j in &at[&corner_key(p)] {
                    if !std::mem::replace(&mut seen[j], true) {
                        patch.push(j);
                    }
                }
            }
        }
        all.push(patch.into_iter().map(|i| facets[i]).collect());
    }
    all
}

/// What is wrong with facets that are neither a face of the sheet nor a wall
/// cut straight through it: holes that stop short, with the metal left behind
/// them, and slopes.
fn not_through(wrong: &[Vec<Facet>], triangles: &[[V3; 3]]) -> String {
    let (mut short, mut sloped) = (Vec::new(), Vec::new());
    for patch in wrong {
        let corners: Vec<V3> = patch.iter().flat_map(|f| f.corners).collect();
        let [x, y, z] = centre(&corners);
        let place = format!("({x:.2}, {y:.2}, {z:.2})");
        let floor = patch[0];
        let level = patch.iter().all(|f| dot3(f.normal, floor.normal) > 0.999);
        match metal_behind(&floor, triangles).filter(|_| level) {
            Some(left) => short.push(format!("{left:.2} mm left at {place}")),
            None => sloped.push(place),
        }
    }
    let list = |places: &[String]| {
        let more = places.len().saturating_sub(LISTED);
        let text = places[..places.len() - more].join(", ");
        match more {
            0 => text,
            _ => format!("{text} and {more} more"),
        }
    };
    let mut said = Vec::new();
    if !short.is_empty() {
        said.push(format!(
            "{} hole(s) or pocket(s) don't go through: {}",
            short.len(),
            list(&short)
        ));
    }
    if !sloped.is_empty() {
        said.push(format!(
            "{} countersink(s), chamfer(s) or other sloped cut(s): {}",
            sloped.len(),
            list(&sloped)
        ));
    }
    format!(
        "{}. A flat pattern only has cuts straight through the sheet",
        said.join("; ")
    )
}

/// How much metal is behind a facet, if it ends in a face parallel to it (mm).
fn metal_behind(f: &Facet, triangles: &[[V3; 3]]) -> Option<f64> {
    let mut nearest: Option<(f64, bool)> = None;
    for [a, b, c] in triangles {
        let n = cross3(sub3(*b, *a), sub3(*c, *a));
        let size = dot3(n, n).sqrt();
        let facing = dot3(n, f.normal);
        if size < 1e-9 || facing.abs() < 1e-6 * size {
            continue;
        }
        let depth = -dot3(sub3(*a, f.middle), n) / facing;
        if depth < 1e-4 || nearest.is_some_and(|(d, _)| d <= depth) {
            continue;
        }
        let hit = along3(f.middle, f.normal, -depth);
        let inside = [(a, b), (b, c), (c, a)]
            .iter()
            .all(|(p, q)| dot3(cross3(sub3(**q, **p), sub3(hit, **p)), n) >= -1e-9 * size);
        if inside {
            nearest = Some((depth, facing < -0.999 * size));
        }
    }
    nearest.and_then(|(depth, parallel)| parallel.then_some(depth))
}

/// How far the part's own facets cut the corner in each bend (mm), measured on
/// the facets that lie on the folded bend and on nothing else: a hole's or a
/// countersink's coarse facets say nothing about the bends.
fn facet_depths(
    folded: &[Vec<Folded>],
    folds: &[Fold],
    thickness: f64,
    onto: &dyn Fn(V3) -> V3,
    triangles: &[[V3; 3]],
) -> Vec<f64> {
    let depth = |(b, fold): (usize, &Fold)| {
        // Points on the bend's axis: from the sheet toward the side it turns to.
        let toward = if fold.up { 1.0 } else { -1.0 } * fold.mean_radius / thickness;
        let places = folded.iter().flatten().filter(|p| p.2 == Some(b));
        let mut centres = places.map(|(_, [top, bottom], _)| {
            let (top, bottom) = (onto(*top), onto(*bottom));
            let middle = along3(bottom, sub3(top, bottom), 0.5);
            along3(middle, sub3(top, bottom), toward)
        });
        let Some(from) = centres.next() else {
            return 0.0;
        };
        let along = centres
            .map(|c| sub3(c, from))
            .max_by(|p, q| dot3(*p, *p).total_cmp(&dot3(*q, *q)))
            .unwrap_or([0.0; 3]);
        let length = dot3(along, along).sqrt();
        if length < 1e-6 {
            return 0.0;
        }
        let along = along.map(|x| x / length);
        let to_axis = |p: V3| {
            let d = sub3(p, from);
            let d = along3(d, along, -dot3(d, along));
            dot3(d, d).sqrt()
        };
        let mut deepest = 0.0f64;
        for t in triangles {
            let normal = cross3(sub3(t[1], t[0]), sub3(t[2], t[0]));
            if dot3(normal, along).abs() > 0.1 * dot3(normal, normal).sqrt() {
                // The end of the bend, where the sheet's edge shows.
                continue;
            }
            let corners = t.map(to_axis);
            for r in [-0.5, 0.5].map(|h| fold.mean_radius + h * thickness) {
                if corners.iter().any(|c| (c - r).abs() > SMALL_STEP) {
                    continue;
                }
                let sides = [0, 1, 2].map(|k| lerp3(t[k], t[(k + 1) % 3], 0.5));
                let depth = sides
                    .map(|m| r - to_axis(m))
                    .into_iter()
                    .fold(0.0, f64::max);
                if depth < r * (1.0 - (0.5 * FACET_LIMIT).cos()) {
                    deepest = deepest.max(depth);
                }
            }
        }
        deepest
    };
    folds.iter().enumerate().map(depth).collect()
}

fn lerp3(a: V3, b: V3, t: f64) -> V3 {
    along3(a, sub3(b, a), t)
}

/// Fold the DXF up and compare it with the part, given as triangles.
///
/// `thickness` is the sheet's, `bends` has one row per bend line in the order
/// of the DXF. Returns the largest distance found (mm), or why the flat does
/// not give the part.
pub fn check_dxf_folds_onto_part(
    dxf: &str,
    bends: &[BendRow],
    thickness: f64,
    pose: DrawingPose,
    part: &[[Point3; 3]],
    tolerance: f64,
) -> Result<f64, String> {
    check(dxf, bends, thickness, pose, part, tolerance, None).map(|c| c.off)
}

/// A place in the drawing, and whether it is on the side drawn.
type Place = ([f64; 2], bool);

/// What [`check_dxf_folds_onto_solid`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct SolidCheck {
    /// Largest distance between the folded DXF and the part (mm).
    pub off: f64,
    /// Holes and grooves in the sheet's edge, between its two faces. They don't
    /// change what is cut, so they are not in the DXF.
    pub edge_holes: Vec<EdgeHole>,
    /// Where each countersink given is in the drawing, and whether it is on the
    /// side that the drawing shows.
    pub countersinks: Vec<Place>,
}

/// [`check_dxf_folds_onto_part`] for a closed solid that anyone may have cut
/// into. Every facet must also be a face of the sheet or a cut straight through
/// it, so a countersink, chamfer or pocket is never left out without a word. Only holes
/// in the sheet's edge are let through, and they are named, and the
/// `countersinks` given, each of which has to be there.
pub fn check_dxf_folds_onto_solid(
    dxf: &str,
    bends: &[BendRow],
    thickness: f64,
    pose: DrawingPose,
    part: &[[Point3; 3]],
    tolerance: f64,
    countersinks: &[Countersink],
) -> Result<SolidCheck, String> {
    check(
        dxf,
        bends,
        thickness,
        pose,
        part,
        tolerance,
        Some(countersinks),
    )
}

fn check(
    dxf: &str,
    bends: &[BendRow],
    thickness: f64,
    pose: DrawingPose,
    part: &[[Point3; 3]],
    tolerance: f64,
    solid: Option<&[Countersink]>,
) -> Result<SolidCheck, String> {
    let drawing = read_dxf(dxf)?;
    if drawing.bends.len() != bends.len() {
        return Err(format!(
            "the DXF has {} bend lines and the bend table {} rows",
            drawing.bends.len(),
            bends.len()
        ));
    }
    let cuts = drawing.all_cuts();
    let area = |p: &[V2]| {
        (0..p.len())
            .map(|i| {
                let (a, b) = (p[i], p[(i + 1) % p.len()]);
                a[0] * b[1] - a[1] * b[0]
            })
            .sum::<f64>()
            .abs()
    };
    let outer = (0..cuts.len())
        .max_by(|&a, &b| area(&cuts[a]).total_cmp(&area(&cuts[b])))
        .ok_or("the DXF has no cut outline")?;
    if let Some(p) = cuts.iter().find_map(|c| narrow_place(c)) {
        return Err(format!(
            "the outline has a gap narrower than {NARROW} mm at ({:.2}, {:.2})",
            p[0], p[1]
        ));
    }
    let folds = drawing
        .bends
        .iter()
        .zip(bends)
        .enumerate()
        .map(|(i, (&(a, b, up), row))| {
            let d = sub2(b, a);
            let length = dot2(d, d).sqrt();
            let width = row.angle * (row.radius + row.k_factor * thickness);
            if !(length > 1e-6 && width > 1e-9) {
                return Err(format!("bend {i} has no size"));
            }
            let u = [d[0] / length, d[1] / length];
            Ok(Fold {
                a,
                u,
                n: [-u[1], u[0]],
                length,
                width,
                angle: row.angle,
                mean_radius: row.radius + 0.5 * thickness,
                up,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let (flats, sides) = regions(&cuts[outer], &folds)?;
    let holes: Vec<&Vec<V2>> = (0..cuts.len())
        .filter(|&i| i != outer)
        .map(|i| &cuts[i])
        .collect();

    let v3 = |v: Vec3| [v.x, v.y, v.z];
    let (x, y) = (v3(pose.x), v3(pose.y));
    let z = cross3(x, y);
    let square = [dot3(x, x) - 1.0, dot3(y, y) - 1.0, dot3(x, y)];
    if square.iter().any(|e| e.abs() > 1e-6) {
        return Err("the drawing's axes on the part are not square".into());
    }
    let o = [pose.origin.x, pose.origin.y, pose.origin.z];
    let onto = |p: V3| along3(along3(along3(o, x, p[0]), y, p[1]), z, p[2]);

    let triangles: Vec<[V3; 3]> = part.iter().map(|t| t.map(|p| [p.x, p.y, p.z])).collect();
    let corners = edge_points(&triangles);

    let sinks = solid.unwrap_or_default();
    let mut facets = if solid.is_some() {
        // Not those as narrow as the lip at a bend.
        facets(&triangles, SMALL_STEP)
    } else {
        Vec::new()
    };
    // Facets of the countersinks are neither faces nor cut walls.
    let mut found = vec![0.0; sinks.len()];
    let mut drilled = std::collections::BTreeSet::new();
    facets.retain(|f| {
        let Some(i) = sinks.iter().position(|s| lies_in(s, f)) else {
            return true;
        };
        found[i] += f.area;
        drilled.extend(f.corners.map(corner_key));
        false
    });
    if let Some(i) = (0..sinks.len()).find(|&i| found[i] < 0.9 * sinks[i].area()) {
        let at = sinks[i].at;
        return Err(format!(
            "the countersink at ({:.2}, {:.2}, {:.2}) is not all there",
            at.x, at.y, at.z
        ));
    }
    let normals: Vec<V3> = triangles
        .iter()
        .map(|t| {
            let n = cross3(sub3(t[1], t[0]), sub3(t[2], t[0]));
            let size = dot3(n, n).sqrt().max(1e-12);
            n.map(|x| x / size)
        })
        .collect();
    let surface = Near::new(triangles.clone(), triangle_distance);

    // Every facet of a sheet is a face, with the other face one thickness
    // behind it, or the wall of a cut. These are not faces: middle, and how
    // far off.
    let judged: Vec<(Facet, f64)> = facets
        .into_iter()
        .map(|f| {
            // The other face looks the other way. Without that, a round hole
            // in the edge has facets that seem to be faces: one thickness
            // away there is a face, only not parallel to them.
            let most = -(OPPOSITE + f.doubt).min(FRAC_PI_2).cos();
            let opposite = |i: usize| dot3(normals[i], f.normal) < most;
            let behind = |side: f64| {
                let across = along3(f.middle, f.normal, side * thickness);
                let p = Point3::new(across[0], across[1], across[2]);
                // Across from a countersink the other face is missing.
                let sunk = sinks.iter().any(|s| {
                    let (deep, out) = s.place(p);
                    let turned = Vec3::new(f.normal[0], f.normal[1], f.normal[2]).dot(s.normal);
                    turned < -0.999 && deep.abs() <= tolerance && out <= 0.5 * s.width + tolerance
                });
                match sunk {
                    true => 0.0,
                    false => surface.to_those(across, opposite),
                }
            };
            (f, behind(-1.0).min(behind(1.0)))
        })
        .collect();

    // Any region may be the one that stays put. It is one whose own corners
    // lie on the part without folding anything.
    let lying: Vec<f64> = flats
        .iter()
        .map(|pieces| {
            let corners = pieces.iter().flatten();
            corners
                .filter(|&&p| !folds.iter().any(|f| f.in_strip(p)))
                .map(|p| surface.to(onto([p[0], p[1], 0.5 * thickness])))
                .fold(0.0, f64::max)
        })
        .collect();
    let nearest = lying.iter().copied().fold(f64::INFINITY, f64::min);

    let mut best: Option<(f64, String, Vec<EdgeHole>, Vec<Place>)> = None;
    for base in (0..flats.len()).filter(|&b| lying[b] <= nearest + tolerance) {
        let folded = fold_up(&flats, &holes, &sides, &folds, base, thickness)?;
        let allowed = facet_depths(&folded, &folds, thickness, &onto, &triangles);
        let coarsest = allowed.iter().copied().fold(0.0, f64::max);
        // The through hole ends below the face where it is countersunk.
        let in_sink = |p: V3| {
            let p = Point3::new(p[0], p[1], p[2]);
            sinks.iter().any(|s| {
                let (deep, out) = s.place(p);
                deep.abs() <= tolerance && (out - 0.5 * s.hole).abs() <= tolerance
            })
        };
        let mut worst = (0.0, String::new());
        for ring in &folded {
            for (flat, faces, strip) in ring {
                let coarse = strip.map_or(0.0, |b| allowed[b]);
                for p in faces {
                    let d = surface.to(onto(*p)) - coarse;
                    if d > worst.0 && !in_sink(onto(*p)) {
                        worst = (
                            d,
                            format!(
                                "the outline at ({:.2}, {:.2}) lands {d:.2} mm off the part",
                                flat[0], flat[1]
                            ),
                        );
                    }
                }
            }
            if best.as_ref().is_some_and(|b| worst.0 >= b.0) {
                break;
            }
        }
        if best.as_ref().is_some_and(|b| worst.0 >= b.0) {
            continue;
        }
        let mut edges = Vec::new();
        let mut walls = Vec::new();
        for ring in &folded {
            for two in ring.windows(2) {
                let (a, b) = (two[0].1, two[1].1);
                walls.push([onto(a[0]), onto(b[0]), onto(b[1])]);
                walls.push([onto(a[0]), onto(b[1]), onto(a[1])]);
                edges.push([onto(a[0]), onto(b[0])]);
                edges.push([onto(a[1]), onto(b[1])]);
                edges.push([onto(a[0]), onto(a[1])]);
            }
        }
        let edges = Near::new(edges, |p, [a, b]| segment_distance(p, a, b));
        let walls = Near::new(walls, triangle_distance);
        let mut most = 0.0f64;
        let (mut odd, mut faces) = (Vec::new(), Vec::new());
        for (f, off) in &judged {
            let wall = walls.to(f.middle) - coarsest;
            if *off > tolerance {
                let d = (off - 2.0 * coarsest).min(wall);
                if d > tolerance {
                    odd.push(*f);
                    continue;
                }
                most = most.max(d);
            }
            // A web as wide as the sheet is thick has walls that look like
            // faces.
            if wall > tolerance {
                faces.push(f.corners);
            }
        }
        let faces = Near::new(faces, triangle_distance);
        let (mut edge_holes, mut drilled) = (Vec::new(), drilled.clone());
        let mut wrong: Vec<Vec<Facet>> = Vec::new();
        for patch in patches(&odd) {
            let corners = || patch.iter().flat_map(|f| f.corners);
            let opens = |p: V3| walls.to(p) - coarsest <= tolerance;
            if !corners().any(opens) || corners().any(|p| faces.to(p) <= tolerance) {
                wrong.push(patch);
            } else {
                edge_holes.push(read_edge_hole(
                    &whole_patch(&patch, &triangles, opens),
                    opens,
                ));
                drilled.extend(corners().map(corner_key));
            }
        }
        for c in &corners {
            let p = Point3::new(c[0], c[1], c[2]);
            let sunk = sinks.iter().any(|s| s.off(p) <= SINK_TOL);
            if sunk || drilled.contains(&corner_key(*c)) {
                continue;
            }
            let d = edges.to(*c);
            if d > worst.0 {
                worst = (
                    d,
                    format!(
                        "the part's edge at ({:.2}, {:.2}, {:.2}) is {d:.2} mm from the folded flat",
                        c[0], c[1], c[2]
                    ),
                );
            }
        }
        if !wrong.is_empty() {
            // Said first: whatever else is off follows from it. Always over
            // the limit.
            worst = (
                worst.0.max(2.0 * tolerance),
                not_through(&wrong, &triangles),
            );
        } else if most > worst.0 {
            worst.0 = most;
        }
        let mut drawn = Vec::new();
        for s in sinks {
            match through_hole(s, &folded[..], &onto, tolerance) {
                Some(place) => drawn.push(place),
                None if worst.0 > tolerance => {}
                None => {
                    worst = (
                        2.0 * tolerance,
                        format!(
                            "the countersink at ({:.2}, {:.2}, {:.2}) has no through hole of {:.2} \
                             in the flat",
                            s.at.x, s.at.y, s.at.z, s.hole
                        ),
                    );
                }
            }
        }
        if best.as_ref().is_none_or(|b| worst.0 < b.0) {
            best = Some((worst.0, worst.1, edge_holes, drawn));
        }
    }
    let (off, why, edge_holes, countersinks) = best.ok_or("nothing to compare")?;
    if off > tolerance {
        return Err(format!("{why} (limit {tolerance:.2} mm)"));
    }
    Ok(SolidCheck {
        off,
        edge_holes,
        countersinks,
    })
}

/// Whether a facet is a piece of the countersink: of its cone or of the bore
/// above it, open toward the axis.
fn lies_in(s: &Countersink, f: &Facet) -> bool {
    let points = f.corners.map(|[x, y, z]| Point3::new(x, y, z));
    if points.iter().any(|p| s.off(*p) > SINK_TOL) {
        return false;
    }
    let normal = Vec3::new(f.normal[0], f.normal[1], f.normal[2]);
    let up = normal.dot(s.normal);
    let depths = points.map(|p| s.place(p).0);
    let in_bore = depths.iter().all(|d| *d <= s.sunk + SINK_TOL);
    let in_cone = depths.iter().all(|d| *d >= s.sunk - SINK_TOL);
    let [x, y, z] = f.middle;
    let d = Point3::new(x, y, z) - s.at;
    let outward = d - s.normal * d.dot(s.normal);
    let slope = (0.5 * s.angle).sin();
    normal.dot(outward) < 0.0
        && (in_bore && up.abs() < 0.05 || in_cone && (up - slope).abs() < 0.05)
}

/// The through hole of a countersink in the folded flat: its middle in the
/// drawing, and whether the countersink is on the side drawn.
fn through_hole(
    s: &Countersink,
    folded: &[Vec<Folded>],
    onto: &dyn Fn(V3) -> V3,
    tolerance: f64,
) -> Option<Place> {
    let place = |p: V3| {
        let [x, y, z] = onto(p);
        s.place(Point3::new(x, y, z))
    };
    folded.iter().find_map(|ring| {
        let around = |p: V3| (place(p).1 - 0.5 * s.hole).abs() <= tolerance;
        if !ring
            .iter()
            .all(|(_, two, _)| two.iter().all(|p| around(*p)))
        {
            return None;
        }
        let (_, [top, bottom], _) = ring[0];
        let (top, bottom) = (place(top).0.abs(), place(bottom).0.abs());
        let range = |k: usize| {
            let x = ring.iter().map(|(flat, _, _)| flat[k]);
            let (lo, hi) = x.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
                (lo.min(x), hi.max(x))
            });
            0.5 * (lo + hi)
        };
        (top.min(bottom) <= tolerance).then(|| ([range(0), range(1)], top < bottom))
    })
}

/// That a finished DXF has the cuts and bends of the one that was checked, and
/// on its countersink layers exactly these: middle, large diameter, and
/// whether on the side drawn.
pub(crate) fn same_with_countersinks(
    checked: &str,
    finished: &str,
    sinks: &[([f64; 2], f64, bool)],
) -> Result<(), String> {
    let (a, b) = (read_dxf(checked)?, read_dxf(finished)?);
    if a.cuts != b.cuts || a.circles != b.circles || a.bends != b.bends || a.marks != b.marks {
        return Err("adding the countersinks changed the cuts in the DXF".into());
    }
    let same = |&(at, r, front): &(V2, f64, bool), &(to, width, side): &([f64; 2], f64, bool)| {
        let d = sub2(at, to);
        front == side
            && dot2(d, d).sqrt() <= CLOSE_ENOUGH
            && (2.0 * r - width).abs() <= CLOSE_ENOUGH
    };
    let all = b.sinks.len() == sinks.len()
        && sinks
            .iter()
            .all(|s| b.sinks.iter().filter(|d| same(d, s)).count() == 1);
    all.then_some(())
        .ok_or("the countersinks in the DXF are not the part's".into())
}

/// A corner of the flat, where its two faces end up in the drawing's space,
/// and the bend it lies in.
type Folded = (V2, [V3; 2], Option<usize>);

/// Every cut line folded up, with `base` left lying.
fn fold_up(
    flats: &[Pieces],
    holes: &[&Vec<V2>],
    sides: &[[usize; 2]],
    folds: &[Fold],
    base: usize,
    thickness: f64,
) -> Result<Vec<Vec<Folded>>, String> {
    // The bends from the base out to each flat, with the side that moves.
    let mut paths: Vec<Option<Vec<(usize, f64)>>> = vec![None; flats.len()];
    paths[base] = Some(Vec::new());
    let mut open = vec![base];
    while let Some(r) = open.pop() {
        for (b, &[minus, plus]) in sides.iter().enumerate() {
            let (other, side) = match r {
                _ if r == minus => (plus, 1.0),
                _ if r == plus => (minus, -1.0),
                _ => continue,
            };
            if paths[other].is_none() {
                let mut path = paths[r].clone().expect("visited");
                path.push((b, side));
                paths[other] = Some(path);
                open.push(other);
            }
        }
    }
    let paths = paths
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or("a piece of the flat hangs on no bend line")?;

    let place = |p: V2, flat: usize| -> Folded {
        // A point in a bend's strip goes with that bend, whichever of the two
        // flats beside it the outline comes from.
        let strip = (0..folds.len()).find(|&b| sides[b].contains(&flat) && folds[b].in_strip(p));
        let path = match strip {
            Some(b) => sides[b]
                .iter()
                .map(|&f| &paths[f])
                .max_by_key(|path| path.len())
                .expect("two sides"),
            None => &paths[flat],
        };
        let faces = [0.5 * thickness, -0.5 * thickness].map(|h| {
            path.iter().rev().fold([p[0], p[1], h], |q, &(b, side)| {
                folds[b].bend(q, side, strip == Some(b))
            })
        });
        (p, faces, strip)
    };

    let mut lines: Vec<(usize, Vec<V2>)> = Vec::new();
    for (i, pieces) in flats.iter().enumerate() {
        lines.extend(pieces.iter().map(|p| (i, p.clone())));
    }
    for hole in holes {
        let flat = flats
            .iter()
            .position(|pieces| contains(&pieces.concat(), hole[0]))
            .ok_or("a hole lies outside the outline")?;
        let mut closed = hole.to_vec();
        closed.push(hole[0]);
        lines.push((flat, closed));
    }
    Ok(lines
        .into_iter()
        .map(|(flat, points)| {
            let mut line = Vec::new();
            for two in points.windows(2) {
                let (p, q) = (two[0], two[1]);
                let mut stops = vec![0.0];
                for f in folds {
                    // Follow the curve where the line runs over a bend.
                    let (dp, dq) = (f.across(p), f.across(q));
                    if (dp - dq).abs() < 1e-9 {
                        continue;
                    }
                    let steps = (f.angle / FRAC_PI_2 * QUARTER_STEPS).ceil().max(1.0) as i32;
                    for k in 0..=steps {
                        let at = (f64::from(k) / f64::from(steps) - 0.5) * f.width;
                        let t = (dp - at) / (dp - dq);
                        if t > 1e-9 && t < 1.0 - 1e-9 {
                            stops.push(t);
                        }
                    }
                }
                stops.sort_by(f64::total_cmp);
                line.extend(stops.into_iter().map(|t| place(lerp2(p, q, t), flat)));
            }
            let last = points[points.len() - 1];
            line.push(place(last, flat));
            line
        })
        .collect())
}
