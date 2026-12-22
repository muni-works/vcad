//! Boards elaborated from a netlist and part cards.

use std::collections::BTreeMap;

use vcad_ecad_sim::circuit::board::{Board, BoardBuilder, BoardError, Card, Model, Placed};
use vcad_ecad_sim::circuit::margin::{Margin, Rating, Stress, Verdict};
use vcad_ecad_sim::circuit::Device;

fn placed(refdes: &str, mpn: &str, pins: &[(&str, &str)]) -> Placed {
    let pins = pins.iter().map(|(a, b)| (a.to_string(), b.to_string()));
    Placed {
        refdes: refdes.into(),
        mpn: mpn.into(),
        pins: pins.collect(),
    }
}

fn card(mpn: &str, model: Model, ratings: Vec<Rating>) -> Card {
    Card {
        mpn: mpn.into(),
        source: "test".into(),
        pins: BTreeMap::new(),
        model,
        ratings,
    }
}

fn max(name: &str, stress: Stress, max: f64) -> Rating {
    Rating {
        name: name.into(),
        stress,
        min: None,
        max: Some(max),
        source: "test".into(),
        needs: vec![],
    }
}

fn s(x: &str) -> String {
    x.into()
}

fn verdict<'a>(m: &'a [Margin], part: &str, rating: &str) -> &'a Margin {
    m.iter()
        .find(|m| m.part == part && m.rating == rating)
        .unwrap_or_else(|| panic!("{part}/{rating}"))
}

/// 12 V → 5.07 V buck, as a board: inductor card `l`, load resistor `load`.
fn buck(l: (f64, f64), load: f64) -> (Board, Vec<Card>) {
    let parts = [
        placed(
            "U1",
            "BUCK",
            &[("1", "VIN"), ("2", "GND"), ("3", "SW"), ("4", "FB")],
        ),
        placed("L1", "IND", &[("1", "SW"), ("2", "OUT")]),
        placed("C1", "COUT", &[("1", "OUT"), ("2", "GND")]),
        placed("R1", "RTOP", &[("1", "OUT"), ("2", "FB")]),
        placed("R2", "RBOT", &[("1", "FB"), ("2", "GND")]),
        placed("X1", "MYSTERY", &[("1", "OUT")]),
    ];
    let two = |r: f64| Model::Resistor {
        p: s("1"),
        n: s("2"),
        r,
    };
    let cards = vec![
        card(
            "BUCK",
            Model::Buck {
                vin: s("1"),
                gnd: s("2"),
                sw: s("3"),
                fb: s("4"),
                v_ref: 0.8,
                f_sw: 1.1e6,
                r_hs: 0.6,
                r_ls: 0.3,
                i_peak: 1.1,
                i_valley: 0.8,
                t_on_min: 80e-9,
                t_ss: 200e-6,
            },
            vec![max("VIN", Stress::Voltage { p: s("1"), n: None }, 70.0)],
        ),
        card(
            "IND",
            Model::Inductor {
                p: s("1"),
                n: s("2"),
                l0: l.0,
                i_sat: l.1,
                drop: 0.3,
                l_inf: 0.15 * l.0,
                dcr: 0.24,
            },
            vec![max("Isat", Stress::PeakCurrent, l.1)],
        ),
        card(
            "COUT",
            Model::Capacitor {
                p: s("1"),
                n: s("2"),
                c: 10e-6,
            },
            vec![],
        ),
        card("RTOP", two(118e3), vec![]),
        card("RBOT", two(22.1e3), vec![]),
    ];
    let mut b = BoardBuilder::new(&parts, cards.clone(), "GND").unwrap();
    let vin = b.net("VIN");
    b.add(Device::VSource {
        p: vin,
        n: 0,
        v: 12.0,
    });
    let out = b.net("OUT");
    b.add(Device::Resistor {
        p: out,
        n: 0,
        r: load,
    });
    (b.build(5e-9), cards)
}

fn run(b: &mut Board, t: f64, dt: f64) -> f64 {
    let (mut sum, mut n) = (0.0, 0.0);
    for k in 0..(t / dt) as usize {
        b.step(dt).unwrap();
        if k as f64 * dt > 0.8 * t {
            sum += b.volts("OUT").unwrap();
            n += 1.0;
        }
    }
    sum / n
}

#[test]
fn buck_regulates_and_inductor_is_fine_at_light_load() {
    let (mut b, _) = buck((10e-6, 1.02), 20.0);
    let v = run(&mut b, 500e-6, 5e-9);
    // 0.8·(1 + 118/22.1) = 5.071 V.
    assert!((v - 5.071).abs() < 0.05, "output {v}");
    let m = b.margins(0.05, &[], false);
    assert_eq!(verdict(&m, "L1", "Isat").verdict, Verdict::Pass);
}

/// No check for inductor saturation exists anywhere; the regulator reaching its
/// own current limit through a too-small inductor is enough to expose it.
#[test]
fn overload_exposes_an_undersized_inductor() {
    let (mut b, _) = buck((10e-6, 0.6), 1.0);
    run(&mut b, 300e-6, 5e-9);
    let m = b.margins(0.05, &[], false);
    let l = verdict(&m, "L1", "Isat");
    assert_eq!(l.verdict, Verdict::Fail, "{l:?}");
    assert!(
        l.value.unwrap() > 1.05,
        "limit current should be reached: {l:?}"
    );
}

#[test]
fn a_part_without_a_card_is_never_a_pass() {
    let (mut b, _) = buck((10e-6, 1.02), 20.0);
    b.step(5e-9).unwrap();
    let m = b.margins(0.0, &[], false);
    for part in ["X1", "C1"] {
        let v = verdict(&m, part, "all");
        assert!(matches!(v.verdict, Verdict::Unverifiable { .. }), "{v:?}");
    }
}

#[test]
fn a_card_must_fit_the_part() {
    let c = card(
        "R",
        Model::Resistor {
            p: s("1"),
            n: s("9"),
            r: 1.0,
        },
        vec![],
    );
    let p = [placed("R1", "R", &[("1", "A"), ("2", "GND")])];
    let e = BoardBuilder::new(&p, vec![c], "GND").unwrap_err();
    assert!(matches!(e, BoardError::MissingPin { .. }), "{e}");
}

#[test]
fn ldo_regulates_and_limits() {
    let parts = [
        placed("U1", "LDO", &[("1", "IN"), ("2", "GND"), ("5", "OUT")]),
        placed("C1", "C", &[("1", "OUT"), ("2", "GND")]),
    ];
    let cards = vec![
        card(
            "LDO",
            Model::Ldo {
                vin: s("1"),
                gnd: s("2"),
                out: s("5"),
                v_out: 3.3,
                i_limit: 1.5,
                r_drop: 0.4,
            },
            vec![
                max("I", Stress::PeakCurrent, 1.0),
                max("P", Stress::MeanPower { window: 50e-6 }, 1.0),
            ],
        ),
        card(
            "C",
            Model::Capacitor {
                p: s("1"),
                n: s("2"),
                c: 10e-6,
            },
            vec![],
        ),
    ];
    let go = |load: f64| {
        let mut b = BoardBuilder::new(&parts, cards.clone(), "GND").unwrap();
        let (i, o) = (b.net("IN"), b.net("OUT"));
        b.add(Device::VSource { p: i, n: 0, v: 5.0 });
        b.add(Device::Resistor {
            p: o,
            n: 0,
            r: load,
        });
        let mut b = b.build(20e-9);
        let v = run(&mut b, 400e-6, 20e-9);
        (v, b.margins(0.02, &[], true))
    };
    let (v, m) = go(33.0);
    assert!((v - 3.3).abs() < 0.02, "{v}");
    // Steady heat is (5 − 3.3) V · 0.1 A = 0.17 W; start-up peaks at the limit.
    assert_eq!(verdict(&m, "U1", "I").verdict, Verdict::Fail);
    let (v, m) = go(1.0);
    assert!((v - 1.5).abs() < 0.02, "current limit into 1 ohm: {v}");
    let p = verdict(&m, "U1", "P").value.unwrap();
    assert!(p > 5.2, "at least (5 − 1.5)·1.5 W in limit, got {p}");
}

/// A slew-limited switch: the output ramps at `i_gate / c`, and opens on
/// overvoltage.
#[test]
fn switch_controller_ramps_and_opens() {
    let parts = [
        placed(
            "U1",
            "CTRL",
            &[
                ("1", "IN"),
                ("2", "GND"),
                ("6", "G"),
                ("7", "OV"),
                ("8", "S"),
            ],
        ),
        placed("Q1", "FET", &[("d", "IN"), ("g", "G"), ("s", "S")]),
        placed("C1", "CG", &[("1", "G"), ("2", "GND")]),
        placed("C2", "CO", &[("1", "S"), ("2", "GND")]),
        placed("R1", "RA", &[("1", "IN"), ("2", "OV")]),
        placed("R2", "RB", &[("1", "OV"), ("2", "GND")]),
    ];
    let cap = |c| Model::Capacitor {
        p: s("1"),
        n: s("2"),
        c,
    };
    let res = |r| Model::Resistor {
        p: s("1"),
        n: s("2"),
        r,
    };
    let cards = vec![
        card(
            "CTRL",
            Model::SwitchController {
                gate: s("6"),
                src: s("8"),
                gnd: s("2"),
                ov: s("7"),
                vs: s("1"),
                i_gate: 60e-6,
                v_gate: 12.0,
                ov_rise: 1.25,
                ov_fall: 1.143,
                ov_delay: 1e-6,
                r_off: 2.0,
                v_start: 4.0,
                i_supply: 0.0,
                en: None,
                r_pull: None,
            },
            vec![],
        ),
        card(
            "FET",
            Model::Mosfet {
                d: s("d"),
                g: s("g"),
                s: s("s"),
                r_on: 4e-3,
                alpha: 0.006,
                v_gs_on: 10.0,
                v_th: 3.0,
                v_br: 100.0,
                v_f0: 0.7,
                r_f: 4e-3,
                c_iss: 5e-9,
                c_rss: 50e-12,
                c_oss: 600e-12,
                c_oss_curve: None,
                r_leak: None,
                p_channel: false,
            },
            vec![],
        ),
        card("CG", cap(10e-9), vec![]),
        card("CO", cap(1e-6), vec![]),
        card("RA", res(100e3), vec![]),
        card("RB", res(1.96e3), vec![]),
    ];
    let mut b = BoardBuilder::new(&parts, cards, "GND").unwrap();
    let i = b.net("IN");
    let src = b.add(Device::VSource {
        p: i,
        n: 0,
        v: 48.0,
    });
    let out = b.net("S");
    b.add(Device::Resistor {
        p: out,
        n: 0,
        r: 1e3,
    });
    let mut b = b.build(1e-6);
    let at = |b: &mut Board, t: f64| {
        for _ in 0..(t / 1e-6) as usize {
            b.step(1e-6).unwrap();
        }
        b.volts("S").unwrap()
    };
    at(&mut b, 2e-3);
    let v1 = b.volts("S").unwrap();
    let v2 = at(&mut b, 2e-3);
    // Gate node charges C1 + Crss while the FET follows: 60 µA / 10.05 nF.
    let slope = (v2 - v1) / 2e-3;
    assert!(
        (slope / (60e-6 / 10.05e-9) - 1.0).abs() < 0.03,
        "ramp {slope} V/s"
    );
    let v = at(&mut b, 8e-3);
    assert!((v - 48.0).abs() < 0.05, "fully on: {v}");
    b.env().set_value(src, 70.0);
    let v = at(&mut b, 5e-3);
    assert!(v < 2.0, "opened on overvoltage: {v}");
}

/// The same high-side position with the right and the wrong kind of FET. The
/// gate is held at the supply and the output is shorted: a P-channel part is
/// off, an N-channel part is a source follower into the resistor.
#[test]
fn a_p_channel_fet_is_off_where_an_n_channel_one_conducts() {
    let amps = |p_channel: bool, gate: f64| {
        let sign = if p_channel { -1.0 } else { 1.0 };
        let fet = Model::Mosfet {
            d: s("d"),
            g: s("g"),
            s: s("s"),
            r_on: 0.1,
            alpha: 0.0,
            v_gs_on: sign * 10.0,
            v_th: sign * 3.0,
            v_br: 100.0,
            v_f0: 0.7,
            r_f: 0.1,
            c_iss: 200e-12,
            c_rss: 10e-12,
            c_oss: 20e-12,
            c_oss_curve: None,
            r_leak: Some(50e6),
            p_channel,
        };
        // The body diode must block, so the source faces the supply only on the
        // P-channel part.
        let pins = if p_channel {
            [("s", "IN"), ("g", "G"), ("d", "OUT")]
        } else {
            [("d", "IN"), ("g", "G"), ("s", "OUT")]
        };
        let parts = [placed("Q", "FET", &pins)];
        let mut b = BoardBuilder::new(&parts, vec![card("FET", fet, vec![])], "GND").unwrap();
        let (i, g, o, x) = (b.net("IN"), b.net("G"), b.net("OUT"), b.net("SHORT"));
        b.add(Device::VSource {
            p: i,
            n: 0,
            v: 50.0,
        });
        b.add(Device::VSource {
            p: g,
            n: 0,
            v: gate,
        });
        b.add(Device::Resistor {
            p: o,
            n: x,
            r: 1500.0,
        });
        let short = b.add(Device::VSource { p: x, n: 0, v: 0.0 });
        let mut b = b.build(1e-6);
        for _ in 0..2000 {
            b.step(1e-6).unwrap();
        }
        b.env().observe().device_currents[short].abs()
    };
    assert!((amps(true, 50.0) - 1e-6).abs() < 1e-8, "leakage only");
    assert!(
        amps(true, 40.0) > 0.033,
        "on: the resistor sets the current"
    );
    // 50 V gate less about 3 V threshold, into 1.5 kΩ.
    let wrong = amps(false, 50.0);
    assert!((0.030..0.032).contains(&wrong), "{wrong}");
}
