//! Reads what a copper Gerber file paints, for the tests that check the files
//! and not the board they were made from.

// Each test file uses its own part of this.
#![allow(dead_code)]

use vcad_ir::Vec2;

pub fn inside(ring: &[Vec2], p: Vec2) -> bool {
    let mut c = false;
    for (i, a) in ring.iter().enumerate() {
        let b = ring[(i + 1) % ring.len()];
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            c = !c;
        }
    }
    c
}

pub fn near(a: Vec2, b: Vec2, p: Vec2, r: f64) -> bool {
    let (d, q) = (
        Vec2::new(b.x - a.x, b.y - a.y),
        Vec2::new(p.x - a.x, p.y - a.y),
    );
    let len = d.x * d.x + d.y * d.y;
    let t = if len > 0.0 {
        ((q.x * d.x + q.y * d.y) / len).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (q.x - t * d.x).hypot(q.y - t * d.y) <= r
}

pub enum Shape {
    Contour(Vec<Vec2>),
    Stroke(Vec2, Vec2, f64),
}

/// An aperture. `Bar` is a rectangle (or, rounded, an obround) turned by an
/// angle in degrees.
enum Pen {
    Round(f64),
    Bar(f64, f64, f64, bool),
}

impl Pen {
    fn flash(&self, at: Vec2) -> Shape {
        let (w, h, angle, rounded) = match *self {
            Pen::Round(r) => return Shape::Stroke(at, at, r),
            Pen::Bar(w, h, angle, rounded) => (w, h, angle.to_radians(), rounded),
        };
        let turn = |x: f64, y: f64| {
            Vec2::new(
                at.x + x * angle.cos() - y * angle.sin(),
                at.y + x * angle.sin() + y * angle.cos(),
            )
        };
        if rounded {
            let r = w.min(h) / 2.0;
            let (x, y) = (w / 2.0 - r, h / 2.0 - r);
            return Shape::Stroke(turn(-x, -y), turn(x, y), r);
        }
        let (x, y) = (w / 2.0, h / 2.0);
        Shape::Contour(vec![turn(-x, -y), turn(x, -y), turn(x, y), turn(-x, y)])
    }
}

/// What the file paints, in order: dark or clear, and the shape.
pub fn read(text: &str) -> Vec<(bool, Shape)> {
    let (mut out, mut region) = (Vec::new(), None::<Vec<Vec<Vec2>>>);
    let (mut dark, mut pen, mut at) = (true, String::new(), Vec2::new(0.0, 0.0));
    let mut pens = std::collections::HashMap::new();
    // The rotated bar of the macro being defined; its ADD line follows.
    let mut bar = None::<Pen>;
    for line in text.lines() {
        let xy = |s: &str| {
            let (x, y) = s[1..].split_once('Y').unwrap();
            Vec2::new(
                x.parse::<f64>().unwrap() / 1e6,
                y.parse::<f64>().unwrap() / 1e6,
            )
        };
        let numbers = |s: &str, by: char| -> Vec<f64> {
            s.trim_end_matches(['*', '%'])
                .split(by)
                .map(|n| n.parse().unwrap())
                .collect()
        };
        if let Some(d) = line.strip_prefix("%ADD") {
            let shape = d.trim_start_matches(|c: char| c.is_ascii_digit());
            let code = d[..d.len() - shape.len()].to_string();
            let pen = if let Some(size) = shape.strip_prefix("C,") {
                Pen::Round(numbers(size, 'X')[0] / 2.0)
            } else if let Some(size) = shape.strip_prefix("R,") {
                let n = numbers(size, 'X');
                Pen::Bar(n[0], n[1], 0.0, false)
            } else if let Some(size) = shape.strip_prefix("O,") {
                let n = numbers(size, 'X');
                Pen::Bar(n[0], n[1], 0.0, true)
            } else {
                bar.take().expect("a macro right before its aperture")
            };
            pens.insert(code, pen);
        } else if let Some(rect) = line.strip_prefix("21,1,") {
            let n = numbers(rect, ',');
            bar = Some(Pen::Bar(n[0], n[1], n[4], false));
        } else if line.starts_with("1,1,") {
            // End caps: the bar is an obround, as long as bar and caps together.
            if let Some(Pen::Bar(w, h, angle, false)) = bar {
                bar = Some(Pen::Bar(w + h, h, angle, true));
            }
        } else if line.starts_with("%LP") {
            dark = line == "%LPD*%";
        } else if line == "G36*" {
            region = Some(Vec::new());
        } else if line == "G37*" {
            let contours = region.take().unwrap();
            out.extend(contours.into_iter().map(|c| (dark, Shape::Contour(c))));
        } else if let Some(code) = line.strip_prefix('D') {
            pen = code.trim_end_matches('*').to_string();
        } else if line.starts_with('X') {
            let to = xy(&line[..line.len() - 4]);
            match (&line[line.len() - 4..], &mut region) {
                ("D02*", Some(r)) => r.push(vec![to]),
                ("D01*", Some(r)) => r.last_mut().unwrap().push(to),
                ("D02*", None) => {}
                ("D01*", None) => {
                    let Pen::Round(r) = pens[&pen] else {
                        panic!("a line drawn with a square pen");
                    };
                    out.push((dark, Shape::Stroke(at, to, r)));
                }
                ("D03*", None) => out.push((dark, pens[&pen].flash(to))),
                other => panic!("{other:?}"),
            }
            at = to;
        }
    }
    out
}
