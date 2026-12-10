//! rana-100 Kt and tooth saturation, from solved nonlinear fields.
//! 12s/10p axial-flux, unrolled at r = 34 mm. Run:
//!   cargo run --release -p vcad-kernel-em --example rana_kt
use vcad_kernel_em::axisym::PicardOptions;
use vcad_kernel_em::grid::SolveOptions;
use vcad_kernel_em::planar::{Conductor, MagnetBlock, PlanarMagnetostatics, PlanarMaterial, Rect};

const R_MEAN_MM: f64 = 34.0;
const SLOTS: usize = 12;
const POLES: usize = 10;
const TURNS: f64 = 28.0;
const TOOTH_FRAC: f64 = 0.56;
const MAG_T: f64 = 4.0;
const GAP: f64 = 1.0;
const BR: f64 = 1.3;
const DEPTH_M: f64 = 0.016; // annulus r26..42
// slot phase/polarity from winding_layout 12s/10p (verified kw 0.933013):
const PHASE: [usize; 12] = [0, 2, 2, 1, 1, 0, 0, 2, 2, 1, 1, 0];
const POL: [f64; 12] = [1., 1., -1., -1., 1., 1., -1., -1., 1., 1., -1., -1.];

fn build(phi_e_deg: f64, i_pk: f64, saturable: bool) -> PlanarMagnetostatics {
    let circ = 2.0 * std::f64::consts::PI * R_MEAN_MM;
    // y stack: yoke 0..5 | teeth/slots 5..15 | gap 15..16 | magnets 16..20 | rotor 20..24
    let mut dev = PlanarMagnetostatics::new(0.0, circ, -3.0, 27.0);
    dev.periodic_x = true;
    let iron = |lo: f64, hi: f64, x0: f64, x1: f64| {
        let r = Rect { x_min_mm: x0, x_max_mm: x1, y_min_mm: lo, y_max_mm: hi };
        if saturable { PlanarMaterial::saturable(r, 4000.0, 2.0) } else { PlanarMaterial::linear(r, 4000.0) }
    };
    dev.materials.push(iron(0.0, 5.0, -1.0, circ + 1.0));  // stator yoke
    dev.materials.push(iron(20.0, 24.0, -1.0, circ + 1.0)); // rotor back-iron
    let tooth_pitch = circ / SLOTS as f64;
    let tw = TOOTH_FRAC * tooth_pitch;
    for t in 0..SLOTS {
        let xc = (t as f64 + 0.5) * tooth_pitch;
        dev.materials.push(iron(5.0, 15.0, xc - tw / 2.0, xc + tw / 2.0));
    }
    // magnets: 85% pole coverage, alternating
    let pole_pitch = circ / POLES as f64;
    let mw = 0.85 * pole_pitch;
    for p in 0..POLES {
        let xc = (p as f64 + 0.5) * pole_pitch;
        dev.magnets.push(MagnetBlock {
            region: Rect { x_min_mm: xc - mw / 2.0, x_max_mm: xc + mw / 2.0, y_min_mm: 16.0, y_max_mm: 20.0 },
            br_x_t: 0.0,
            br_y_t: if p % 2 == 0 { BR } else { -BR },
            mu_r: 1.05,
        });
    }
    // concentrated coils: two slot bundles per tooth
    let phi = phi_e_deg.to_radians();
    let slot_w = tooth_pitch - tw;
    for t in 0..SLOTS {
        let xc = (t as f64 + 0.5) * tooth_pitch;
        let i_ph = i_pk * (phi - PHASE[t] as f64 * 2.0 * std::f64::consts::PI / 3.0).cos();
        let amps = TURNS * POL[t] * i_ph;
        let mid = tw / 2.0 + slot_w / 4.0;
        for (off, sign) in [(-mid, 1.0), (mid, -1.0)] {
            dev.conductors.push(Conductor {
                region: Rect {
                    x_min_mm: xc + off - slot_w / 4.0, x_max_mm: xc + off + slot_w / 4.0,
                    y_min_mm: 5.0, y_max_mm: 15.0,
                },
                total_current_a: sign * amps,
            });
        }
    }
    dev
}

fn main() {
    let opts = SolveOptions::default();
    let popts = PicardOptions { max_iters: 1200, tol: 2e-4, relax: 0.2 };
    let (nx, ny) = (648, 91);
    let circ = 2.0 * std::f64::consts::PI * R_MEAN_MM;
    let tooth_pitch = circ / SLOTS as f64;
    let gap_mid = 15.5e-3;

    // ---- open circuit: B_gap + tooth flux, linear vs saturable ----
    for sat in [false, true] {
        let dev = build(0.0, 0.0, sat);
        let (sol, iters) = if sat {
            let (s, rep) = dev.solve_nonlinear(nx, ny, &opts, &popts).expect("nl solve");
            (s, rep.iterations)
        } else {
            (dev.solve(nx, ny, &opts).expect("solve"), 0)
        };
        let e = sol.energy_per_m();
        // B under a pole center (pole 0 center = 0.5*pole_pitch)
        let pole_pitch = circ / POLES as f64;
        let (_, bg) = sol.b_at(0.5 * pole_pitch * 1e-3, gap_mid);
        // max |B| across tooth centers at mid-tooth height
        let mut bt_max = 0.0_f64;
        for t in 0..SLOTS {
            let xc = (t as f64 + 0.5) * tooth_pitch;
            let (bx, by) = sol.b_at(xc * 1e-3, 10.0e-3);
            bt_max = bt_max.max((bx * bx + by * by).sqrt());
        }
        println!("open-circuit {}: B_gap {:.3} T  B_tooth_max {:.3} T  (energy res {:.1e}, picard {})",
                 if sat { "SATURABLE" } else { "linear   " }, bg.abs(), bt_max, e.residual, iters);
    }

    // ---- find commutation angle ONCE, linear at 8 A (cheap) ----
    let lin_t = |phi: f64, i_pk: f64| -> f64 {
        let sol = build(phi, i_pk, false).solve(nx, ny, &opts).expect("lin");
        let (fx, _) = sol.force_through_line(15.5, 4 * nx);
        -fx * DEPTH_M * R_MEAN_MM * 1e-3
    };
    let mut best = (0.0, 0.0_f64);
    for k in 0..12 { let p = k as f64 * 30.0; let t = lin_t(p, 8.0);
        if t.abs() > best.1.abs() { best = (p, t); } }
    for k in -2..=2 { let p = best.0 + k as f64 * 7.5; let t = lin_t(p, 8.0);
        if t.abs() > best.1.abs() { best = (p, t); } }
    let phi_star = best.0;
    println!("commutation angle (linear sweep): {phi_star} deg e");
    for i_pk in [8.0, 30.0] {
        let t_lin = lin_t(phi_star, i_pk);
        let dev = build(phi_star, i_pk, true);
        let (sol, rep) = dev.solve_nonlinear(nx, ny, &opts, &popts).expect("nl");
        let (fx, _) = sol.force_through_line(15.5, 4 * nx);
        let t_sat = -fx * DEPTH_M * R_MEAN_MM * 1e-3;
        let mut t_jxb = 0.0;
        for k in 0..POLES { t_jxb += sol.force_on_magnet(k).0; }
        let t_jxb = t_jxb * DEPTH_M * R_MEAN_MM * 1e-3;
        let mut bt_max = 0.0_f64;
        for t in 0..SLOTS {
            let xc = (t as f64 + 0.5) * tooth_pitch;
            let (bx, by) = sol.b_at(xc * 1e-3, 10.0e-3);
            bt_max = bt_max.max((bx * bx + by * by).sqrt());
        }
        println!("I_pk {:>4.0} A: T_lin {:+.3}  T_sat {:+.3}  T_JxB {:+.3} N.m  B_tooth {:.3} T  derate {:.3}  (picard {})",
                 i_pk, t_lin, t_sat, t_jxb, bt_max, t_sat.abs() / t_lin.abs(), rep.iterations);
    }
    println!();
    println!("calc_motor predicted Kt 0.1657 N.m/A (upper bound) -> T(8A)=1.33, T(30A)=4.97 motor-side");
}
