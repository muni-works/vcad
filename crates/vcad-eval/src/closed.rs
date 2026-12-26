//! Is the surface an export is about to write closed?
//!
//! A part with a gap in its surface has no inside: a slicer or a CAM program
//! guesses one, or drops the part. The exports refuse such a part and say
//! where the gap is.

use std::fmt;

use vcad_kernel_math::hash::HashMap;

use vcad_ir::{CsgOp, Document};

use crate::EvaluatedScene;

/// A part whose surface has edges that don't meet a second face the right way
/// round.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenPart {
    /// Name of the part.
    pub name: String,
    /// How many edges are open.
    pub edges: usize,
    /// End to end length of the longest open edge in mm.
    pub longest: f64,
    /// Where the longest open edge starts.
    pub at: [f64; 3],
}

impl fmt::Display for OpenPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, z] = self.at;
        write!(
            f,
            "'{}' has {} open edge{}, the longest ({} mm) at ({}, {}, {})",
            self.name,
            self.edges,
            if self.edges == 1 { "" } else { "s" },
            short(self.longest),
            short(x),
            short(y),
            short(z),
        )
    }
}

/// Up to three decimals, without trailing zeros.
pub(crate) fn short(v: f64) -> f64 {
    (v * 1e3).round() / 1e3 + 0.0
}

/// Check one triangle mesh. Corners count as the same point when they are
/// equal, as in the file; an edge is closed when the triangles run along it as
/// often one way as the other.
pub fn open_part(name: &str, positions: &[f32], indices: &[u32]) -> Option<OpenPart> {
    let mut ids: HashMap<[u32; 3], u32> = HashMap::default();
    let corner: Vec<u32> = positions
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| {
            let next = ids.len() as u32;
            // -0.0 is 0.0
            *ids.entry(p.map(|v| (v + 0.0).to_bits())).or_insert(next)
        })
        .collect();
    let mut net: HashMap<(u32, u32), (i32, [u32; 2])> = HashMap::default();
    for t in indices.as_chunks::<3>().0 {
        let c = t.map(|i| corner[i as usize]);
        for k in 0..3 {
            let (a, b) = (c[k], c[(k + 1) % 3]);
            if a != b {
                let way = if a < b { 1 } else { -1 };
                net.entry((a.min(b), a.max(b)))
                    .or_insert((0, [t[k], t[(k + 1) % 3]]))
                    .0 += way;
            }
        }
    }
    let point = |i: u32| {
        let i = i as usize * 3;
        [positions[i], positions[i + 1], positions[i + 2]].map(f64::from)
    };
    let open = net
        .into_values()
        .filter(|(n, _)| *n != 0)
        .map(|(_, [a, b])| (point(a), point(b)));
    summary(name, open)
}

fn summary(name: &str, open: impl Iterator<Item = ([f64; 3], [f64; 3])>) -> Option<OpenPart> {
    let mut edges = 0;
    let mut longest: Option<(f64, [f64; 3])> = None;
    for (a, b) in open {
        edges += 1;
        let len = (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
        let start = if a <= b { a } else { b };
        // On a tie the smaller point, so the message doesn't depend on order.
        if longest.is_none_or(|(l, at)| len > l || (len == l && start < at)) {
            longest = Some((len, start));
        }
    }
    longest.map(|(longest, at)| OpenPart {
        name: name.to_string(),
        edges,
        longest,
        at,
    })
}

/// Check every part and placed instance of an evaluated document.
pub fn open_scene_parts(doc: &Document, scene: &EvaluatedScene) -> Vec<OpenPart> {
    named_meshes(doc, scene, open_part)
}

/// Run a check over every part and placed instance of an evaluated document.
pub(crate) fn named_meshes<T>(
    doc: &Document,
    scene: &EvaluatedScene,
    check: impl Fn(&str, &[f32], &[u32]) -> Option<T>,
) -> Vec<T> {
    let roots: Vec<_> = doc
        .roots
        .iter()
        .filter(|r| r.visible != Some(false))
        .collect();
    let parts = scene.parts.iter().enumerate().filter_map(|(i, p)| {
        let name = (roots.len() == scene.parts.len())
            .then(|| root_name(doc, roots[i].root))
            .flatten()
            .unwrap_or_else(|| format!("part_{}", i + 1));
        check(&name, &p.mesh.positions, &p.mesh.indices)
    });
    let placed = crate::placed_instance_meshes(doc, scene);
    parts
        .chain(
            placed
                .iter()
                .filter_map(|(name, m)| check(name, &m.positions, &m.indices)),
        )
        .collect()
}

/// The first name on a root's chain of placements.
fn root_name(doc: &Document, root: vcad_ir::NodeId) -> Option<String> {
    let mut node = doc.nodes.get(&root)?;
    for _ in 0..64 {
        if let Some(name) = node.name.as_ref().filter(|n| !n.is_empty()) {
            return Some(name.clone());
        }
        node = match &node.op {
            CsgOp::Translate { child, .. }
            | CsgOp::Rotate { child, .. }
            | CsgOp::Scale { child, .. } => doc.nodes.get(child)?,
            _ => return None,
        };
    }
    None
}

/// Check the shells of a STEP file. An edge is closed when exactly two faces
/// use it.
pub fn open_step_parts(step: &[u8]) -> Result<Vec<OpenPart>, String> {
    let report = vcad_kernel::vcad_kernel_step::closed_shell_edge_use(step)
        .map_err(|e| format!("the written STEP can't be read back: {e}"))?;
    Ok(report
        .open_shells()
        .filter_map(|shell| {
            let name = shell.solid_name.as_deref().unwrap_or("unnamed");
            summary(name, shell.open_edges.iter().copied())
        })
        .collect())
}

/// Read a written STEP file back the way an import does and name the solids
/// that come back open.
pub fn parts_read_back_open(step: &[u8]) -> Result<Vec<OpenPart>, String> {
    let read = vcad_kernel::vcad_kernel_step::read_step_from_buffer_with_report(step)
        .map_err(|e| format!("the written STEP can't be read back: {e}"))?;
    Ok(read
        .solids
        .into_iter()
        .zip(read.names)
        .filter_map(|(brep, name)| {
            let mesh = vcad_kernel::Solid::from_brep(brep).to_mesh(32);
            let name = name.as_deref().unwrap_or("unnamed");
            open_part(name, &mesh.vertices, &mesh.indices)
        })
        .collect())
}

/// An error naming the open parts, or `Ok` if there are none.
pub fn refuse_open(open: &[OpenPart]) -> Result<(), String> {
    if open.is_empty() {
        return Ok(());
    }
    let list: Vec<String> = open.iter().map(OpenPart::to_string).collect();
    Err(format!(
        "nothing was exported, the surface isn't closed: {}",
        list.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_kernel::Solid;

    fn mesh(s: &Solid) -> (Vec<f32>, Vec<u32>) {
        let m = s.to_mesh(32);
        (m.vertices, m.indices)
    }

    #[test]
    fn closed_parts_pass() {
        for s in [
            Solid::cube(10.0, 20.0, 5.0),
            Solid::cylinder(4.0, 9.0, 0),
            Solid::sphere(6.0, 0),
            Solid::cube(10.0, 20.0, 5.0).difference(&Solid::cylinder(2.0, 9.0, 0)),
        ] {
            let (p, i) = mesh(&s);
            assert_eq!(open_part("a", &p, &i), None);
            let step = s.to_step_buffer().unwrap();
            assert_eq!(open_step_parts(&step).unwrap(), vec![]);
        }
    }

    #[test]
    fn a_missing_triangle_is_named_with_its_longest_edge() {
        let p = [0., 0., 0., 3., 0., 0., 0., 4., 0., 0., 0., 1.];
        let closed = [0, 2, 1, 0, 1, 3, 1, 2, 3, 2, 0, 3];
        assert_eq!(open_part("a", &p, &closed), None);
        let open = open_part("lid", &p, &closed[3..]).unwrap();
        assert_eq!(
            open.to_string(),
            "'lid' has 3 open edges, the longest (5 mm) at (0, 4, 0)"
        );
        let e = refuse_open(&[open]).unwrap_err();
        assert!(e.starts_with("nothing was exported, "), "{e}");
    }

    #[test]
    fn a_face_the_wrong_way_round_is_open() {
        let p = [0., 0., 0., 3., 0., 0., 0., 4., 0., 0., 0., 1.];
        let flipped = [0, 1, 2, 0, 1, 3, 1, 2, 3, 2, 0, 3];
        assert_eq!(open_part("a", &p, &flipped).unwrap().edges, 3);
    }

    #[test]
    fn a_step_shell_without_one_face_is_open() {
        let mut brep = Solid::cube(10.0, 20.0, 5.0).brep().unwrap().clone();
        let shell = brep.topology.solids[brep.solid_id].outer_shell;
        brep.topology.shells[shell].faces.remove(0);
        let step = Solid::from_brep(brep).to_step_buffer().unwrap();
        let open = open_step_parts(&step).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].edges, 4);
        assert!(open[0].longest >= 10.0, "{:?}", open[0]);
        assert_eq!(parts_read_back_open(&step).unwrap()[0].edges, 4);
    }
}
