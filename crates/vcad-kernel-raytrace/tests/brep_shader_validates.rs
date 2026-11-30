//! Does the composed BRep trace shader parse and validate — with no GPU?
//!
//! The `#[ignore]`d GPU tests (`gpu_smoke`, `cone_shading`, ...) are the
//! behavioural checks, but they need an adapter. This one runs everywhere: it
//! assembles exactly the WGSL `brep_pipeline` hands to wgpu (kosm-render's
//! trace prelude + `surface.wgsl` + `brep.wgsl` + the integrator) and runs it
//! through naga's front end and validator, the same checks wgpu applies before
//! a backend ever sees the module. A typo or type error in an intersector
//! (e.g. the `intersect_cone` root ordering from #913) fails here in CI.

#![cfg(all(feature = "gpu", not(target_arch = "wasm32")))]

use vcad_kernel_raytrace::gpu::BrepGeometry;

#[test]
fn composed_brep_trace_shader_validates() {
    let src = kosm_render::gpu::shaders::trace_shader(&BrepGeometry::module().wgsl);
    let module = match naga::front::wgsl::parse_str(&src) {
        Ok(m) => m,
        Err(e) => panic!("trace shader failed to parse:\n{}", e.emit_to_string(&src)),
    };
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    if let Err(e) = validator.validate(&module) {
        panic!(
            "trace shader failed validation:\n{}",
            e.emit_to_string(&src)
        );
    }
    for f in ["intersect_cone", "intersect_cylinder"] {
        assert!(
            module
                .functions
                .iter()
                .any(|(_, func)| func.name.as_deref() == Some(f)),
            "{f} missing from the composed shader"
        );
    }
}
