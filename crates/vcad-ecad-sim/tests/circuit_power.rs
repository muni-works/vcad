//! Power-device validation.
//!
//! Each model is checked against something it did not come from: ngspice 42
//! runs of `tests/ngspice/*.cir` (values quoted below, reproduce with
//! `ngspice -b <file>`), closed forms, or conservation of energy. The solver's
//! honesty about failed solves is checked here too, because every conclusion
//! drawn from these devices rests on it.

use vcad_ecad_sim::circuit::power::{
    ClampModel, MlccModel, PmsmModel, PowerDevice, SatInductor, SwitchModel,
};
use vcad_ecad_sim::circuit::{Circuit, CircuitEnv, Device, Integrator};

fn close(got: f64, want: f64, rel: f64, what: &str) {
    let e = (got - want).abs() / want.abs();
    assert!(
        e <= rel,
        "{what}: got {got}, want {want} ({e:.2e} > {rel:.0e})"
    );
}

fn trap(ckt: Circuit, dt: f64) -> CircuitEnv {
    let mut e = CircuitEnv::new(ckt, dt);
    e.set_integrator(Integrator::Trapezoidal);
    e
}

#[test]
fn nan_solve_is_a_failed_step_not_a_converged_one() {
    let mut ckt = Circuit::new();
    let a = ckt.node();
    let v = ckt.add(Device::VSource { p: a, n: 0, v: 1.0 });
    ckt.add(Device::Resistor { p: a, n: 0, r: 1.0 });
    let mut env = CircuitEnv::new(ckt, 1e-6);
    assert!(env.try_step().is_ok());
    env.set_value(v, f64::NAN);
    assert!(env.try_step().is_err());
    assert_eq!(env.failed_steps(), 1);
    env.set_value(v, 1.0);
    let o = env.step();
    assert!(o.converged);
    assert_eq!(
        o.failed_steps, 1,
        "a later good step must not clear the count"
    );
}

#[test]
fn contradictory_sources_are_a_failed_step() {
    let mut ckt = Circuit::new();
    let a = ckt.node();
    ckt.add(Device::VSource { p: a, n: 0, v: 1.0 });
    ckt.add(Device::VSource { p: a, n: 0, v: 2.0 });
    let mut env = CircuitEnv::new(ckt, 1e-6);
    assert!(env.try_step().is_err());
    env.reset();
    assert_eq!(env.failed_steps(), 0);
}

/// Uses only calls that exist without the fix, so it can be run there: it fails
/// because `f64::max` drops NaN, the iterate looks converged, and NaN is
/// committed as the state of the circuit.
#[test]
fn a_nan_iterate_is_not_committed() {
    let mut ckt = Circuit::new();
    let a = ckt.node();
    let v = ckt.add(Device::VSource { p: a, n: 0, v: 1.0 });
    ckt.add(Device::Resistor { p: a, n: 0, r: 1.0 });
    let c = ckt.add(Device::Capacitor {
        p: a,
        n: 0,
        c: 1e-6,
    });
    let mut env = CircuitEnv::new(ckt, 1e-6);
    env.step();
    env.set_value(v, f64::NAN);
    let o = env.step();
    assert!(o.node_voltages.iter().all(|x| x.is_finite()), "{o:?}");
    env.set_value(v, 1.0);
    let o = env.step();
    assert!(o.device_currents[c].is_finite(), "poisoned history: {o:?}");
}

/// Also uses only calls that exist without the fix. Two sources fight over one
/// node, so there is no solution. Without the fix `step` returns 0 V and the
/// `Debug` output of the observation is the only place a caller could look.
#[test]
fn a_failed_solve_is_visible_to_the_caller() {
    let mut ckt = Circuit::new();
    let a = ckt.node();
    ckt.add(Device::VSource { p: a, n: 0, v: 1.0 });
    ckt.add(Device::VSource { p: a, n: 0, v: 2.0 });
    let mut env = CircuitEnv::new(ckt, 1e-6);
    let seen = format!("{:?}", env.step());
    assert!(seen.contains("converged: false"), "{seen}");
}

/// `mlcc_hotplug.cir`: peak 113.956 V (111 % over the 54 V source) and 295.3 A.
#[test]
fn mlcc_hotplug_matches_ngspice() {
    let run = |dt: f64| {
        let mut ckt = Circuit::new();
        let (s, a, b) = (ckt.node(), ckt.node(), ckt.node());
        ckt.add(Device::VSource {
            p: s,
            n: 0,
            v: 54.0,
        });
        ckt.add(Device::Resistor {
            p: s,
            n: a,
            r: 0.05,
        });
        let l = ckt.add(Device::Inductor {
            p: a,
            n: b,
            l: 1.5e-6,
        });
        let model = MlccModel {
            c0: 90e-6,
            c_inf: 20e-6,
            v_half: 25.0,
        };
        ckt.add(Device::Power(PowerDevice::Mlcc { p: b, n: 0, model }));
        let mut env = trap(ckt, dt);
        let (mut v, mut i) = (0.0f64, 0.0f64);
        while env.observe().time < 40e-6 {
            let o = env.try_step().unwrap();
            v = v.max(o.node_voltages[b]);
            i = i.max(o.device_currents[l]);
        }
        (v, i)
    };
    let (v, i) = run(10e-9);
    close(v, 113.956, 1e-3, "peak voltage");
    close(i, 295.298, 1e-3, "peak current");
    let (v2, _) = run(20e-9);
    close(v2, v, 5e-4, "step doubling");
}

/// `sat_inductor.cir`.
#[test]
fn saturating_inductor_matches_ngspice() {
    let mut ckt = Circuit::new();
    let (s, a) = (ckt.node(), ckt.node());
    ckt.add(Device::VSource {
        p: s,
        n: 0,
        v: 12.0,
    });
    ckt.add(Device::Resistor { p: s, n: a, r: 0.2 });
    let model = SatInductor {
        l0: 10e-6,
        l_inf: 2e-6,
        i_half: 1.4,
    };
    let l = ckt.add(Device::Power(PowerDevice::SatInductor {
        p: a,
        n: 0,
        model,
    }));
    let mut env = trap(ckt, 1e-9);
    for (t, want) in [(1, 1.444805), (2, 4.532235), (4, 13.61898), (6, 21.83503)] {
        while env.observe().time < t as f64 * 1e-6 - 0.5e-9 {
            env.try_step().unwrap();
        }
        close(
            env.observe().device_currents[l],
            want,
            3e-3,
            "inductor current",
        );
    }
}

#[test]
fn isat_fit_hits_the_datasheet_point_and_flux_inverts() {
    let m = SatInductor::from_isat(10e-6, 0.92, 0.3, 1.5e-6);
    close(m.l(0.92), 7e-6, 1e-12, "L(Isat)");
    for i in [-8.0, -0.4, 0.01, 0.9, 3.0, 40.0] {
        close(m.current(m.flux(i)), i, 1e-9, "flux inverse");
    }
}

/// `tvs_dump.cir`: 4 A in 20 µH dumped into a TVS, peak 76.354 V.
#[test]
fn tvs_dump_matches_ngspice() {
    let mut ckt = Circuit::new();
    let (s, b) = (ckt.node(), ckt.node());
    ckt.add(Device::VSource {
        p: s,
        n: 0,
        v: 48.0,
    });
    let l = ckt.add(Device::Inductor {
        p: s,
        n: b,
        l: 20e-6,
    });
    let c = ckt.add(Device::Capacitor {
        p: b,
        n: 0,
        c: 200e-9,
    });
    let model = ClampModel::tvs(64.4, 1e-3, 93.6, 4.3);
    ckt.add(Device::Power(PowerDevice::Clamp { a: 0, k: b, model }));
    let mut env = trap(ckt, 2e-9);
    env.precharge(l, 4.0);
    env.precharge(c, 48.0);
    env.seed_node(b, 48.0);
    let mut v = 0.0f64;
    while env.observe().time < 5e-6 {
        v = v.max(env.try_step().unwrap().node_voltages[b]);
    }
    close(v, 76.354, 5e-3, "clamp peak");
}

#[test]
fn clamp_passes_through_its_table_row() {
    let m = ClampModel::tvs(64.4, 1e-3, 93.6, 4.3);
    close(-m.eval(-64.4).0, 1e-3, 1e-9, "current at Vbr");
    close(-m.eval(-93.6).0, 4.3, 2e-3, "current at Vc");
    assert!(m.eval(-58.0).0.abs() < 1e-6, "standoff leakage");
}

#[test]
fn switch_hot_resistance_and_body_diode() {
    let model = SwitchModel {
        r_on_25: 4e-3,
        alpha: 0.006,
        t_j: 125.0,
        r_off: 1e7,
        diode: ClampModel::rectifier(0.7, 4e-3),
        on: true,
    };
    let mut ckt = Circuit::new();
    let d = ckt.node();
    let i = ckt.add(Device::ISource {
        p: d,
        n: 0,
        i: 30.0,
    });
    let q = ckt.add(Device::Power(PowerDevice::Switch { d, s: 0, model }));
    let mut env = CircuitEnv::new(ckt, 1e-6);
    let von = env.try_step().unwrap().node_voltages[d];
    close(von, 30.0 * 4e-3 * 1.6, 1e-3, "hot on-state drop");
    // Reverse current with the channel off goes through the body diode.
    env.set_value(i, -30.0);
    env.set_value(q, 0.0);
    let voff = env.try_step().unwrap().node_voltages[d];
    close(voff, -(0.7 + 30.0 * 4e-3), 2e-2, "body diode drop");
}

fn machine() -> PmsmModel {
    let l = SatInductor {
        l0: 200e-6,
        l_inf: 199.999e-6,
        i_half: 1e3,
    };
    PmsmModel {
        r: 0.15,
        pole_pairs: 5.0,
        lam_pm: 0.02,
        lam_5_7: [0.0; 2],
        ld: l,
        lq: l,
        l0: 50e-6,
        cogging: [0.0, 60.0],
        j: 1e6,
        b: 0.0,
        load: 0.0,
    }
}

fn driven(model: PmsmModel, dt: f64) -> (CircuitEnv, [usize; 3], usize) {
    let mut ckt = Circuit::new();
    let abc = [ckt.node(), ckt.node(), ckt.node()];
    let n = ckt.node();
    let src = abc.map(|p| ckt.add(Device::VSource { p, n: 0, v: 0.0 }));
    ckt.add(Device::Resistor { p: n, n: 0, r: 1e6 });
    let m = ckt.add(Device::Power(PowerDevice::Pmsm { abc, n, model }));
    (CircuitEnv::new(ckt, dt), src, m)
}

/// `pmsm_const_speed.cir`: the same machine as three R-L-EMF legs.
#[test]
fn pmsm_at_constant_speed_matches_ngspice() {
    let w = 1000.0;
    let run = |dt: f64| {
        let (mut env, src, m) = driven(machine(), dt);
        env.spin(m, w / 5.0, 0.0);
        let mut out = vec![];
        for k in 1..=(20e-3 / dt).round() as usize {
            let t = k as f64 * dt;
            for (p, s) in src.iter().enumerate() {
                let ph = 110f64.to_radians() - p as f64 * std::f64::consts::TAU / 3.0;
                env.set_value(*s, 25.0 * (w * t + ph).sin());
            }
            env.try_step().unwrap();
            for mark in [1e-3, 3e-3, 20e-3] {
                if (t - mark).abs() < dt / 2.0 {
                    out.push(env.power_currents(m));
                }
            }
        }
        out
    };
    let o = run(2e-6);
    // Amplitude about 100 A: compare absolutely, one phase is near zero.
    for (got, want) in [
        (o[0][0], 87.72179),
        (o[1][0], -7.139936),
        (o[2][0], 101.7745),
        (o[2][1], -71.55657),
    ] {
        assert!((got - want).abs() < 0.3, "phase current {got} vs {want}");
    }
}

/// Electrical energy in = copper loss + shaft work + stored field + kinetic,
/// with saturation, harmonics and cogging all on. Saturation is per-axis, so
/// the d-q cross term cannot leak energy; this is what proves the torque
/// expression and the flux expression belong to the same machine.
#[test]
fn pmsm_conserves_energy() {
    let sat = SatInductor {
        l0: 250e-6,
        l_inf: 60e-6,
        i_half: 40.0,
    };
    let model = PmsmModel {
        ld: SatInductor {
            l0: 180e-6,
            l_inf: 60e-6,
            i_half: 50.0,
        },
        lq: sat,
        lam_5_7: [4e-4, 2e-4],
        cogging: [0.05, 60.0],
        j: 2e-4,
        b: 1e-4,
        load: 0.5,
        ..machine()
    };
    // Field co-energy per axis: W = ∫ i dλ.
    let stored = |m: &SatInductor, i: f64| {
        let n = 2000;
        let h = i / n as f64;
        (0..n)
            .map(|k| (k as f64 + 0.5) * h)
            .map(|x| x * m.l(x) * h)
            .sum::<f64>()
    };
    let run = |dt: f64| {
        let (mut env, src, m) = driven(model, dt);
        let (mut e_in, mut out, mut w0) = (0.0, 0.0, 0.0);
        for k in 1..=(8e-3 / dt).round() as usize {
            let th = 5.0 * env.observe().rotor_angles[m];
            for (p, s) in src.iter().enumerate() {
                let x = th + 1.9 - p as f64 * std::f64::consts::TAU / 3.0;
                env.set_value(*s, (2.0 + 1500.0 * k as f64 * dt) * x.cos());
            }
            let o = env.try_step().unwrap();
            let i = env.power_currents(m);
            let w = o.rotor_speeds[m];
            for (p, i) in i.iter().enumerate() {
                e_in += (o.node_voltages[p + 1] - o.node_voltages[4]) * i * dt;
                out += model.r * i * i * dt;
            }
            out += (model.b * w0 + model.load) * 0.5 * (w + w0) * dt;
            w0 = w;
        }
        let o = env.observe();
        let th = o.rotor_angles[m];
        let [id, iq, _] = model.park(env.power_currents(m), 5.0 * th);
        let cog = model.cogging[0] / model.cogging[1] * (1.0 - (model.cogging[1] * th).cos());
        let state =
            0.5 * model.j * w0 * w0 + 1.5 * (stored(&model.ld, id) + stored(&model.lq, iq)) + cog;
        assert!(w0.abs() > 20.0, "rotor should have moved, w = {w0}");
        (e_in - out - state) / e_in
    };
    let (coarse, fine) = (run(2e-6), run(1e-6));
    assert!(fine.abs() < 5e-3, "energy residual {fine:.2e}");
    assert!(
        fine.abs() < 0.65 * coarse.abs(),
        "residual must shrink with the step: {coarse:.2e} -> {fine:.2e}"
    );
}
