//! Does the compute shader hit the FRONT wall of a cone? (#913)
//!
//! `intersect_cone` in `brep.wgsl` solves a quadratic whose leading
//! coefficient `a = (d·axis)² − cos²(half_angle)` is negative for nearly any
//! side view. With `a < 0` the textbook `(-b - √disc) / 2a` is the far root,
//! and a solver that tries that one first draws the back wall: its outward
//! normal faces away from the eye, so the cone shades black (and a frustum
//! that widens upward shows its interior). The CPU solver sorts its hits by
//! `t` and never had the problem.
//!
//! The test reads the normals debug pass (`debug_mode = 1`) and checks that the
//! lateral surface the GPU draws faces the camera. A cylinder (whose `a` is
//! never negative) is the control.
//!
//! ```text
//! cargo test -p vcad-kernel-raytrace --features gpu --test cone_shading -- --ignored --nocapture
//! ```
//!
//! On a machine without a GPU, Mesa's lavapipe (`mesa-vulkan-drivers`) is
//! enough to run it.

#![cfg(all(feature = "gpu", not(target_arch = "wasm32")))]

use vcad_kernel_gpu::{GpuContext, GpuError};
use vcad_kernel_primitives::make_cone;
use vcad_kernel_raytrace::gpu::{GpuCamera, GpuRenderState, GpuScene};

const W: u32 = 96;
const H: u32 = 96;
const EYE: [f32; 3] = [30.0, -24.0, 18.0];
const AT: [f32; 3] = [0.0, 0.0, 5.0];

fn ctx_or_skip(test: &str) -> Option<&'static GpuContext> {
    match pollster::block_on(GpuContext::init()) {
        Ok(ctx) => Some(ctx),
        Err(GpuError::NoAdapter) => {
            eprintln!("[{test}] skipped: no compatible GPU adapter");
            None
        }
        Err(e) => panic!("GPU init failed unexpectedly: {e}"),
    }
}

fn render(ctx: &GpuContext, scene: &GpuScene, debug_mode: u32) -> Vec<u8> {
    let pipeline = vcad_kernel_raytrace::gpu::brep_pipeline(ctx).expect("pipeline creation");
    let camera = GpuCamera::new(EYE, AT, [0.0, 0.0, 1.0], 45.0_f32.to_radians(), W, H);
    let mut state = GpuRenderState::new(1);
    state.enable_edges = 0;
    state.stylize = 0;
    state.ground_enabled = 0;
    state.debug_mode = debug_mode;
    state.jitter_x = 0.0;
    state.jitter_y = 0.0;
    let (px, _) = pollster::block_on(
        pipeline.render_with_render_state(ctx, scene, &camera, W, H, None, state),
    )
    .expect("render");
    px
}

/// Mean of `n · to_eye` over the lateral-surface pixels, and how many there
/// were. The caps (|n_z| ≈ 1) are left out: they are planes, not the
/// quadratic under test.
fn lateral_facing(ctx: &GpuContext, rb: f64, rt: f64) -> (f64, usize) {
    let solid = make_cone(rb, rt, 10.0, 64);
    let scene = GpuScene::from_brep(&solid).expect("scene packs");
    // Face-orientation pass: every hit is painted pure green or red, so it
    // doubles as a clean coverage mask.
    let mask = render(ctx, &scene, 4);
    let normals = render(ctx, &scene, 1);

    let mut to_eye = [EYE[0] - AT[0], EYE[1] - AT[1], EYE[2] - AT[2]];
    let len = to_eye.iter().map(|c| c * c).sum::<f32>().sqrt();
    to_eye.iter_mut().for_each(|c| *c /= len);

    let (mut sum, mut n) = (0.0f64, 0usize);
    for (m, p) in mask.chunks(4).zip(normals.chunks(4)) {
        let hit = m[0].max(m[1]) as i32 - m[2] as i32 > 40;
        if !hit {
            continue;
        }
        let nrm: Vec<f32> = p[..3]
            .iter()
            .map(|&c| c as f32 / 255.0 * 2.0 - 1.0)
            .collect();
        if nrm[2].abs() > 0.9 {
            continue;
        }
        sum += (nrm[0] * to_eye[0] + nrm[1] * to_eye[1] + nrm[2] * to_eye[2]) as f64;
        n += 1;
    }
    assert!(n > 50, "cone({rb}, {rt}): only {n} lateral pixels drawn");
    (sum / n as f64, n)
}

#[test]
#[ignore = "requires GPU"]
fn the_gpu_draws_the_front_wall_of_cones_and_frusta() {
    let Some(ctx) = ctx_or_skip("the_gpu_draws_the_front_wall_of_cones_and_frusta") else {
        return;
    };
    let cases = [
        ("cylinder (control)", 5.0, 5.0),
        ("cone", 5.0, 0.0),
        ("frustum, narrowing up", 5.0, 2.0),
        ("frustum, widening up", 2.0, 5.0),
    ];
    let mut report = String::new();
    let mut worst = f64::INFINITY;
    for (name, rb, rt) in cases {
        let (facing, n) = lateral_facing(ctx, rb, rt);
        report.push_str(&format!(
            "  {name}: mean n·to_eye {facing:+.3} over {n} px\n"
        ));
        worst = worst.min(facing);
    }
    eprintln!("{report}");
    // A camera-facing wall seen across a 45° field averages well above 0.3;
    // the back wall averages about as far below zero.
    assert!(
        worst > 0.3,
        "the GPU drew a wall facing away from the camera:\n{report}\
         intersect_cone is returning the far root of its quadratic."
    );
}
