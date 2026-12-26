//! Cutting meshes leaves triangles with all three points on one line: they
//! close the gap between a long edge and its two halves. Such a triangle has no
//! direction of its own. "NaN" ended up in the STEP file for it.

use vcad_kernel::vcad_kernel_booleans::mesh::mesh_to_brep;
use vcad_kernel::vcad_kernel_tessellate::TriangleMesh;
use vcad_kernel::Solid;

#[test]
fn it_is_written_with_a_direction_and_reads_back() {
    let mut mesh = TriangleMesh::new();
    // A pyramid with its edge 0-1 halved at 4, on one side only. The last
    // triangle lies between the two.
    mesh.vertices = [
        [0.0, 0.0, 0.0],
        [6.0, 3.0, 1.5],
        [0.0, 9.0, 0.0],
        [0.0, 0.0, 9.0],
        [3.0, 1.5, 0.75],
    ]
    .concat();
    mesh.indices = [
        [0, 2, 4],
        [4, 2, 1],
        [0, 1, 3],
        [1, 2, 3],
        [0, 3, 2],
        [0, 4, 1],
    ]
    .concat();
    let part = Solid::from_brep(mesh_to_brep(&mesh));
    let want = 6.0 * 9.0 * 9.0 / 6.0;
    let file = part.to_step_buffer().unwrap();
    if let Some(path) = std::env::var_os("VCAD_TEST_KEEP_STEP") {
        std::fs::write(path, &file).unwrap();
    }
    let back = Solid::from_step_buffer(&file).expect("can't be read back");
    for (name, solid) in [("written", &part), ("read back", &back)] {
        assert!(solid.is_closed(), "{name}: open");
        assert!(
            (solid.volume() - want).abs() < 1e-3,
            "{name}: {}",
            solid.volume()
        );
    }
}
