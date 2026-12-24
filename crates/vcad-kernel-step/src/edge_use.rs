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
                    for oe_id in refs(edge_loop.args.get(1)) {
                        let Some(oe) = typed(oe_id, "ORIENTED_EDGE") else {
                            continue;
                        };
                        for edge_id in refs(oe.args.get(3)) {
                            *uses.entry(edge_id).or_default() += 1;
                        }
                    }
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
        });
    }
    report
}

/// The point at one end (argument 1 or 2) of an `EDGE_CURVE`; the origin if
/// the file doesn't say.
fn edge_end(file: &StepFile, edge: u64, end: usize) -> [f64; 3] {
    let arg = |id: u64, n: usize| file.get(id).and_then(|e| e.args.get(n));
    let point = || {
        let vertex = *refs(arg(edge, end)).first()?;
        let StepValue::List(xyz) = arg(*refs(arg(vertex, 1)).first()?, 1)? else {
            return None;
        };
        let number = |v: &StepValue| match v {
            StepValue::Real(r) => Some(*r),
            StepValue::Integer(i) => Some(*i as f64),
            _ => None,
        };
        let v: Vec<f64> = xyz.iter().filter_map(number).collect();
        <[f64; 3]>::try_from(v).ok()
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
}
