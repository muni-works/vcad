//! STL mesh loading for URDF `<mesh>` references.
//!
//! Supports binary and ASCII STL via the `stl_io` crate. Coordinates are
//! stored in millimetres (matching the rest of the vcad IR), with optional
//! non-uniform scale applied at load time. URDF mesh files are authored in
//! metres; this loader multiplies through by 1000 so the result drops
//! straight into a [`vcad_kernel_tessellate::TriangleMesh`].

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use vcad_ir::Vec3;
use vcad_kernel_tessellate::TriangleMesh;

use crate::error::PhysicsError;

/// Load an STL file into a [`TriangleMesh`], applying URDF-style scale and
/// converting metres → millimetres.
///
/// `scale` is the URDF `<mesh scale="x y z"/>` factor. `None` means 1.0
/// per axis (URDF default).
pub fn load_stl(path: &Path, scale: Option<Vec3>) -> Result<TriangleMesh, PhysicsError> {
    let file = File::open(path)
        .map_err(|e| PhysicsError::Evaluation(format!("STL open {}: {}", path.display(), e)))?;
    let mut reader = BufReader::new(file);
    let stl = stl_io::read_stl(&mut reader)
        .map_err(|e| PhysicsError::Evaluation(format!("STL parse {}: {}", path.display(), e)))?;

    // URDF mesh coords are in metres; vcad IR is in millimetres.
    let m_to_mm = 1000.0_f32;
    let sx = scale.map(|s| s.x as f32).unwrap_or(1.0) * m_to_mm;
    let sy = scale.map(|s| s.y as f32).unwrap_or(1.0) * m_to_mm;
    let sz = scale.map(|s| s.z as f32).unwrap_or(1.0) * m_to_mm;

    // stl_io gives us per-vertex positions and per-face indices already
    // deduplicated. Triangle normals are per-face; expand them to per-vertex
    // (each triangle's three vertices share its face normal — good enough
    // for collider work; viewport-quality smooth normals would need
    // per-vertex averaging).
    let n_verts = stl.vertices.len();
    let n_tris = stl.faces.len();
    let mut vertices = Vec::with_capacity(n_verts * 3);
    let mut normals = vec![0.0_f32; n_verts * 3];
    let mut indices = Vec::with_capacity(n_tris * 3);

    for v in &stl.vertices {
        vertices.push(v[0] * sx);
        vertices.push(v[1] * sy);
        vertices.push(v[2] * sz);
    }

    for tri in &stl.faces {
        let [a, b, c] = tri.vertices;
        indices.push(a as u32);
        // A mirroring scale turns every triangle over; turn it back.
        let (b2, c2) = if sx * sy * sz < 0.0 { (c, b) } else { (b, c) };
        indices.push(b2 as u32);
        indices.push(c2 as u32);
        // Spread the face normal onto each vertex it touches. Later faces
        // overwrite earlier — fine for physics, blocky for shading but we
        // don't render this mesh in the editor today.
        for &i in &[a, b, c] {
            normals[i * 3] = tri.normal[0] * sx.signum();
            normals[i * 3 + 1] = tri.normal[1] * sy.signum();
            normals[i * 3 + 2] = tri.normal[2] * sz.signum();
        }
    }

    Ok(TriangleMesh {
        vertices,
        indices,
        normals,
        face_kinds: Vec::new(),
        face_ids: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mirroring `<mesh scale>` keeps the mesh facing out.
    #[test]
    fn a_negative_scale_keeps_the_volume_positive() {
        // A tetrahedron facing out, 10 × 20 × 30 mm, in metres.
        let corners = [
            [0.0f32, 0.0, 0.0],
            [0.01, 0.0, 0.0],
            [0.0, 0.02, 0.0],
            [0.0, 0.0, 0.03],
        ];
        let mut stl = vec![0u8; 80];
        stl.extend(4u32.to_le_bytes());
        for face in [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]] {
            stl.extend([0u8; 12]);
            for v in face.iter().flat_map(|&i: &usize| corners[i]) {
                stl.extend(v.to_le_bytes());
            }
            stl.extend([0u8; 2]);
        }
        let path = std::env::temp_dir().join(format!("vcad-physics-{}.stl", std::process::id()));
        std::fs::write(&path, stl).unwrap();
        for (x, y, z) in [
            (1.0, 1.0, 1.0),
            (-1.0, 1.0, 1.0),
            (-1.0, -1.0, 1.0),
            (-1.0, -1.0, -1.0),
        ] {
            let m = load_stl(&path, Some(Vec3::new(x, y, z))).unwrap();
            let mut volume = 0.0;
            for t in m.indices.as_chunks::<3>().0 {
                let [a, b, c] = t.map(|i| {
                    let p = &m.vertices[i as usize * 3..][..3];
                    [p[0], p[1], p[2]].map(f64::from)
                });
                volume += (a[0] * (b[1] * c[2] - b[2] * c[1])
                    + a[1] * (b[2] * c[0] - b[0] * c[2])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0;
            }
            assert!((volume - 1000.0).abs() < 0.1, "{x} {y} {z}: {volume}");
        }
        std::fs::remove_file(&path).unwrap();
    }
}
