//! Power-stage devices with the nonlinearities that decide whether a part
//! survives: MLCC capacitance under DC bias, inductor saturation, avalanche
//! clamping, a switch with a body diode and hot on-resistance, and a
//! three-phase permanent-magnet machine.
//!
//! The ideal [`Device::Capacitor`](super::Device) / `Inductor` / `Diode`
//! models cannot represent these stresses: an ideal capacitor keeps its label
//! value at 60 V, an ideal inductor never saturates, and a Shockley diode has
//! no breakdown. Each model here is a closed form fitted through datasheet
//! points, and is charge- (or flux-) conserving: the companion integrates
//! `q(v)` / `λ(i)`, never `C(v)·dv`.
//!
//! What they do **not** model: MLCC ageing, temperature and AC-level
//! dependence; core loss; avalanche self-heating (a hot TVS clamps higher);
//! diode reverse recovery; MOSFET linear mode (use
//! [`Device::Mosfet`](super::Device) for that); motor iron loss, cross
//! saturation between d and q, and slotting other than the listed harmonics.

use super::devices::{add_a, inject, stamp_conductance};
use super::Integrator;

/// `C(v) = c_inf + (c0 − c_inf) / (1 + (v/v_half)²)` — a two-parameter roll-off
/// whose charge integral is elementary.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MlccModel {
    /// Zero-bias capacitance (F).
    pub c0: f64,
    /// High-bias asymptote (F). Must be positive.
    pub c_inf: f64,
    /// Bias (V) at which the bias-dependent part has halved.
    pub v_half: f64,
}

impl MlccModel {
    /// Small-signal capacitance at bias `v`.
    pub fn c(&self, v: f64) -> f64 {
        self.c_inf + (self.c0 - self.c_inf) / (1.0 + (v / self.v_half).powi(2))
    }

    /// Stored charge at bias `v`.
    pub fn q(&self, v: f64) -> f64 {
        self.c_inf * v + (self.c0 - self.c_inf) * self.v_half * (v / self.v_half).atan()
    }
}

/// `L(i) = l_inf + (l0 − l_inf) / (1 + (i/i_half)²)`: incremental inductance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SatInductor {
    /// Zero-current inductance (H).
    pub l0: f64,
    /// Fully saturated inductance (H). Must be positive.
    pub l_inf: f64,
    /// Current (A) at which the saturable part has halved.
    pub i_half: f64,
}

impl SatInductor {
    /// Fit `i_half` so that `L(i_sat) = (1 − drop)·l0`, the way inductor
    /// datasheets define saturation current.
    pub fn from_isat(l0: f64, i_sat: f64, drop: f64, l_inf: f64) -> Self {
        // (l0−l_inf)/(1+x²) = (1−drop)·l0 − l_inf,  x = i_sat/i_half
        let x2 = (l0 - l_inf) / ((1.0 - drop) * l0 - l_inf) - 1.0;
        SatInductor {
            l0,
            l_inf,
            i_half: i_sat / x2.sqrt(),
        }
    }

    /// Incremental inductance at `i`.
    pub fn l(&self, i: f64) -> f64 {
        self.l_inf + (self.l0 - self.l_inf) / (1.0 + (i / self.i_half).powi(2))
    }

    /// Flux linkage at `i`.
    pub fn flux(&self, i: f64) -> f64 {
        self.l_inf * i + (self.l0 - self.l_inf) * self.i_half * (i / self.i_half).atan()
    }

    /// Current carrying flux linkage `lam` (inverse of [`Self::flux`]).
    pub fn current(&self, lam: f64) -> f64 {
        // `flux` is odd, increasing and concave for i > 0, so Newton started
        // at the unsaturated estimate approaches monotonically from below.
        let target = lam.abs();
        let mut i = target / self.l0;
        for _ in 0..100 {
            let step = (target - self.flux(i)) / self.l(i);
            i += step;
            if step.abs() <= 1e-14 * i.abs().max(1e-12) {
                break;
            }
        }
        i.copysign(lam)
    }
}

/// `width·ln(1 + e^{x/width})` and its derivative: a smooth `max(x, 0)`.
fn softplus(x: f64, width: f64) -> (f64, f64) {
    let u = x / width;
    if u > 40.0 {
        (x, 1.0)
    } else if u < -40.0 {
        (0.0, 0.0)
    } else {
        let e = u.exp();
        (width * e.ln_1p(), e / (1.0 + e))
    }
}

/// A junction given by its knee and slope in both directions. Covers a TVS, a
/// Zener, a rectifier and a MOSFET body diode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClampModel {
    /// Reverse breakdown voltage (V) at `i_test`; `f64::INFINITY` for none.
    pub v_br: f64,
    /// Current (A) at which `v_br` is specified.
    pub i_test: f64,
    /// Reverse dynamic resistance above breakdown (Ω).
    pub r_br: f64,
    /// Forward knee (V).
    pub v_f0: f64,
    /// Forward dynamic resistance (Ω).
    pub r_f: f64,
}

/// Rounding of the forward knee (V), about one thermal voltage.
const KNEE_F: f64 = 0.026;

impl ClampModel {
    /// A TVS from its table row: breakdown at the test current and the clamping
    /// voltage at rated pulse current.
    ///
    /// The slope between the two includes the heating of the pulse it was
    /// measured with (10/1000 µs), so for shorter pulses this overstates the
    /// clamp voltage, and for longer ones it understates it.
    pub fn tvs(v_br: f64, i_test: f64, v_clamp: f64, i_pp: f64) -> Self {
        ClampModel {
            v_br,
            i_test,
            r_br: (v_clamp - v_br) / (i_pp - i_test),
            v_f0: 0.8,
            r_f: 0.02,
        }
    }

    /// A rectifier through two forward points, no breakdown.
    pub fn rectifier(v_f0: f64, r_f: f64) -> Self {
        ClampModel {
            v_br: f64::INFINITY,
            i_test: 1e-3,
            r_br: 1.0,
            v_f0,
            r_f,
        }
    }

    fn knee_r(&self) -> f64 {
        (self.i_test * self.r_br / std::f64::consts::LN_2).max(1e-3)
    }

    /// Current (A) from anode to cathode, and its slope, at anode-to-cathode
    /// voltage `v`.
    pub fn eval(&self, v: f64) -> (f64, f64) {
        let (f, df) = softplus(v - self.v_f0, KNEE_F);
        let (mut i, mut g) = (f / self.r_f, df / self.r_f);
        if self.v_br.is_finite() {
            // Offset so that i(−v_br) = −i_test exactly.
            let w = self.knee_r();
            let x0 = w * ((self.i_test * self.r_br / w).exp() - 1.0).ln();
            let (b, db) = softplus(-v - self.v_br + x0, w);
            i -= b / self.r_br;
            g += db / self.r_br;
        }
        (i, g)
    }
}

/// A MOSFET used as a switch: on-resistance or open, always with its body
/// diode (source → drain) and avalanche at `diode.v_br`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwitchModel {
    /// On-resistance at 25 °C (Ω).
    pub r_on_25: f64,
    /// Fractional rise of on-resistance per °C, linear about 25 °C.
    pub alpha: f64,
    /// Junction temperature (°C).
    pub t_j: f64,
    /// Off-state leakage resistance (Ω).
    pub r_off: f64,
    /// Body diode, anode = source.
    pub diode: ClampModel,
    /// Channel commanded on.
    pub on: bool,
}

impl SwitchModel {
    /// Channel resistance in the present state and temperature.
    pub fn r_ch(&self) -> f64 {
        if self.on {
            self.r_on_25 * (1.0 + self.alpha * (self.t_j - 25.0))
        } else {
            self.r_off
        }
    }
}

/// Wye-connected permanent-magnet synchronous machine with a rigid rotor.
///
/// Amplitude-invariant dq frame, magnet axis on d, phase-a axis at θ = 0:
/// `λ_d = lam_pm + ψ(ld, i_d)`, `λ_q = ψ(lq, i_q)`, torque
/// `1.5·p·(λ_d i_q − λ_q i_d)` plus the harmonic and cogging terms. Each axis
/// saturates only on its own current, which keeps the machine conservative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmsmModel {
    /// Phase resistance (Ω).
    pub r: f64,
    /// Pole pairs.
    pub pole_pairs: f64,
    /// Fundamental magnet flux linkage per phase, peak (Wb).
    pub lam_pm: f64,
    /// 5th and 7th harmonic of the phase linkage, peak (Wb), on cos(kθe).
    pub lam_5_7: [f64; 2],
    /// d-axis inductance.
    pub ld: SatInductor,
    /// q-axis inductance.
    pub lq: SatInductor,
    /// Zero-sequence inductance (H); only matters if the neutral is wired.
    pub l0: f64,
    /// Cogging torque amplitude (N·m) and its periods per mechanical turn.
    pub cogging: [f64; 2],
    /// Rotor inertia including any reflected load (kg·m²).
    pub j: f64,
    /// Viscous friction (N·m·s/rad).
    pub b: f64,
    /// External torque opposing positive rotation (N·m).
    pub load: f64,
}

const TAU3: f64 = std::f64::consts::TAU / 3.0;

impl PmsmModel {
    /// `[i_d, i_q, i_0]` of phase currents at electrical angle `th`.
    pub fn park(&self, i: [f64; 3], th: f64) -> [f64; 3] {
        let mut o = [0.0, 0.0, (i[0] + i[1] + i[2]) / 3.0];
        for (k, ik) in i.iter().enumerate() {
            let (s, c) = (th - TAU3 * k as f64).sin_cos();
            o[0] += 2.0 / 3.0 * c * ik;
            o[1] -= 2.0 / 3.0 * s * ik;
        }
        o
    }

    /// Phase flux linkages at phase currents `i` and electrical angle `th`,
    /// with the 3×3 incremental inductance.
    pub fn flux(&self, i: [f64; 3], th: f64) -> ([f64; 3], [[f64; 3]; 3]) {
        let [id, iq, i0] = self.park(i, th);
        let (fd, fq) = (self.lam_pm + self.ld.flux(id), self.lq.flux(iq));
        let (ld, lq) = (self.ld.l(id), self.lq.l(iq));
        let cs: [(f64, f64); 3] = std::array::from_fn(|k| (th - TAU3 * k as f64).sin_cos());
        let lam = std::array::from_fn(|k| {
            let (s, c) = cs[k];
            fd * c - fq * s + self.l0 * i0 + self.harmonics(th - TAU3 * k as f64).0
        });
        let l = std::array::from_fn(|a| {
            std::array::from_fn(|b| {
                2.0 / 3.0 * (ld * cs[a].1 * cs[b].1 + lq * cs[a].0 * cs[b].0) + self.l0 / 3.0
            })
        });
        (lam, l)
    }

    /// Harmonic linkage and its derivative at phase angle `x`.
    fn harmonics(&self, x: f64) -> (f64, f64) {
        let [a5, a7] = self.lam_5_7;
        (
            a5 * (5.0 * x).cos() + a7 * (7.0 * x).cos(),
            -5.0 * a5 * (5.0 * x).sin() - 7.0 * a7 * (7.0 * x).sin(),
        )
    }

    /// Electromagnetic plus cogging torque (N·m).
    pub fn torque(&self, i: [f64; 3], theta_m: f64) -> f64 {
        let th = theta_m * self.pole_pairs;
        let [id, iq, _] = self.park(i, th);
        let mut t =
            1.5 * self.pole_pairs * ((self.lam_pm + self.ld.flux(id)) * iq - self.lq.flux(iq) * id);
        for (k, ik) in i.iter().enumerate() {
            t += self.pole_pairs * ik * self.harmonics(th - TAU3 * k as f64).1;
        }
        t - self.cogging[0] * (self.cogging[1] * theta_m).sin()
    }
}

/// A power-stage device and the nodes it connects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PowerDevice {
    /// Bias-dependent capacitor.
    Mlcc {
        /// Positive terminal.
        p: usize,
        /// Negative terminal.
        n: usize,
        /// Model.
        model: MlccModel,
    },
    /// Saturating inductor.
    SatInductor {
        /// Positive terminal.
        p: usize,
        /// Negative terminal.
        n: usize,
        /// Model.
        model: SatInductor,
    },
    /// Diode, Zener or TVS.
    Clamp {
        /// Anode.
        a: usize,
        /// Cathode.
        k: usize,
        /// Model.
        model: ClampModel,
    },
    /// MOSFET as a switch. The reported current flows drain → source.
    Switch {
        /// Drain.
        d: usize,
        /// Source.
        s: usize,
        /// Model.
        model: SwitchModel,
    },
    /// Three-phase machine. The reported current is phase a's.
    Pmsm {
        /// Phase terminals.
        abc: [usize; 3],
        /// Neutral node (give it a node of its own if it is not wired).
        n: usize,
        /// Model.
        model: PmsmModel,
    },
}

/// Companion history of a [`PowerDevice`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct PowerState {
    pub v: f64,
    /// Terminal currents; two-terminal devices use slot 0.
    pub i: [f64; 3],
    /// Flux linkages.
    pub lam: [f64; 3],
    pub init: bool,
}

/// Solve the 3×3 system `m·x = b` by Cramer's rule.
fn solve3(m: &[[f64; 3]; 3], b: [f64; 3]) -> [f64; 3] {
    let det = |a: &[[f64; 3]; 3]| {
        a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
            - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
            + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
    };
    let d = det(m);
    std::array::from_fn(|c| {
        let mut t = *m;
        for r in 0..3 {
            t[r][c] = b[r];
        }
        det(&t) / d
    })
}

impl PowerDevice {
    /// The main current-carrying terminal pair.
    pub fn terminals(&self) -> (usize, usize) {
        match *self {
            PowerDevice::Mlcc { p, n, .. } | PowerDevice::SatInductor { p, n, .. } => (p, n),
            PowerDevice::Clamp { a, k, .. } => (a, k),
            PowerDevice::Switch { d, s, .. } => (d, s),
            PowerDevice::Pmsm { abc, n, .. } => (abc[0], n),
        }
    }

    /// Power absorbed (W) at node voltages `v` with terminal currents `i`.
    pub(crate) fn power(&self, v: &[f64], i: [f64; 3]) -> f64 {
        match *self {
            PowerDevice::Pmsm { abc, n, .. } => {
                (0..3).map(|k| (v[abc[k]] - v[n]) * i[k]).sum::<f64>()
            }
            _ => {
                let (p, n) = self.terminals();
                (v[p] - v[n]) * i[0]
            }
        }
    }

    /// Terminal currents at node voltages `v`, and `di/dv`. The single place
    /// that defines each device's discretised law: the Newton stamp, the
    /// committed current and the history update all come from it.
    fn law(
        &self,
        v: &[f64],
        st: &PowerState,
        omega: f64,
        theta: f64,
        dt: f64,
        integ: Integrator,
    ) -> ([f64; 3], [[f64; 3]; 3], [f64; 3]) {
        let two = |i: f64, g: f64| ([i, 0.0, 0.0], [[g, 0.0, 0.0], [0.0; 3], [0.0; 3]], [0.0; 3]);
        let trap = integ == Integrator::Trapezoidal;
        match *self {
            PowerDevice::Mlcc { p, n, model } => {
                let x = v[p] - v[n];
                let k = if trap { 2.0 / dt } else { 1.0 / dt };
                let hist = if trap { st.i[0] } else { 0.0 };
                two(k * (model.q(x) - model.q(st.v)) - hist, k * model.c(x))
            }
            PowerDevice::SatInductor { p, n, model } => {
                let x = v[p] - v[n];
                let lam = if trap {
                    st.lam[0] + 0.5 * dt * (x + st.v)
                } else {
                    st.lam[0] + dt * x
                };
                let i = model.current(lam);
                let g = if trap { 0.5 * dt } else { dt } / model.l(i);
                (
                    [i, 0.0, 0.0],
                    [[g, 0.0, 0.0], [0.0; 3], [0.0; 3]],
                    [lam, 0.0, 0.0],
                )
            }
            PowerDevice::Clamp { a, k, model } => {
                let (i, g) = model.eval(v[a] - v[k]);
                two(i, g)
            }
            PowerDevice::Switch { d, s, model } => {
                let x = v[d] - v[s];
                let (i, g) = model.diode.eval(-x);
                let r = model.r_ch();
                two(x / r - i, 1.0 / r + g)
            }
            PowerDevice::Pmsm { abc, n, model } => {
                // Backward Euler regardless of `integ`: the winding time
                // constant is far longer than any step that resolves PWM.
                let th = (theta + omega * dt) * model.pole_pairs;
                let lam0 = if st.init {
                    st.lam
                } else {
                    model.flux(st.i, theta * model.pole_pairs).0
                };
                let mut i = st.i;
                let mut out = model.flux(i, th);
                let mut jac = [[0.0; 3]; 3];
                for _ in 0..50 {
                    let mut res = [0.0; 3];
                    for a in 0..3 {
                        res[a] = v[abc[a]] - v[n] - model.r * i[a] - (out.0[a] - lam0[a]) / dt;
                        jac[a] = std::array::from_fn(|b| {
                            out.1[a][b] / dt + if a == b { model.r } else { 0.0 }
                        });
                    }
                    let d = solve3(&jac, res);
                    for a in 0..3 {
                        i[a] += d[a];
                    }
                    out = model.flux(i, th);
                    if d.iter().all(|x| x.abs() < 1e-12 + 1e-13 * i[0].abs()) {
                        break;
                    }
                }
                let mut g = [[0.0; 3]; 3];
                for b in 0..3 {
                    let mut e = [0.0; 3];
                    e[b] = 1.0;
                    let col = solve3(&jac, e);
                    for a in 0..3 {
                        g[a][b] = col[a];
                    }
                }
                (i, g, out.0)
            }
        }
    }

    /// Stamp the Newton companion linearised at `guess`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stamp(
        &self,
        a: &mut [f64],
        rhs: &mut [f64],
        m: usize,
        guess: &[f64],
        st: &PowerState,
        omega: f64,
        theta: f64,
        dt: f64,
        integ: Integrator,
    ) {
        let (i, g, _) = self.law(guess, st, omega, theta, dt, integ);
        if let PowerDevice::Pmsm { abc, n, .. } = *self {
            for r in 0..3 {
                let mut ieq = i[r];
                for c in 0..3 {
                    add_a(a, m, abc[r], abc[c], g[r][c]);
                    add_a(a, m, abc[r], n, -g[r][c]);
                    add_a(a, m, n, abc[c], -g[r][c]);
                    add_a(a, m, n, n, g[r][c]);
                    ieq -= g[r][c] * (guess[abc[c]] - guess[n]);
                }
                inject(rhs, abc[r], n, -ieq);
            }
        } else {
            let (p, n) = self.terminals();
            stamp_conductance(a, m, p, n, g[0][0]);
            inject(rhs, p, n, -(i[0] - g[0][0] * (guess[p] - guess[n])));
        }
    }

    /// Commit a step at the solved voltages. Returns the new history and, for
    /// a machine, the new `(omega, theta)`.
    pub(crate) fn commit(
        &self,
        v: &[f64],
        st: &PowerState,
        omega: f64,
        theta: f64,
        dt: f64,
        integ: Integrator,
    ) -> (PowerState, f64, f64) {
        let (i, _, lam) = self.law(v, st, omega, theta, dt, integ);
        let (p, n) = self.terminals();
        let new = PowerState {
            v: v[p] - v[n],
            i,
            lam,
            init: true,
        };
        if let PowerDevice::Pmsm { model, .. } = *self {
            let th1 = theta + omega * dt;
            let t = model.torque(i, th1) - model.b * omega - model.load;
            return (new, omega + dt * t / model.j, th1);
        }
        (new, omega, theta)
    }

    /// Predicted reactive state for step control: `(state, d state/dt)`.
    pub(crate) fn predictor(&self, st: &PowerState) -> Option<(f64, f64)> {
        match *self {
            PowerDevice::Mlcc { model, .. } => Some((st.v, st.i[0] / model.c(st.v))),
            PowerDevice::SatInductor { model, .. } => Some((st.i[0], st.v / model.l(st.i[0]))),
            _ => None,
        }
    }

    /// The reactive state [`Self::predictor`] predicts.
    pub(crate) fn reactive(&self, st: &PowerState) -> f64 {
        match self {
            PowerDevice::Mlcc { .. } => st.v,
            _ => st.i[0],
        }
    }
}
