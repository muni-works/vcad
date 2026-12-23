//! Two round bars of the same diameter crossing at right angles. They had a
//! shortcut of their own that ignored where the other bar ends: a T lost part
//! of its wall and had no cap, and even a full cross stayed open.
//!
//! Volumes are checked against the integral over the exact shapes.

use std::f64::consts::PI;
use vcad_kernel::{Solid, SolidFidelity};

/// The upright bar: radius `ra`, 40 long, middle at the origin. The other one:
/// radius `rb`, from `from` to `to` along x, turned about its own axis by
/// `spin` and about y so that it stands at `angle` to the first.
struct Bars {
    ra: f64,
    rb: f64,
    from: f64,
    to: f64,
    spin: f64,
    angle: f64,
}

const CROSS: Bars = Bars {
    ra: 10.0,
    rb: 10.0,
    from: -20.0,
    to: 20.0,
    spin: 0.0,
    angle: 90.0,
};
const TEE: Bars = Bars { from: 0.0, ..CROSS };

impl Bars {
    fn solids(&self) -> (Solid, Solid) {
        let long = |r, l| Solid::cylinder(r, l, 32);
        let a = long(self.ra, 40.0).translate(0.0, 0.0, -20.0);
        let b = long(self.rb, self.to - self.from)
            .translate(0.0, 0.0, self.from)
            .rotate(0.0, 0.0, self.spin)
            .rotate(0.0, self.angle, 0.0);
        (a, b)
    }

    /// Volume the two have in common. At an angle other than 90° only right
    /// while both bars run right through each other.
    fn shared(&self) -> f64 {
        const N: usize = 20_000;
        let r = self.ra.min(self.rb);
        let slices = (0..N).map(|i| {
            // y = r sin t keeps the slices smooth at the ends.
            let t = PI * ((i as f64 + 0.5) / N as f64 - 0.5);
            let y = r * t.sin();
            let half = |r: f64| (r * r - y * y).max(0.0).sqrt();
            let x = half(self.ra);
            let along = if self.angle == 90.0 {
                (x.min(self.to) - (-x).max(self.from)).max(0.0)
            } else {
                2.0 * x
            };
            along * 2.0 * half(self.rb) * r * t.cos() * PI / N as f64
        });
        slices.sum::<f64>() / self.angle.to_radians().sin()
    }

    fn volumes(&self) -> (f64, f64) {
        let b = PI * self.rb * self.rb * (self.to - self.from);
        (PI * self.ra * self.ra * 40.0, b)
    }
}

/// Joined, cut and shared: (name, solid, right volume).
fn all_three(name: &str, bars: &Bars) -> [(String, Solid, f64); 3] {
    let (a, b) = bars.solids();
    let (va, vb) = bars.volumes();
    let both = bars.shared();
    [
        (format!("{name}, joined"), a.union(&b), va + vb - both),
        (format!("{name}, cut"), a.difference(&b), va - both),
        (format!("{name}, shared"), a.intersection(&b), both),
    ]
}

/// Every result is closed and within `slack` of the right volume. For pieces
/// under 200 mm³ the flat facets of the round walls count for more, so there it
/// is `slack` of 200 mm³.
fn check(cases: impl IntoIterator<Item = (String, Solid, f64)>, slack: f64) {
    let mut wrong = Vec::new();
    for (name, solid, right) in cases {
        let open = solid.to_mesh(32).boundary_edges().len();
        let off = solid.volume() / right - 1.0;
        println!(
            "{name}: {open} open, {:+.3} %, {:?}",
            100.0 * off,
            solid.fidelity()
        );
        if open > 0 || (off * right).abs() > slack * right.max(200.0) {
            wrong.push((name, open, off));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn crosses_and_tees() {
    let thin = |ra: f64, from, to| Bars {
        ra,
        rb: ra,
        from,
        to,
        ..CROSS
    };
    let cases = [
        ("cross", CROSS),
        ("cross of 14 mm bars", thin(7.0, -15.0, 15.0)),
        ("cross of 10 mm bars", thin(5.0, -20.0, 20.0)),
        (
            "cross, one bar spun 30°",
            Bars {
                spin: 30.0,
                ..CROSS
            },
        ),
        (
            "cross, one bar spun 17°",
            Bars {
                spin: 17.0,
                ..CROSS
            },
        ),
        ("tee, ends at the axis", TEE),
        ("tee of 10 mm bars", thin(5.0, 0.0, 30.0)),
        (
            "tee, ends past the axis",
            Bars {
                from: -5.0,
                ..CROSS
            },
        ),
        (
            "tee, ends just inside the wall",
            Bars { from: 9.9, ..CROSS },
        ),
    ];
    check(cases.iter().flat_map(|(n, b)| all_three(n, b)), 0.01);
}

#[test]
fn a_cross_of_pipes() {
    let bores = Bars {
        ra: 8.0,
        rb: 8.0,
        ..CROSS
    };
    let outside = |b: &Bars| b.volumes().0 + b.volumes().1 - b.shared();
    let (a, b) = CROSS.solids();
    let (c, d) = bores.solids();
    let pipes = a.union(&b).difference(&c.union(&d));
    let right = outside(&CROSS) - outside(&bores);
    check([("pipes".to_string(), pipes, right)], 0.005);
}

#[test]
fn nearly_equal_bars() {
    let rb = |rb| Bars { rb, ..CROSS };
    let tee = |rb| Bars { rb, ..TEE };
    let cases = [
        ("cross, 0.01 thinner", rb(9.995)),
        ("cross, 0.1 thinner", rb(9.95)),
        ("tee, 0.01 thinner", tee(9.995)),
        ("tee, 0.1 thinner", tee(9.95)),
    ];
    check(cases.iter().flat_map(|(n, b)| all_three(n, b)), 0.005);
}

#[test]
fn equal_bars_at_other_angles() {
    // Thin enough that each bar runs right through the other.
    let at = |angle, r| Bars {
        ra: r,
        rb: r,
        from: -30.0,
        to: 30.0,
        angle,
        ..CROSS
    };
    let cases = [
        ("30°", at(30.0, 5.0)),
        ("45°", at(45.0, 7.0)),
        ("60°", at(60.0, 10.0)),
    ];
    check(cases.iter().flat_map(|(n, b)| all_three(n, b)), 0.01);
}

#[test]
fn a_cross_keeps_its_round_faces() {
    let (a, b) = CROSS.solids();
    let cross = a.union(&b);
    assert_eq!(cross.fidelity(), SolidFidelity::Analytic);
    let faces = cross.as_brep().unwrap().topology.faces.len();
    assert!(faces < 20, "{faces} faces");
}
