//! Edge-use audit for written STEP files.
//!
//! A closed 2-manifold shell references every `EDGE_CURVE` from exactly two
//! `ORIENTED_EDGE`s (one per adjacent face). An edge used once is a crack in
//! the shell; an importer such as Parasolid or OCCT then sees loose sheets,
//! and vcad's own reader builds an empty solid (#880). Entity counts look
//! perfectly healthy in such a file, so this check walks the topology.

use std::collections::BTreeMap;
use std::fmt;
use vcad_kernel_math::hash::HashMap;
use vcad_kernel_math::{Point3, Vec3};

use stepperoni::{StepFile, StepValue};

use crate::StepError;

/// Edge-use histogram of one `CLOSED_SHELL`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShellEdgeUse {
    /// Name of the `MANIFOLD_SOLID_BREP` owning the shell, if any.
    pub solid_name: Option<String>,
    /// `uses -> number of EDGE_CURVEs referenced that many times` within
    /// the shell. A watertight shell has only the key `2`.
    pub histogram: BTreeMap<usize, usize>,
    /// Both ends, in file units, of each edge not used exactly twice, in
    /// entity-id order.
    pub open_edges: Vec<([f64; 3], [f64; 3])>,
    /// Corners, in file units, where a face's outline runs into itself: an
    /// arc that passes through another corner of its loop, or an edge with no
    /// length. Every edge may still have its two uses, but no reader can fill
    /// such a face.
    pub crossed_corners: Vec<[f64; 3]>,
}

impl ShellEdgeUse {
    /// Distinct edges referenced by the shell.
    pub fn edges(&self) -> usize {
        self.histogram.values().sum()
    }

    /// Edges whose use count is not exactly two.
    pub fn bad_edges(&self) -> usize {
        self.histogram
            .iter()
            .filter(|(uses, _)| **uses != 2)
            .map(|(_, n)| *n)
            .sum()
    }
}

impl fmt::Display for ShellEdgeUse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self
            .histogram
            .iter()
            .map(|(uses, n)| format!("{uses}x: {n}"))
            .collect();
        let name = self.solid_name.as_deref().unwrap_or("<unnamed>");
        write!(
            f,
            "'{name}': {} of {} edges not used exactly twice (uses histogram {{{}}})",
            self.bad_edges(),
            self.edges(),
            parts.join(", ")
        )
    }
}

/// Edge-use audit over every `CLOSED_SHELL` in a STEP file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EdgeUseReport {
    /// One entry per `CLOSED_SHELL`, in entity-id order.
    pub shells: Vec<ShellEdgeUse>,
}

impl EdgeUseReport {
    /// Histogram summed over all shells.
    pub fn histogram(&self) -> BTreeMap<usize, usize> {
        let mut h = BTreeMap::new();
        for s in &self.shells {
            for (uses, n) in &s.histogram {
                *h.entry(*uses).or_default() += n;
            }
        }
        h
    }

    /// Edges, over all shells, whose use count is not exactly two.
    pub fn bad_edges(&self) -> usize {
        self.shells.iter().map(ShellEdgeUse::bad_edges).sum()
    }

    /// Whether every edge of every closed shell is used exactly twice.
    pub fn is_watertight(&self) -> bool {
        self.bad_edges() == 0
    }

    /// The shells with a face whose outline runs into itself.
    pub fn crossed_shells(&self) -> impl Iterator<Item = &ShellEdgeUse> {
        self.shells.iter().filter(|s| !s.crossed_corners.is_empty())
    }

    /// The shells that are not watertight.
    pub fn open_shells(&self) -> impl Iterator<Item = &ShellEdgeUse> {
        self.shells.iter().filter(|s| s.bad_edges() > 0)
    }
}

/// Compute the [`EdgeUseReport`] of a STEP file's closed shells.
pub fn closed_shell_edge_use(data: &[u8]) -> Result<EdgeUseReport, StepError> {
    let file = stepperoni::parse(data)?;
    Ok(edge_use_of(&file))
}

fn refs(v: Option<&StepValue>) -> Vec<u64> {
    match v {
        Some(StepValue::List(items)) => items
            .iter()
            .filter_map(|i| match i {
                StepValue::EntityRef(id) => Some(*id),
                _ => None,
            })
            .collect(),
        Some(StepValue::EntityRef(id)) => vec![*id],
        _ => Vec::new(),
    }
}

fn edge_use_of(file: &StepFile) -> EdgeUseReport {
    let typed = |id: u64, ty: &str| file.get(id).filter(|e| e.type_name == ty);
    let mut owner: HashMap<u64, String> = HashMap::default();
    for e in file.entities.values() {
        if e.type_name == "MANIFOLD_SOLID_BREP" {
            if let (Some(StepValue::String(name)), Some(&shell)) =
                (e.args.first(), refs(e.args.get(1)).first())
            {
                owner.insert(shell, name.clone());
            }
        }
    }
    let mut shell_ids: Vec<u64> = file
        .entities
        .values()
        .filter(|e| e.type_name == "CLOSED_SHELL")
        .map(|e| e.id)
        .collect();
    shell_ids.sort_unstable();

    let mut report = EdgeUseReport::default();
    for shell_id in shell_ids {
        let shell = &file.entities[&shell_id];
        let mut uses: HashMap<u64, usize> = HashMap::default();
        let mut crossed_corners = Vec::new();
        for face_id in refs(shell.args.get(1)) {
            let Some(face) = file.get(face_id) else {
                continue;
            };
            for bound_id in refs(face.args.get(1)) {
                let Some(bound) = file.get(bound_id) else {
                    continue;
                };
                for loop_id in refs(bound.args.get(1)) {
                    let Some(edge_loop) = typed(loop_id, "EDGE_LOOP") else {
                        continue; // VERTEX_LOOP / POLY_LOOP carry no edges
                    };
                    let mut edges = Vec::new();
                    for oe_id in refs(edge_loop.args.get(1)) {
                        let Some(oe) = typed(oe_id, "ORIENTED_EDGE") else {
                            continue;
                        };
                        for edge_id in refs(oe.args.get(3)) {
                            *uses.entry(edge_id).or_default() += 1;
                            edges.push(edge_id);
                        }
                    }
                    crossed_corners.extend(crossed_in_loop(file, &edges));
                }
            }
        }
        let mut open: Vec<u64> = uses
            .iter()
            .filter(|(_, n)| **n != 2)
            .map(|(id, _)| *id)
            .collect();
        open.sort_unstable();
        let mut histogram = BTreeMap::new();
        for n in uses.into_values() {
            *histogram.entry(n).or_default() += 1;
        }
        report.shells.push(ShellEdgeUse {
            solid_name: owner.get(&shell_id).cloned(),
            histogram,
            open_edges: open
                .into_iter()
                .map(|id| (edge_end(file, id, 1), edge_end(file, id, 2)))
                .collect(),
            crossed_corners,
        });
    }
    report
}

/// The corners of one loop that an arc of it passes through, and those an edge
/// without length sits on.
fn crossed_in_loop(file: &StepFile, edges: &[u64]) -> Vec<[f64; 3]> {
    let ends: Vec<[Point3; 2]> = edges
        .iter()
        .map(|&id| [1, 2].map(|end| Point3::from(Vec3::from(edge_end(file, id, end)))))
        .collect();
    let mut crossed = Vec::new();
    for (&id, [from, to]) in edges.iter().zip(&ends) {
        let kind = refs(file.get(id).and_then(|e| e.args.get(3)))
            .first()
            .and_then(|&curve| file.get(curve))
            .map(|curve| curve.type_name.as_str());
        let near = |a: &Point3, b: &Point3| (*a - *b).norm() < SAME_CORNER;
        match kind {
            Some("LINE") if near(from, to) => crossed.push([from.x, from.y, from.z]),
            Some("CIRCLE") => {
                let Some(arc) = Arc::of(file, id, from, to) else {
                    continue;
                };
                let corners = ends
                    .iter()
                    .map(|[a, _]| a)
                    .chain(ends.iter().map(|[_, b]| b));
                let hit = corners
                    .filter(|p| !near(p, from) && !near(p, to))
                    .find(|p| arc.passes(p));
                crossed.extend(hit.map(|p| [p.x, p.y, p.z]));
            }
            _ => {}
        }
    }
    crossed
}

/// Two corners this close, in file units, are one.
const SAME_CORNER: f64 = 1e-6;

/// The part of a circle that an edge runs along, counter-clockwise from its
/// `start`.
struct Arc {
    center: Point3,
    axis: Vec3,
    radius: f64,
    start: Vec3,
    turn: f64,
}

impl Arc {
    fn of(file: &StepFile, edge: u64, from: &Point3, to: &Point3) -> Option<Self> {
        let edge = file.get(edge)?;
        let circle = file.get(*refs(edge.args.get(3)).first()?)?;
        let radius = number(circle.args.get(2)?)?;
        let placed = file.get(*refs(circle.args.get(1)).first()?)?;
        let along = |n: usize| triple(file, *refs(placed.args.get(n)).first()?);
        let center = Point3::from(Vec3::from(along(1)?));
        let axis = along(2).map_or(Vec3::z(), Vec3::from).normalize();
        let forward = !matches!(edge.args.get(4), Some(StepValue::Enum(e)) if e == "F");
        let (first, last) = if forward { (from, to) } else { (to, from) };
        let mut arc = Self {
            center,
            axis,
            radius,
            start: *first - center,
            turn: std::f64::consts::TAU,
        };
        if (*first - *last).norm() >= SAME_CORNER {
            arc.turn = arc.angle(last);
        }
        Some(arc)
    }

    fn angle(&self, p: &Point3) -> f64 {
        let d = *p - self.center;
        self.axis
            .cross(self.start)
            .dot(d)
            .atan2(self.start.dot(d))
            .rem_euclid(std::f64::consts::TAU)
    }

    fn passes(&self, p: &Point3) -> bool {
        let d = *p - self.center;
        let up = d.dot(self.axis);
        up.abs() < SAME_CORNER
            && ((d - self.axis * up).norm() - self.radius).abs() < SAME_CORNER
            && self.angle(p) < self.turn
    }
}

fn number(v: &StepValue) -> Option<f64> {
    match v {
        StepValue::Real(r) => Some(*r),
        StepValue::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

/// The three numbers of a `CARTESIAN_POINT` or a `DIRECTION`.
fn triple(file: &StepFile, id: u64) -> Option<[f64; 3]> {
    let StepValue::List(xyz) = file.get(id)?.args.get(1)? else {
        return None;
    };
    let v: Vec<f64> = xyz.iter().filter_map(number).collect();
    v.try_into().ok()
}

/// The point at one end (argument 1 or 2) of an `EDGE_CURVE`; the origin if
/// the file doesn't say.
fn edge_end(file: &StepFile, edge: u64, end: usize) -> [f64; 3] {
    let arg = |id: u64, n: usize| file.get(id).and_then(|e| e.args.get(n));
    let point = || {
        let vertex = *refs(arg(edge, end)).first()?;
        triple(file, *refs(arg(vertex, 1)).first()?)
    };
    point().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_is_watertight() {
        let cube = vcad_kernel_primitives::make_cube(10.0, 10.0, 10.0);
        let buf = crate::write_step_to_buffer(&cube).unwrap();
        let report = closed_shell_edge_use(&buf).unwrap();
        assert_eq!(report.shells.len(), 1);
        assert!(report.is_watertight(), "{}", report.shells[0]);
        assert_eq!(report.histogram(), BTreeMap::from([(2, 12)]));
    }

    #[test]
    fn dropped_face_is_reported() {
        let cube = vcad_kernel_primitives::make_cube(10.0, 10.0, 10.0);
        let buf = crate::write_step_to_buffer(&cube).unwrap();
        let text = String::from_utf8(buf).unwrap();
        // Drop one face from the CLOSED_SHELL: its four edges become 1x.
        let line = text
            .lines()
            .find(|l| l.contains("CLOSED_SHELL"))
            .unwrap()
            .to_string();
        let open = line.find("(#").unwrap() + 1;
        let comma = line[open..].find(", ").unwrap() + open;
        let cut = format!("{}{}", &line[..open], &line[comma + 2..]);
        let text = text.replace(&line, &cut);
        let report = closed_shell_edge_use(text.as_bytes()).unwrap();
        assert!(!report.is_watertight());
        assert_eq!(report.histogram(), BTreeMap::from([(1, 4), (2, 8)]));
        let msg = report.open_shells().next().unwrap().to_string();
        assert!(msg.contains("4 of 12 edges"), "{msg}");
        assert!(msg.contains("1x: 4"), "{msg}");
        let open = &report.shells[0].open_edges;
        assert_eq!(open.len(), 4);
        for (a, b) in open {
            let len: f64 = (0..3).map(|k| (a[k] - b[k]).abs()).sum();
            assert!((len - 10.0).abs() < 1e-9, "{a:?} {b:?}");
        }
    }

    #[test]
    fn whole_circles_in_halves_run_into_nothing() {
        let disc = vcad_kernel_primitives::make_cylinder(5.0, 2.0, 32);
        let buf = crate::write_step_to_buffer(&disc).unwrap();
        let report = closed_shell_edge_use(&buf).unwrap();
        assert!(report.is_watertight());
        assert_eq!(report.crossed_shells().count(), 0);
    }

    /// The corners run into in a flat face with these edges: both ends, and
    /// for an arc of the circle of radius 5 its sense.
    fn crossed(edges: &[([f64; 2], [f64; 2], Option<bool>)]) -> Vec<[f64; 3]> {
        let mut text = String::from(
            "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n\
             #1 = CARTESIAN_POINT('', (0., 0., 0.));\n\
             #2 = DIRECTION('', (0., 0., 1.));\n\
             #3 = DIRECTION('', (1., 0., 0.));\n\
             #4 = AXIS2_PLACEMENT_3D('', #1, #2, #3);\n\
             #5 = CIRCLE('', #4, 5.);\n\
             #6 = LINE('', #1, #3);\n",
        );
        let mut uses = Vec::new();
        for (i, (from, to, arc)) in edges.iter().enumerate() {
            let id = 10 * (i + 1);
            for (k, [x, y]) in [(0, from), (2, to)] {
                text += &format!("#{} = CARTESIAN_POINT('', ({x:?}, {y:?}, 0.));\n", id + k);
                text += &format!("#{} = VERTEX_POINT('', #{});\n", id + k + 1, id + k);
            }
            let curve = if arc.is_some() { 5 } else { 6 };
            let sense = if *arc == Some(false) { "F" } else { "T" };
            let (a, b, edge) = (id + 1, id + 3, id + 4);
            text += &format!("#{edge} = EDGE_CURVE('', #{a}, #{b}, #{curve}, .{sense}.);\n");
            text += &format!("#{} = ORIENTED_EDGE('', *, *, #{edge}, .T.);\n", id + 5);
            uses.push(format!("#{}", id + 5));
        }
        text += &format!("#900 = EDGE_LOOP('', ({}));\n", uses.join(", "));
        text += "#901 = FACE_OUTER_BOUND('', #900, .T.);\n\
                 #902 = PLANE('', #4);\n\
                 #903 = ADVANCED_FACE('', (#901), #902, .T.);\n\
                 #904 = CLOSED_SHELL('', (#903));\nENDSEC;\nEND-ISO-10303-21;\n";
        let report = closed_shell_edge_use(text.as_bytes()).unwrap();
        report.shells[0].crossed_corners.clone()
    }

    #[test]
    fn an_outline_that_runs_into_itself_is_reported() {
        let (right, top, left, low) = ([5.0, 0.0], [0.0, 5.0], [-5.0, 0.0], [0.0, -5.0]);
        let (line, ccw, cw) = (None, Some(true), Some(false));
        // A half disc over the top, and one whose third corner is the point
        // the arc doesn't reach.
        assert!(crossed(&[(right, left, ccw), (left, right, line)]).is_empty());
        let clear = [(right, left, ccw), (left, low, line), (low, right, line)];
        assert!(crossed(&clear).is_empty());
        // The same corners with the arc the other way round, and the third
        // one moved onto the arc.
        let under = [(right, left, cw), (left, low, line), (low, right, line)];
        assert_eq!(crossed(&under), [[0.0, -5.0, 0.0]]);
        let over = [(right, left, ccw), (left, top, line), (top, right, line)];
        assert_eq!(crossed(&over), [[0.0, 5.0, 0.0]]);
        // Two arcs end to end meet only at their ends.
        let halves = [(right, left, ccw), (left, right, ccw)];
        assert!(crossed(&halves).is_empty());
        // A whole circle that starts at a corner of the outline.
        let whole = [(right, right, ccw), (right, top, line), (top, right, line)];
        assert_eq!(crossed(&whole), [[0.0, 5.0, 0.0]]);
        let still = [(right, right, line), (right, top, line), (top, right, line)];
        assert_eq!(crossed(&still), [[5.0, 0.0, 0.0]]);
    }
}
