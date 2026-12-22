//! Margin to rating, for every rated stress of every part.
//!
//! A part card lists the limits its datasheet gives. A recorder watches the
//! transient and keeps, for each limit, the worst value seen. The verdict
//! compares the two. Nothing here knows a part number, a net name or a known
//! bug: a problem is found because a waveform crossed a printed limit.
//!
//! The rule that matters most is what happens when the question cannot be
//! answered. A missing limit, a pin on an unsimulated net, an effect the
//! circuit does not contain, or a run with a failed solve all give
//! [`Verdict::Unverifiable`]. None of them can become a pass.

use serde::{Deserialize, Serialize};

/// What a limit applies to. Pins are datasheet pin names or numbers, resolved
/// by the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "of", rename_all = "snake_case")]
pub enum Stress {
    /// Voltage of pin `p` over pin `n` (ground if absent), instantaneous (V).
    Voltage {
        /// Pin.
        p: String,
        /// Reference pin.
        n: Option<String>,
    },
    /// Fastest rise or fall of a pin voltage (V/s), over `window` seconds.
    Slew {
        /// Pin.
        p: String,
        /// Averaging window (s): a slope shorter than this is not a slew.
        window: f64,
    },
    /// Largest instantaneous current magnitude through the part (A).
    PeakCurrent,
    /// Largest root-mean-square current over any `window` seconds (A).
    RmsCurrent {
        /// Averaging window (s).
        window: f64,
    },
    /// Largest mean dissipation over any `window` seconds (W).
    MeanPower {
        /// Averaging window (s).
        window: f64,
    },
    /// Largest energy absorbed in one uninterrupted pulse above `floor` (J).
    PulseEnergy {
        /// Dissipation (W) below which a pulse is over.
        floor: f64,
    },
    /// Safe operating area: the largest ratio of dissipated current to the
    /// current the chart allows at that voltage and pulse length. The limit is
    /// 1 by construction.
    ///
    /// Leave out the chart's on-resistance boundary: it says how much current
    /// can flow at a low voltage, not how much may.
    Soa {
        /// Chart lines, longest pulse last.
        lines: Vec<SoaLine>,
    },
}

/// One pulse-length line of an SOA chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoaLine {
    /// Pulse length (s); `f64::INFINITY` is not representable in JSON, so DC is
    /// given as any length of 10 s or more.
    pub t: f64,
    /// `(V, A)` points along the line, by increasing voltage.
    pub points: Vec<(f64, f64)>,
}

/// A printed limit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rating {
    /// Name as the datasheet gives it.
    pub name: String,
    /// The stress it limits.
    pub stress: Stress,
    /// Lower limit.
    #[serde(default)]
    pub min: Option<f64>,
    /// Upper limit.
    #[serde(default)]
    pub max: Option<f64>,
    /// Document and table the number was read from.
    pub source: String,
    /// Effects the circuit must contain for the answer to mean anything, for
    /// example `"loop_inductance"` for a drain overshoot limit.
    #[serde(default)]
    pub needs: Vec<String>,
}

/// Outcome for one limit in one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    /// The limit was exceeded.
    Fail,
    /// Within the limit, but by less than the stated uncertainty.
    Marginal,
    /// Within the limit by more than the uncertainty.
    Pass,
    /// The question was not answered.
    Unverifiable {
        /// Why.
        reason: String,
    },
}

/// A limit, what the run did to it, and the verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Margin {
    /// Reference designator.
    pub part: String,
    /// Rating name.
    pub rating: String,
    /// Worst value seen, on the side nearest its limit.
    pub value: Option<f64>,
    /// The limit it was compared to.
    pub limit: Option<f64>,
    /// `(limit − value) / |limit|` on the nearer side; negative is a failure.
    pub margin: Option<f64>,
    /// Time of the worst value (s).
    pub at: Option<f64>,
    /// Source of the limit.
    pub source: String,
    /// Verdict.
    #[serde(flatten)]
    pub verdict: Verdict,
}

/// Mean of a piecewise-constant signal over a trailing window, without storing
/// every step: the window is split into 64 bins, so the edge is blurred by at
/// most 1/64 of the window.
#[derive(Debug, Clone)]
struct Trailing {
    window: f64,
    bins: std::collections::VecDeque<(f64, f64)>,
    sum: (f64, f64),
}

impl Trailing {
    fn new(window: f64) -> Self {
        Trailing {
            window,
            bins: Default::default(),
            sum: (0.0, 0.0),
        }
    }

    /// Add `x` held for `dt`. The mean is over the full window, counting the
    /// time before the run as zero, so a short pulse is not over-reported.
    fn push(&mut self, x: f64, dt: f64) -> f64 {
        let w = self.window / 64.0;
        match self.bins.back_mut() {
            Some(b) if b.0 + dt <= w => {
                b.0 += dt;
                b.1 += x * dt;
            }
            _ => self.bins.push_back((dt, x * dt)),
        }
        self.sum.0 += dt;
        self.sum.1 += x * dt;
        while self.bins.len() > 1 && self.sum.0 - self.bins[0].0 >= self.window {
            let b = self.bins.pop_front().expect("non-empty");
            self.sum.0 -= b.0;
            self.sum.1 -= b.1;
        }
        self.sum.1 / self.sum.0.max(self.window)
    }
}

/// Current the chart allows at `v` for a pulse of length `t`, log-log
/// interpolated. Outside the printed voltage range the answer is zero, and a
/// pulse shorter than the shortest line gets that line.
pub fn soa_current(lines: &[SoaLine], v: f64, t: f64) -> f64 {
    let lerp = |x: f64, x0: f64, y0: f64, x1: f64, y1: f64| {
        let f = (x / x0).ln() / (x1 / x0).ln();
        (y0.ln() + f * (y1 / y0).ln()).exp()
    };
    let on = |l: &SoaLine| -> f64 {
        let p = &l.points;
        match p.iter().position(|q| q.0 >= v) {
            None => 0.0,
            Some(0) => p[0].1,
            Some(k) => lerp(v, p[k - 1].0, p[k - 1].1, p[k].0, p[k].1),
        }
    };
    match lines.iter().position(|l| l.t >= t) {
        None => lines.last().map_or(0.0, on),
        Some(0) => on(&lines[0]),
        Some(k) => {
            let (a, b) = (on(&lines[k - 1]), on(&lines[k]));
            if a <= 0.0 || b <= 0.0 {
                return a.min(b);
            }
            lerp(t, lines[k - 1].t, a, lines[k].t, b)
        }
    }
}

/// One step of the signals a rating needs.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sample {
    /// End of the step (s).
    pub t: f64,
    /// Step length (s).
    pub dt: f64,
    /// Voltage of interest: the rated pin pair, or the part's main terminals.
    pub v: f64,
    /// Current through the part's main terminals (A).
    pub i: f64,
    /// Power turned into heat in the part (W). Not `v·i` for a part that
    /// stores energy.
    pub p: f64,
}

/// Running worst case of one stress.
#[derive(Debug, Clone)]
pub struct Recorder {
    stress: Stress,
    lo: (f64, f64),
    hi: (f64, f64),
    mean: Option<Trailing>,
    history: std::collections::VecDeque<(f64, f64)>,
    /// Current pulse: duration, energy, and peak voltage.
    pulse: (f64, f64, f64),
    /// Time watched, and the integral behind a mean, for a sustained run.
    total: (f64, f64),
    seen: bool,
    bad: bool,
}

impl Recorder {
    /// Watch `stress`.
    pub fn new(stress: Stress) -> Self {
        let mean = match stress {
            Stress::RmsCurrent { window } | Stress::MeanPower { window } => {
                Some(Trailing::new(window))
            }
            _ => None,
        };
        Recorder {
            stress,
            lo: (f64::INFINITY, 0.0),
            hi: (f64::NEG_INFINITY, 0.0),
            mean,
            history: Default::default(),
            pulse: (0.0, 0.0, 0.0),
            total: (0.0, 0.0),
            seen: false,
            bad: false,
        }
    }

    fn note(&mut self, x: f64, t: f64) {
        self.bad |= !x.is_finite();
        self.seen = true;
        if x < self.lo.0 {
            self.lo = (x, t);
        }
        if x > self.hi.0 {
            self.hi = (x, t);
        }
    }

    /// Add one step.
    pub fn push(&mut self, s: Sample) {
        match &self.stress {
            Stress::Voltage { .. } => self.note(s.v, s.t),
            Stress::PeakCurrent => self.note(s.i.abs(), s.t),
            Stress::RmsCurrent { .. } => {
                self.total.0 += s.dt;
                self.total.1 += s.i * s.i * s.dt;
                let m = self.mean.as_mut().expect("window").push(s.i * s.i, s.dt);
                self.note(m.sqrt(), s.t);
            }
            Stress::MeanPower { .. } => {
                self.total.0 += s.dt;
                self.total.1 += s.p * s.dt;
                let m = self.mean.as_mut().expect("window").push(s.p, s.dt);
                self.note(m, s.t);
            }
            &Stress::Slew { window, .. } => {
                while self.history.len() > 1 && s.t - self.history[1].0 >= window {
                    self.history.pop_front();
                }
                if let Some(&(t0, v0)) = self.history.front() {
                    // Until a full window has passed, divide by the window.
                    self.note((s.v - v0).abs() / (s.t - t0).max(window), s.t);
                }
                self.history.push_back((s.t, s.v));
            }
            &Stress::PulseEnergy { floor } => {
                if s.p > floor {
                    self.pulse.1 += s.p * s.dt;
                } else {
                    self.pulse.1 = 0.0;
                }
                self.note(self.pulse.1, s.t);
            }
            Stress::Soa { lines } => {
                // Equivalent rectangular pulse: the energy so far at the
                // present dissipation. Follows a changing pulse without
                // assuming its shape in advance.
                let first = lines.first().map_or(1e-6, |l| l.t);
                let ratio = if s.p > 1e-3 && s.v > 0.0 {
                    self.pulse.1 += s.p * s.dt;
                    let t = (self.pulse.1 / s.p).max(first);
                    let allowed = soa_current(lines, s.v, t);
                    let edge = lines
                        .iter()
                        .filter_map(|l| l.points.last())
                        .fold(0.0, |m: f64, p| m.max(p.0));
                    if allowed > 0.0 {
                        s.p / s.v / allowed
                    } else {
                        // Past the right edge of the chart.
                        (s.v / edge).max(1.0 + 1e-9)
                    }
                } else {
                    self.pulse.1 = 0.0;
                    0.0
                };
                self.note(ratio, s.t);
            }
        }
    }

    /// Compare with `rating`. `rel_unc` is the relative uncertainty of the
    /// simulated value; `provides` lists the effects the circuit contains;
    /// `broken` is why the whole run cannot be trusted, if so.
    ///
    /// A windowed mean counts the time before the run as idle. That is right for
    /// a pulse and dangerously wrong for a snapshot of a steady state, so for a
    /// `sustained` run the mean over the run itself is used if it is larger.
    #[allow(clippy::too_many_arguments)]
    pub fn margin(
        &self,
        part: &str,
        rating: &Rating,
        rel_unc: f64,
        provides: &[String],
        sustained: bool,
        broken: Option<&str>,
    ) -> Margin {
        let mut m = Margin {
            part: part.into(),
            rating: rating.name.clone(),
            value: None,
            limit: None,
            margin: None,
            at: None,
            source: rating.source.clone(),
            verdict: Verdict::Pass,
        };
        let because = |mut m: Margin, reason: String| {
            m.verdict = Verdict::Unverifiable { reason };
            m
        };
        if let Some(b) = broken {
            return because(m, b.into());
        }
        if !self.seen {
            return because(m, "stress was never observed".into());
        }
        if self.bad {
            return because(m, "stress was not finite".into());
        }
        let mut hi = self.hi;
        if sustained && self.total.0 > 0.0 {
            let mean = self.total.1 / self.total.0;
            let x = match self.stress {
                Stress::RmsCurrent { .. } => mean.sqrt(),
                _ => mean,
            };
            if x > hi.0 {
                hi.0 = x;
            }
        }
        // Nearer side of the band, in units of the limit.
        let side = |limit: Option<f64>, (x, at): (f64, f64), sign: f64| {
            let scale = |l: f64| if l == 0.0 { 1.0 } else { l.abs() };
            limit.map(|l| (sign * (l - x) / scale(l), x, l, at))
        };
        let near = [side(rating.max, hi, 1.0), side(rating.min, self.lo, -1.0)]
            .into_iter()
            .flatten()
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((mg, x, l, at)) = near else {
            m.value = Some(hi.0);
            m.at = Some(hi.1);
            return because(m, "no limit is given".into());
        };
        m.value = Some(x);
        m.limit = Some(l);
        m.margin = Some(mg);
        m.at = Some(at);
        // An exceeded limit is a failure even if an effect is missing: every
        // effect a rating can ask for only adds stress.
        if mg < 0.0 {
            m.verdict = Verdict::Fail;
            return m;
        }
        let missing: Vec<&str> = rating
            .needs
            .iter()
            .filter(|n| !provides.contains(n))
            .map(|s| s.as_str())
            .collect();
        if !missing.is_empty() {
            let r = format!("circuit does not contain: {}", missing.join(", "));
            return because(m, r);
        }
        let scale = if l == 0.0 { 1.0 } else { l.abs() };
        if mg < rel_unc * x.abs() / scale {
            m.verdict = Verdict::Marginal;
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rating(stress: Stress, max: f64) -> Rating {
        Rating {
            name: "r".into(),
            stress,
            min: None,
            max: Some(max),
            source: "test".into(),
            needs: vec![],
        }
    }

    fn run(stress: Stress, max: f64, f: impl Fn(f64) -> (f64, f64)) -> Margin {
        let r = rating(stress.clone(), max);
        let mut rec = Recorder::new(stress);
        let dt = 1e-6;
        for k in 1..=20_000 {
            let t = k as f64 * dt;
            let (v, i) = f(t);
            rec.push(Sample {
                t,
                dt,
                v,
                i,
                p: v * i,
            });
        }
        rec.margin("X", &r, 0.05, &[], false, None)
    }

    #[test]
    fn voltage_verdicts() {
        let v = |max| {
            let p = "1".to_string();
            run(Stress::Voltage { p, n: None }, max, |_| (68.0, 0.0)).verdict
        };
        assert_eq!(v(67.0), Verdict::Fail);
        assert_eq!(v(70.0), Verdict::Marginal);
        assert_eq!(v(80.0), Verdict::Pass);
    }

    #[test]
    fn nothing_unknown_can_pass() {
        let s = Stress::PeakCurrent;
        let mut r = rating(s.clone(), 10.0);
        let mut rec = Recorder::new(s);
        let unv = |m: Margin| matches!(m.verdict, Verdict::Unverifiable { .. });
        assert!(
            unv(rec.margin("X", &r, 0.0, &[], false, None)),
            "unobserved"
        );
        rec.push(Sample {
            i: 1.0,
            ..Default::default()
        });
        assert_eq!(
            rec.margin("X", &r, 0.0, &[], false, None).verdict,
            Verdict::Pass
        );
        assert!(unv(rec.margin(
            "X",
            &r,
            0.0,
            &[],
            false,
            Some("failed solve")
        )));
        r.needs = vec!["loop_inductance".into()];
        assert!(
            unv(rec.margin("X", &r, 0.0, &[], false, None)),
            "missing effect"
        );
        let has = ["loop_inductance".to_string()];
        assert_eq!(
            rec.margin("X", &r, 0.0, &has, false, None).verdict,
            Verdict::Pass
        );
        r.max = None;
        assert!(unv(rec.margin("X", &r, 0.0, &has, false, None)), "no limit");
        r.max = Some(10.0);
        rec.push(Sample {
            i: f64::NAN,
            ..Default::default()
        });
        assert!(unv(rec.margin("X", &r, 0.0, &has, false, None)), "NaN");
    }

    #[test]
    fn windowed_stresses_match_closed_forms() {
        let tau = std::f64::consts::TAU;
        let m = run(Stress::RmsCurrent { window: 5e-3 }, 9.0, |t| {
            (0.0, 10.0 * (tau * 1e3 * t).sin())
        });
        assert!((m.value.unwrap() - 10.0 / 2f64.sqrt()).abs() < 0.08);
        // 100 W for 1 ms in a 10 ms window is 10 W.
        let m = run(Stress::MeanPower { window: 10e-3 }, 9.0, |t| {
            (10.0, if (2e-3..3e-3).contains(&t) { 10.0 } else { 0.0 })
        });
        assert!((m.value.unwrap() - 10.0).abs() < 0.05);
        assert_eq!(m.verdict, Verdict::Fail);
        // Two 100 W, 1 ms pulses do not add up.
        let m = run(Stress::PulseEnergy { floor: 1.0 }, 1.0, |t| {
            (10.0, if (t * 1e3) as i64 % 2 == 1 { 10.0 } else { 0.0 })
        });
        assert!((m.value.unwrap() - 0.1).abs() < 1e-3);
        let m = run(
            Stress::Slew {
                p: "1".into(),
                window: 10e-6,
            },
            2e6,
            |t| (3e6 * t.min(1e-4), 0.0),
        );
        assert!((m.value.unwrap() - 3e6).abs() < 1e3);
    }

    /// 10 W held for 20 ms, limit 5 W over 1 s: a pulse is fine, a snapshot of a
    /// steady state is not.
    #[test]
    fn a_short_look_at_a_steady_state_is_not_diluted() {
        let s = Stress::MeanPower { window: 1.0 };
        let mut rec = Recorder::new(s.clone());
        for k in 1..=20_000 {
            let t = k as f64 * 1e-6;
            rec.push(Sample {
                t,
                dt: 1e-6,
                v: 10.0,
                i: 1.0,
                p: 10.0,
            });
        }
        let r = rating(s, 5.0);
        let m = |sustained| rec.margin("X", &r, 0.0, &[], sustained, None);
        assert_eq!(m(false).verdict, Verdict::Pass);
        assert_eq!(m(true).verdict, Verdict::Fail);
        assert!((m(true).value.unwrap() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn soa_uses_the_pulse_so_far() {
        let line = |t: f64, i: f64| SoaLine {
            t,
            points: vec![(1.0, i), (100.0, i / 100.0)],
        };
        let lines = vec![line(1e-4, 1000.0), line(1e-2, 100.0)];
        assert!((soa_current(&lines, 10.0, 1e-4) - 100.0).abs() < 1e-9);
        assert!((soa_current(&lines, 10.0, 1e-3) - 1000f64.sqrt()).abs() < 1e-6);
        assert_eq!(soa_current(&lines, 200.0, 1e-4), 0.0);
        // 5 A at 10 V: allowed for 10 ms (10 A), half used.
        let m = run(Stress::Soa { lines }, 1.0, |t| {
            (10.0, if t < 1e-2 { 5.0 } else { 0.0 })
        });
        assert!((m.value.unwrap() - 0.5).abs() < 0.01, "{m:?}");
    }
}
