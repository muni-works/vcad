//! A simulatable board from a netlist, a bill of materials and part cards.
//!
//! The circuit is never written by hand: every device comes from a placed part,
//! wired by the nets its pins are on, with values from its card. So an error in
//! the netlist or a card reaches the simulation, which is the point.
//!
//! A part without a card is left out of the circuit, and everything about it is
//! reported as unverifiable.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::margin::{Margin, Rating, Recorder, Sample, Stress, Verdict};
use super::power::{ClampModel, MlccModel, PowerDevice, SatInductor, SwitchModel};
use super::{Circuit, CircuitEnv, Device, Integrator, MosfetModel, Polarity, StepError};

/// A placed part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    /// Reference designator.
    pub refdes: String,
    /// Part number on the bill of materials; selects the card.
    pub mpn: String,
    /// Pad number → net.
    pub pins: BTreeMap<String, String>,
}

/// Electrical behaviour of a part. Every pin is a name from [`Card::pins`] or a
/// pad number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(missing_docs)] // fields are named after their datasheet quantities, SI units
pub enum Model {
    /// Deliberately not modelled (connector, test point, logic IC).
    None {
        why: String,
    },
    Resistor {
        p: String,
        n: String,
        r: f64,
    },
    /// Four-terminal shunt.
    Shunt {
        p: String,
        n: String,
        sense_p: String,
        sense_n: String,
        r: f64,
    },
    Capacitor {
        p: String,
        n: String,
        c: f64,
    },
    Mlcc {
        p: String,
        n: String,
        c0: f64,
        c_inf: f64,
        v_half: f64,
    },
    Inductor {
        p: String,
        n: String,
        l0: f64,
        i_sat: f64,
        drop: f64,
        l_inf: f64,
        dcr: f64,
    },
    /// TVS or Zener.
    Clamp {
        a: String,
        k: String,
        v_br: f64,
        i_test: f64,
        v_clamp: f64,
        i_pp: f64,
    },
    Rectifier {
        a: String,
        k: String,
        v_f0: f64,
        r_f: f64,
    },
    Mosfet {
        d: String,
        g: String,
        s: String,
        r_on: f64,
        alpha: f64,
        v_gs_on: f64,
        v_th: f64,
        v_br: f64,
        v_f0: f64,
        r_f: f64,
        c_iss: f64,
        c_rss: f64,
        c_oss: f64,
        /// `C_oss(v)` as `[c0, c_inf, v_half]` of [`MlccModel`], instead of the
        /// constant `c_oss`.
        #[serde(default)]
        c_oss_curve: Option<[f64; 3]>,
        /// Drain-source leakage as a resistance (Ω).
        #[serde(default)]
        r_leak: Option<f64>,
        /// P-channel: `v_gs_on` and `v_th` are negative.
        #[serde(default)]
        p_channel: bool,
    },
    /// A supply pin that draws `amps` at `volts`, as a resistance.
    Load {
        p: String,
        n: String,
        volts: f64,
        amps: f64,
    },
    /// Synchronous buck with peak- and valley-current limits.
    Buck {
        vin: String,
        gnd: String,
        sw: String,
        fb: String,
        v_ref: f64,
        f_sw: f64,
        r_hs: f64,
        r_ls: f64,
        i_peak: f64,
        i_valley: f64,
        t_on_min: f64,
        t_ss: f64,
    },
    /// Linear regulator with a current limit.
    Ldo {
        vin: String,
        gnd: String,
        out: String,
        v_out: f64,
        i_limit: f64,
        r_drop: f64,
    },
    /// High-side N-FET controller: sources gate current, opens on overvoltage.
    SwitchController {
        gate: String,
        src: String,
        gnd: String,
        ov: String,
        vs: String,
        i_gate: f64,
        v_gate: f64,
        ov_rise: f64,
        ov_fall: f64,
        ov_delay: f64,
        r_off: f64,
        v_start: f64,
        /// Supply current, drawn from VS to the ground pin (A).
        #[serde(default)]
        i_supply: f64,
        /// Enable pin with its rising and falling thresholds (V, to `gnd`).
        #[serde(default)]
        en: Option<(String, f64, f64)>,
        /// Pull-up resistance (Ω) that sets the gate current instead of
        /// `i_gate`.
        #[serde(default)]
        r_pull: Option<f64>,
    },
    /// Adjustable shunt reference (TLV431 and the like) used as a comparator:
    /// the cathode sinks once `reference` passes `v_ref`, down to `v_low`.
    ShuntRef {
        k: String,
        a: String,
        reference: String,
        v_ref: f64,
        v_low: f64,
    },
    /// Three-phase gate driver: a FET whose gate net is on one of these pins
    /// becomes a commanded switch.
    BridgeDriver {
        high: [String; 3],
        low: [String; 3],
        supply: String,
        gnd: String,
        volts: f64,
        amps: f64,
    },
}

/// What is known about a part number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    /// Part number.
    pub mpn: String,
    /// Where the model numbers come from.
    pub source: String,
    /// Pin name → pads.
    #[serde(default)]
    pub pins: BTreeMap<String, Vec<String>>,
    /// Behaviour.
    pub model: Model,
    /// Printed limits.
    #[serde(default)]
    pub ratings: Vec<Rating>,
}

/// Why a board could not be built.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BoardError {
    /// A card names a pin the placed part does not have.
    #[error("{refdes} ({mpn}): no pin '{pin}' on the board")]
    MissingPin {
        /// Part.
        refdes: String,
        /// Part number.
        mpn: String,
        /// Pin.
        pin: String,
    },
    /// Two cards for one part number.
    #[error("two cards for {0}")]
    DuplicateCard(String),
}

#[derive(Debug, Clone)]
enum Control {
    Buck {
        hs: usize,
        ls: usize,
        fb: usize,
        gnd: usize,
        v_ref: f64,
        period: f64,
        i_peak: f64,
        i_valley: f64,
        t_on_min: f64,
        t_ss: f64,
        /// Clock phase (s), integrator (A), time on (s).
        phase: f64,
        integ: f64,
        t_on: f64,
    },
    BuckAverage {
        out: usize,
        draw: usize,
        vin: usize,
        fb: usize,
        gnd: usize,
        v_ref: f64,
        i_max: f64,
        r: f64,
        t_ss: f64,
        integ: f64,
        inner: f64,
    },
    Ldo {
        src: usize,
        vin: usize,
        out: usize,
        gnd: usize,
        v_out: f64,
        i_limit: f64,
        r_drop: f64,
        integ: f64,
    },
    Switch {
        src: usize,
        en: Option<(usize, f64, f64)>,
        enabled: bool,
        r_pull: Option<f64>,
        off: usize,
        gate: usize,
        s: usize,
        gnd: usize,
        ov: usize,
        vs: usize,
        i_gate: f64,
        v_gate: f64,
        rise: f64,
        fall: f64,
        delay: f64,
        v_start: f64,
        tripped: bool,
        pending: f64,
    },
}

#[derive(Debug, Clone)]
struct PartState {
    refdes: String,
    card: Option<usize>,
    /// Main terminals.
    main: (usize, usize),
    /// Devices whose current adds up to the part's, with sign.
    current: Vec<(usize, f64)>,
    /// Devices whose `v·i` is heat in this part.
    heat: Vec<usize>,
    /// One per rating, with its pin nodes (`None`: pin not in the circuit).
    recorders: Vec<(Recorder, Option<(usize, usize)>)>,
    gate: Option<String>,
    /// Heat absorbed so far (J) and its peak rate (W).
    absorbed: (f64, f64),
}

/// A board ready to run.
#[derive(Debug, Clone)]
pub struct Board {
    env: CircuitEnv,
    nets: BTreeMap<String, usize>,
    /// Nets with at least one device on them.
    live: BTreeSet<usize>,
    cards: Vec<Card>,
    parts: Vec<PartState>,
    controls: Vec<Control>,
    legs: Option<[(usize, usize); 3]>,
    /// Lowest and highest voltage of every node.
    range: Vec<(f64, f64)>,
    broken: Option<StepError>,
}

/// How buck converters are represented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuckModel {
    /// Every switching cycle: ripple, peak currents, inductor saturation.
    Switching,
    /// Cycle average, for runs of many milliseconds. Peak inductor current is
    /// then missing its ripple.
    Averaged,
}

/// Assembles a [`Board`]; a scenario adds its sources and loads here.
#[derive(Debug, Clone)]
pub struct BoardBuilder {
    circuit: Circuit,
    nets: BTreeMap<String, usize>,
    live: BTreeSet<usize>,
    cards: Vec<Card>,
    parts: Vec<PartState>,
    controls: Vec<Control>,
    legs: Option<[(usize, usize); 3]>,
    buck: BuckModel,
}

impl BoardBuilder {
    /// Elaborate `parts` with `cards`. `ground` is the reference net.
    pub fn new(parts: &[Placed], cards: Vec<Card>, ground: &str) -> Result<Self, BoardError> {
        Self::with_buck(parts, cards, ground, BuckModel::Switching)
    }

    /// [`BoardBuilder::new`] with a choice of buck model.
    pub fn with_buck(
        parts: &[Placed],
        cards: Vec<Card>,
        ground: &str,
        buck: BuckModel,
    ) -> Result<Self, BoardError> {
        let mut index = BTreeMap::new();
        for (k, c) in cards.iter().enumerate() {
            if index.insert(c.mpn.clone(), k).is_some() {
                return Err(BoardError::DuplicateCard(c.mpn.clone()));
            }
        }
        let mut b = BoardBuilder {
            circuit: Circuit::new(),
            nets: BTreeMap::from([(ground.to_string(), 0)]),
            live: BTreeSet::from([0]),
            cards,
            parts: vec![],
            controls: vec![],
            legs: None,
            buck,
        };
        // Gate nets the bridge drivers own, before any FET is built.
        let mut driven = BTreeSet::new();
        let mut driver = None;
        for p in parts {
            let Some(&k) = index.get(&p.mpn) else {
                continue;
            };
            if let Model::BridgeDriver { high, low, .. } = &b.cards[k].model {
                let nets = |pins: &[String; 3]| -> Result<Vec<String>, BoardError> {
                    pins.iter().map(|x| pin_net(p, &b.cards[k], x)).collect()
                };
                let (h, l) = (nets(high)?, nets(low)?);
                driven.extend(h.iter().chain(&l).cloned());
                driver = Some((h, l));
            }
        }
        for p in parts {
            let card = index.get(&p.mpn).copied();
            b.place(p, card, &driven)?;
        }
        if let Some((h, l)) = driver {
            let find = |net: &String| {
                b.parts
                    .iter()
                    .find(|p| p.gate.as_ref() == Some(net))
                    .and_then(|p| p.current.first().map(|c| c.0))
            };
            let legs: Option<Vec<_>> = h
                .iter()
                .zip(&l)
                .map(|(h, l)| Some((find(h)?, find(l)?)))
                .collect();
            b.legs = legs.map(|v| [v[0], v[1], v[2]]);
        }
        Ok(b)
    }

    /// Node of `net`, created if new.
    pub fn net(&mut self, net: &str) -> usize {
        if let Some(&n) = self.nets.get(net) {
            return n;
        }
        let n = self.circuit.node();
        // Keeps a node reached only through off switches or capacitors defined.
        self.circuit.add(Device::Resistor { p: n, n: 0, r: 1e9 });
        self.nets.insert(net.to_string(), n);
        n
    }

    /// Add a device that is not on the board: a source, cable or load.
    pub fn add(&mut self, d: Device) -> usize {
        let (p, n) = d.terminals();
        self.live.extend([p, n]);
        if let Device::Power(PowerDevice::Pmsm { abc, n, .. }) = d {
            self.live.extend(abc);
            self.live.insert(n);
        }
        self.circuit.add(d)
    }

    fn place(
        &mut self,
        p: &Placed,
        card: Option<usize>,
        driven: &BTreeSet<String>,
    ) -> Result<(), BoardError> {
        let mut st = PartState {
            refdes: p.refdes.clone(),
            card,
            main: (0, 0),
            current: vec![],
            heat: vec![],
            recorders: vec![],
            gate: None,
            absorbed: (0.0, 0.0),
        };
        let Some(k) = card else {
            self.parts.push(st);
            return Ok(());
        };
        let c = self.cards[k].clone();
        macro_rules! pin {
            ($x:expr) => {{
                let net = pin_net(p, &c, $x)?;
                self.net(&net)
            }};
        }
        match &c.model {
            Model::None { .. } => {}
            Model::Resistor { p: a, n: b, r } => {
                st.main = (pin!(a), pin!(b));
                let id = self.add(Device::Resistor {
                    p: st.main.0,
                    n: st.main.1,
                    r: *r,
                });
                st.current.push((id, 1.0));
                st.heat.push(id);
            }
            Model::Load {
                p: a,
                n: b,
                volts,
                amps,
            } => {
                st.main = (pin!(a), pin!(b));
                let id = self.add(Device::Resistor {
                    p: st.main.0,
                    n: st.main.1,
                    r: volts / amps,
                });
                st.current.push((id, 1.0));
                st.heat.push(id);
            }
            Model::Shunt {
                p: a,
                n: b,
                sense_p,
                sense_n,
                r,
            } => {
                st.main = (pin!(a), pin!(b));
                let (sp, sn) = (pin!(sense_p), pin!(sense_n));
                let id = self.add(Device::Resistor {
                    p: st.main.0,
                    n: st.main.1,
                    r: *r,
                });
                self.add(Device::Resistor {
                    p: st.main.0,
                    n: sp,
                    r: 1e-3,
                });
                self.add(Device::Resistor {
                    p: st.main.1,
                    n: sn,
                    r: 1e-3,
                });
                st.current.push((id, 1.0));
                st.heat.push(id);
            }
            Model::Capacitor { p: a, n: b, c } => {
                st.main = (pin!(a), pin!(b));
                let id = self.add(Device::Capacitor {
                    p: st.main.0,
                    n: st.main.1,
                    c: *c,
                });
                st.current.push((id, 1.0));
            }
            Model::Mlcc {
                p: a,
                n: b,
                c0,
                c_inf,
                v_half,
            } => {
                st.main = (pin!(a), pin!(b));
                let model = MlccModel {
                    c0: *c0,
                    c_inf: *c_inf,
                    v_half: *v_half,
                };
                let id = self.add(Device::Power(PowerDevice::Mlcc {
                    p: st.main.0,
                    n: st.main.1,
                    model,
                }));
                st.current.push((id, 1.0));
            }
            Model::Inductor {
                p: a,
                n: b,
                l0,
                i_sat,
                drop,
                l_inf,
                dcr,
            } => {
                st.main = (pin!(a), pin!(b));
                let mid = self.net(&format!("{}#dcr", p.refdes));
                let model = SatInductor::from_isat(*l0, *i_sat, *drop, *l_inf);
                let id = self.add(Device::Power(PowerDevice::SatInductor {
                    p: st.main.0,
                    n: mid,
                    model,
                }));
                let r = self.add(Device::Resistor {
                    p: mid,
                    n: st.main.1,
                    r: *dcr,
                });
                st.current.push((id, 1.0));
                st.heat.push(r);
            }
            Model::Clamp {
                a,
                k,
                v_br,
                i_test,
                v_clamp,
                i_pp,
            } => {
                let (a, k) = (pin!(a), pin!(k));
                // Reported cathode to anode, the direction a clamp works in.
                st.main = (k, a);
                let model = ClampModel::tvs(*v_br, *i_test, *v_clamp, *i_pp);
                let id = self.add(Device::Power(PowerDevice::Clamp { a, k, model }));
                st.current.push((id, -1.0));
                st.heat.push(id);
            }
            Model::Rectifier { a, k, v_f0, r_f } => {
                st.main = (pin!(a), pin!(k));
                let model = ClampModel::rectifier(*v_f0, *r_f);
                let id = self.add(Device::Power(PowerDevice::Clamp {
                    a: st.main.0,
                    k: st.main.1,
                    model,
                }));
                st.current.push((id, 1.0));
                st.heat.push(id);
            }
            Model::Mosfet {
                d,
                g,
                s,
                r_on,
                alpha,
                v_gs_on,
                v_th,
                v_br,
                v_f0,
                r_f,
                c_iss,
                c_rss,
                c_oss,
                c_oss_curve,
                r_leak,
                p_channel,
            } => {
                let gate_net = pin_net(p, &c, g)?;
                let (d, s) = (pin!(d), pin!(s));
                st.main = (d, s);
                let diode = ClampModel {
                    v_br: *v_br,
                    i_test: 1e-3,
                    r_br: 0.02,
                    v_f0: *v_f0,
                    r_f: *r_f,
                };
                if driven.contains(&gate_net) {
                    let model = SwitchModel {
                        r_on_25: *r_on,
                        alpha: *alpha,
                        t_j: 25.0,
                        r_off: 1e7,
                        diode,
                        on: false,
                    };
                    let id = self.add(Device::Power(PowerDevice::Switch { d, s, model }));
                    st.current.push((id, 1.0));
                    st.heat.push(id);
                } else {
                    let g = self.net(&gate_net);
                    let kp = 1.0 / (r_on * (v_gs_on - v_th).abs());
                    let model = MosfetModel {
                        kp,
                        vt0: *v_th,
                        lambda: 0.0,
                        polarity: if *p_channel { Polarity::P } else { Polarity::N },
                    };
                    let id = self.add(Device::Mosfet { d, g, s, model });
                    let (a, k) = if *p_channel { (d, s) } else { (s, d) };
                    let body = self.add(Device::Power(PowerDevice::Clamp { a, k, model: diode }));
                    self.add(Device::Capacitor {
                        p: g,
                        n: s,
                        c: c_iss - c_rss,
                    });
                    self.add(Device::Capacitor {
                        p: g,
                        n: d,
                        c: *c_rss,
                    });
                    self.add(match *c_oss_curve {
                        Some([c0, c_inf, v_half]) => Device::Power(PowerDevice::Mlcc {
                            p: d,
                            n: s,
                            model: MlccModel {
                                c0,
                                c_inf: c_inf - c_rss,
                                v_half,
                            },
                        }),
                        None => Device::Capacitor {
                            p: d,
                            n: s,
                            c: c_oss - c_rss,
                        },
                    });
                    self.live.insert(g);
                    let along = if *p_channel { 1.0 } else { -1.0 };
                    st.current.extend([(id, 1.0), (body, along)]);
                    st.heat.extend([id, body]);
                }
                if let Some(r) = *r_leak {
                    let id = self.add(Device::Resistor { p: d, n: s, r });
                    st.current.push((id, 1.0));
                    st.heat.push(id);
                }
                st.gate = Some(gate_net);
            }
            Model::BridgeDriver {
                supply,
                gnd,
                volts,
                amps,
                ..
            } => {
                st.main = (pin!(supply), pin!(gnd));
                let id = self.add(Device::Resistor {
                    p: st.main.0,
                    n: st.main.1,
                    r: volts / amps,
                });
                st.current.push((id, 1.0));
                st.heat.push(id);
            }
            Model::Buck {
                vin,
                gnd,
                sw,
                fb,
                v_ref,
                f_sw,
                r_hs,
                r_ls,
                i_peak,
                i_valley,
                t_on_min,
                t_ss,
            } => {
                let (vin, gnd, sw, fb) = (pin!(vin), pin!(gnd), pin!(sw), pin!(fb));
                st.main = (vin, gnd);
                if self.buck == BuckModel::Averaged {
                    let out = self.add(Device::VSource {
                        p: sw,
                        n: gnd,
                        v: 0.0,
                    });
                    let draw = self.add(Device::ISource {
                        p: gnd,
                        n: vin,
                        i: 0.0,
                    });
                    st.current.push((draw, 1.0));
                    self.controls.push(Control::BuckAverage {
                        out,
                        draw,
                        vin,
                        fb,
                        gnd,
                        v_ref: *v_ref,
                        i_max: *i_valley,
                        r: 0.5 * (r_hs + r_ls),
                        t_ss: *t_ss,
                        integ: 0.0,
                        inner: 0.0,
                    });
                } else {
                    let diode = ClampModel::rectifier(0.7, 0.2);
                    let fet = |r: f64| SwitchModel {
                        r_on_25: r,
                        alpha: 0.0,
                        t_j: 25.0,
                        r_off: 1e7,
                        diode,
                        on: false,
                    };
                    let hs = self.add(Device::Power(PowerDevice::Switch {
                        d: vin,
                        s: sw,
                        model: fet(*r_hs),
                    }));
                    let ls = self.add(Device::Power(PowerDevice::Switch {
                        d: sw,
                        s: gnd,
                        model: fet(*r_ls),
                    }));
                    st.current.push((hs, 1.0));
                    st.heat.extend([hs, ls]);
                    self.controls.push(Control::Buck {
                        hs,
                        ls,
                        fb,
                        gnd,
                        v_ref: *v_ref,
                        period: 1.0 / f_sw,
                        i_peak: *i_peak,
                        i_valley: *i_valley,
                        t_on_min: *t_on_min,
                        t_ss: *t_ss,
                        phase: 0.0,
                        integ: 0.0,
                        t_on: 0.0,
                    });
                }
            }
            Model::Ldo {
                vin,
                gnd,
                out,
                v_out,
                i_limit,
                r_drop,
            } => {
                let (vin, gnd, out) = (pin!(vin), pin!(gnd), pin!(out));
                st.main = (vin, out);
                let src = self.add(Device::ISource {
                    p: out,
                    n: vin,
                    i: 0.0,
                });
                st.current.push((src, 1.0));
                st.heat.push(src);
                self.controls.push(Control::Ldo {
                    src,
                    vin,
                    out,
                    gnd,
                    v_out: *v_out,
                    i_limit: *i_limit,
                    r_drop: *r_drop,
                    integ: 0.0,
                });
            }
            Model::ShuntRef {
                k,
                a,
                reference,
                v_ref,
                v_low,
            } => {
                st.main = (pin!(k), pin!(a));
                let g = pin!(reference);
                let mid = self.net(&format!("{}#k", p.refdes));
                let i = self.add(Device::Power(PowerDevice::Clamp {
                    a: st.main.0,
                    k: mid,
                    model: ClampModel::rectifier(*v_low, 1.0),
                }));
                // A millivolt over the reference sinks tens of microamperes.
                let model = MosfetModel {
                    kp: 50.0,
                    vt0: *v_ref,
                    lambda: 0.0,
                    polarity: Polarity::N,
                };
                self.add(Device::Mosfet {
                    d: mid,
                    g,
                    s: st.main.1,
                    model,
                });
                st.current.push((i, 1.0));
            }
            Model::SwitchController {
                gate,
                src,
                gnd,
                ov,
                vs,
                i_gate,
                v_gate,
                ov_rise,
                ov_fall,
                ov_delay,
                r_off,
                v_start,
                i_supply,
                en,
                r_pull,
            } => {
                let (gate, s, gnd, ov, vs) = (pin!(gate), pin!(src), pin!(gnd), pin!(ov), pin!(vs));
                st.main = (vs, gnd);
                if *i_supply > 0.0 {
                    self.add(Device::Resistor {
                        p: vs,
                        n: gnd,
                        r: 48.0 / i_supply,
                    });
                }
                // The charge pump is referred to ground: its supply current is
                // microamperes and is not drawn from VS here.
                let src = self.add(Device::ISource {
                    p: gate,
                    n: 0,
                    i: 0.0,
                });
                let diode = ClampModel::rectifier(0.7, 1.0);
                let model = SwitchModel {
                    r_on_25: *r_off,
                    alpha: 0.0,
                    t_j: 25.0,
                    r_off: 1e8,
                    diode,
                    on: true,
                };
                let off = self.add(Device::Power(PowerDevice::Switch { d: gate, s, model }));
                let en = match en {
                    Some((pin, rise, fall)) => Some((pin!(pin), *rise, *fall)),
                    None => None,
                };
                self.controls.push(Control::Switch {
                    en,
                    enabled: false,
                    r_pull: *r_pull,
                    src,
                    off,
                    gate,
                    s,
                    gnd,
                    ov,
                    vs,
                    i_gate: *i_gate,
                    v_gate: *v_gate,
                    rise: *ov_rise,
                    fall: *ov_fall,
                    delay: *ov_delay,
                    v_start: *v_start,
                    tripped: false,
                    pending: 0.0,
                });
            }
        }
        for r in &c.ratings {
            let nodes = match &r.stress {
                Stress::Voltage { p: a, n: b } => {
                    let a = pin!(a);
                    let b = match b {
                        Some(b) => pin!(b),
                        None => 0,
                    };
                    Some((a, b))
                }
                Stress::Slew { p: a, .. } => Some((pin!(a), 0)),
                _ => None,
            };
            st.recorders.push((Recorder::new(r.stress.clone()), nodes));
        }
        self.parts.push(st);
        Ok(())
    }

    /// Finish, with an initial step size.
    pub fn build(self, dt: f64) -> Board {
        let mut env = CircuitEnv::new(self.circuit, dt);
        env.set_integrator(Integrator::Trapezoidal);
        // SPICE's usual 1 uV. Shunts and gigaohm leaks share a matrix, so rounding
        // alone can reach a few hundred nanovolts.
        env.set_newton_tolerance(1e-6);
        let range = vec![(f64::INFINITY, f64::NEG_INFINITY); env.node_v.len()];
        Board {
            env,
            nets: self.nets,
            live: self.live,
            cards: self.cards,
            parts: self.parts,
            controls: self.controls,
            range,
            legs: self.legs,
            broken: None,
        }
    }
}

fn pin_net(p: &Placed, c: &Card, pin: &str) -> Result<String, BoardError> {
    // A name may cover several pads; the board must connect them, and the
    // first one that is wired speaks for the group.
    let own = [pin.to_string()];
    let pads = c.pins.get(pin).map_or(&own[..], |v| &v[..]);
    pads.iter()
        .find_map(|x| p.pins.get(x))
        .cloned()
        .ok_or_else(|| BoardError::MissingPin {
            refdes: p.refdes.clone(),
            mpn: p.mpn.clone(),
            pin: pin.into(),
        })
}

impl Board {
    /// The underlying simulation, for sources and initial conditions.
    pub fn env(&mut self) -> &mut CircuitEnv {
        &mut self.env
    }

    /// Voltage of a net to ground.
    pub fn volts(&self, net: &str) -> Option<f64> {
        self.nets.get(net).map(|&n| self.env.node_v[n])
    }

    /// Bridge switches as `(high, low)` device ids for legs A, B, C.
    pub fn legs(&self) -> Option<[(usize, usize); 3]> {
        self.legs
    }

    /// Lowest and highest voltage a net has had since recording began.
    pub fn range(&self, net: &str) -> Option<(f64, f64)> {
        self.nets.get(net).map(|&n| self.range[n])
    }

    /// Heat a part has absorbed since recording began (J), and its peak (W).
    pub fn absorbed(&self, refdes: &str) -> Option<(f64, f64)> {
        let p = self.parts.iter().find(|p| p.refdes == refdes)?;
        (!p.heat.is_empty()).then_some(p.absorbed)
    }

    /// Device ids carrying a part's current, with signs.
    pub fn devices(&self, refdes: &str) -> Option<&[(usize, f64)]> {
        self.parts
            .iter()
            .find(|p| p.refdes == refdes)
            .map(|p| &p.current[..])
    }

    /// Give every net and capacitor the voltage it would have with the listed
    /// nets held there and everything else at ground.
    pub fn precharge(&mut self, volts: &[(&str, f64)]) {
        for &(net, v) in volts {
            if let Some(&n) = self.nets.get(net) {
                self.env.seed_node(n, v);
            }
        }
        for id in 0..self.env.circuit.devices.len() {
            let d = self.env.circuit.devices[id];
            if matches!(
                d,
                Device::Capacitor { .. } | Device::Power(PowerDevice::Mlcc { .. })
            ) {
                let (p, n) = d.terminals();
                let v = self.env.node_v[p] - self.env.node_v[n];
                self.env.precharge(id, v);
            }
        }
    }

    /// Forget the stresses so far (a run-in that is not part of the scenario).
    pub fn restart_recorders(&mut self) {
        self.range.fill((f64::INFINITY, f64::NEG_INFINITY));
        for p in &mut self.parts {
            p.absorbed = (0.0, 0.0);
            let ratings = p.card.map_or(&[][..], |c| &self.cards[c].ratings);
            for ((rec, _), r) in p.recorders.iter_mut().zip(ratings) {
                *rec = Recorder::new(r.stress.clone());
            }
        }
    }

    /// Advance by `dt`: controllers act on the present state, the circuit is
    /// solved, stresses are recorded. After a failed solve nothing this board
    /// reports can be a pass.
    pub fn step(&mut self, dt: f64) -> Result<(), StepError> {
        let mut controls = std::mem::take(&mut self.controls);
        for c in &mut controls {
            c.act(&mut self.env, dt);
        }
        self.controls = controls;
        self.env.set_dt(dt);
        if let Err(e) = self.env.try_step() {
            self.broken.get_or_insert(e);
            return Err(e);
        }
        let (v, i) = (&self.env.node_v, &self.env.dev_i);
        for (r, &x) in self.range.iter_mut().zip(v) {
            *r = (r.0.min(x), r.1.max(x));
        }
        for p in &mut self.parts {
            let main = v[p.main.0] - v[p.main.1];
            let amps = p.current.iter().map(|&(id, s)| s * i[id]).sum();
            let heat: f64 = p
                .heat
                .iter()
                .map(|&id| {
                    let (a, b) = self.env.circuit.devices[id].terminals();
                    let x = (v[a] - v[b]) * i[id];
                    // An LDO's pass element is a source pushing in → out.
                    if matches!(self.env.circuit.devices[id], Device::ISource { .. }) {
                        x.abs()
                    } else {
                        x
                    }
                })
                .sum();
            p.absorbed.0 += heat * dt;
            p.absorbed.1 = p.absorbed.1.max(heat);
            for (rec, nodes) in &mut p.recorders {
                let volts = match nodes {
                    Some((a, b)) if self.live.contains(a) && self.live.contains(b) => v[*a] - v[*b],
                    Some(_) => continue,
                    None => main.abs(),
                };
                rec.push(Sample {
                    t: self.env.time,
                    dt,
                    v: volts,
                    i: amps,
                    p: heat,
                });
            }
        }
        Ok(())
    }

    /// `sustained`: the recorded stretch is a snapshot of a steady state, see
    /// [`Recorder::margin`].
    ///
    /// Every rating of every part. Parts without a card, and cards without
    /// ratings, appear as unverifiable.
    pub fn margins(&self, rel_unc: f64, provides: &[String], sustained: bool) -> Vec<Margin> {
        let broken = self.broken.map(|e| e.to_string());
        let gap = |p: &PartState, reason: String| Margin {
            part: p.refdes.clone(),
            rating: "all".into(),
            value: None,
            limit: None,
            margin: None,
            at: None,
            source: String::new(),
            verdict: Verdict::Unverifiable { reason },
        };
        let mut out = vec![];
        for p in &self.parts {
            let Some(card) = p.card.map(|c| &self.cards[c]) else {
                out.push(gap(p, "no part card".into()));
                continue;
            };
            if card.ratings.is_empty() {
                let why = match &card.model {
                    Model::None { why } => format!("not modelled: {why}"),
                    _ => "card has no ratings".into(),
                };
                out.push(gap(p, why));
            }
            for ((rec, _), r) in p.recorders.iter().zip(&card.ratings) {
                // Current and heat of a part without devices were never computed.
                let hollow = p.current.is_empty()
                    && !matches!(r.stress, Stress::Voltage { .. } | Stress::Slew { .. });
                let why = broken
                    .as_deref()
                    .or(hollow.then_some("part current is not modelled"));
                out.push(rec.margin(&p.refdes, r, rel_unc, provides, sustained, why));
            }
        }
        out
    }
}

impl Control {
    fn act(&mut self, env: &mut CircuitEnv, dt: f64) {
        let v = |env: &CircuitEnv, n: usize| env.node_v[n];
        match self {
            Control::Buck {
                hs,
                ls,
                fb,
                gnd,
                v_ref,
                period,
                i_peak,
                i_valley,
                t_on_min,
                t_ss,
                phase,
                integ,
                t_on,
            } => {
                let on = env.value(*hs) == Some(1.0);
                let i_hs = env.dev_i[*hs];
                let i_ls = -env.dev_i[*ls];
                let target = *v_ref * (env.time / *t_ss).min(1.0);
                let err = target - (v(env, *fb) - v(env, *gnd));
                // Peak-current command from a PI on the feedback error.
                *integ = (*integ + err * dt * 2e5).clamp(0.0, *i_peak);
                let cmd = (*integ + 4.0 * err).clamp(0.0, *i_peak);
                *phase += dt;
                let mut next = on;
                if on {
                    *t_on += dt;
                    if *t_on >= *t_on_min && (i_hs >= cmd || *phase >= *period) {
                        next = false;
                    }
                }
                if *phase >= *period {
                    *phase = (*phase - *period).min(*period);
                    // A cycle is skipped while the low side is over its limit.
                    if i_ls < *i_valley && cmd > 0.05 * *i_peak {
                        next = true;
                        *t_on = 0.0;
                    }
                }
                if next != on {
                    env.mark_discontinuity();
                    env.set_value(*hs, next as u8 as f64);
                }
                // The low side recirculates until the current is gone.
                let low = !next && (i_ls > 0.0 || on);
                if (env.value(*ls) == Some(1.0)) != low {
                    env.mark_discontinuity();
                    env.set_value(*ls, low as u8 as f64);
                }
            }
            Control::BuckAverage {
                out,
                draw,
                vin,
                fb,
                gnd,
                v_ref,
                i_max,
                r,
                t_ss,
                integ,
                inner,
            } => {
                // Into the inductor: the source's branch current flows p → n.
                let i_l = -env.dev_i[*out];
                let head = (v(env, *vin) - v(env, *gnd)).max(0.0);
                let target = *v_ref * (env.time / *t_ss).min(1.0);
                let err = target - (v(env, *fb) - v(env, *gnd));
                *integ = (*integ + err * dt * 2e4).clamp(0.0, *i_max);
                let cmd = (*integ + 2.0 * err).clamp(0.0, *i_max);
                *inner = (*inner + (cmd - i_l) * dt * 2e4).clamp(0.0, head);
                let drive = (*inner + 0.5 * (cmd - i_l)).clamp(0.0, head);
                env.set_value(*out, drive - *r * i_l);
                // Loss-free apart from the switches: input power = drive · i.
                env.set_value(*draw, drive * i_l.max(0.0) / head.max(1.0));
            }
            Control::Ldo {
                src,
                vin,
                out,
                gnd,
                v_out,
                i_limit,
                r_drop,
                integ,
            } => {
                let (vi, vo) = (v(env, *vin), v(env, *out));
                let err = *v_out - (vo - v(env, *gnd));
                *integ = (*integ + err * dt * 1e5).clamp(0.0, *i_limit);
                let most = ((vi - vo) / *r_drop).clamp(0.0, *i_limit);
                env.set_value(*src, (*integ + 2.0 * err).clamp(0.0, most));
            }
            Control::Switch {
                src,
                en,
                enabled,
                r_pull,
                off,
                gate,
                s,
                gnd,
                ov,
                vs,
                i_gate,
                v_gate,
                rise,
                fall,
                delay,
                v_start,
                tripped,
                pending,
            } => {
                let x = v(env, *ov) - v(env, *gnd);
                let was = *tripped;
                if x > *rise {
                    *pending += dt;
                    *tripped |= *pending >= *delay;
                } else {
                    *pending = 0.0;
                    if x < *fall {
                        *tripped = false;
                    }
                }
                if let Some((pin, rise, fall)) = *en {
                    let x = v(env, pin) - v(env, *gnd);
                    *enabled = x > if *enabled { fall } else { rise };
                } else {
                    *enabled = true;
                }
                let run = *enabled && !*tripped && v(env, *vs) - v(env, *gnd) > *v_start;
                let vgs = v(env, *gate) - v(env, *s);
                // The pump tapers off over its last volt instead of chattering.
                let amps = if run {
                    match *r_pull {
                        Some(r) => (*v_gate - vgs).max(0.0) / r,
                        None => *i_gate * (*v_gate - vgs).clamp(0.0, 1.0),
                    }
                } else {
                    0.0
                };
                env.set_value(*src, amps);
                let hold = !run as u8 as f64;
                if env.value(*off) != Some(hold) {
                    env.set_value(*off, hold);
                    env.mark_discontinuity();
                } else if was != *tripped {
                    env.mark_discontinuity();
                }
            }
        }
    }
}
