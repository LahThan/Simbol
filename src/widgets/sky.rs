//! Small weather pictures, drawn from shapes so they stay sharp at any size.

use windows::Foundation::Numerics::Vector2;

use crate::config::Rgba;
use crate::layout::RectF;
use crate::ui::painter::Painter;

const SUN: Rgba = Rgba(0xFF, 0xC8, 0x3D, 0xFF);
const MOON: Rgba = Rgba(0xD9, 0xE2, 0xFF, 0xFF);
const CLOUD: Rgba = Rgba(0xE6, 0xEC, 0xF5, 0xFF);
const DARK_CLOUD: Rgba = Rgba(0x9F, 0xAC, 0xC0, 0xFF);
const DROP: Rgba = Rgba(0x5A, 0xB2, 0xFF, 0xFF);
const FLAKE: Rgba = Rgba(0xBF, 0xE3, 0xFF, 0xFF);
const RAYS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sky {
    Clear,
    Partly,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

/// Places points and lengths of a 24×24 drawing in a square on screen.
struct Pen<'a, 'b> {
    p: &'a mut Painter<'b>,
    x: f32,
    y: f32,
    s: f32,
}

impl Pen<'_, '_> {
    fn at(&self, x: f32, y: f32) -> Vector2 {
        Vector2 { x: self.x + x * self.s, y: self.y + y * self.s }
    }

    fn circle(&mut self, x: f32, y: f32, r: f32, c: Rgba) {
        let at = self.at(x, y);
        let r = r * self.s;
        self.p.circle(at.x, at.y, r, c);
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), w: f32, c: Rgba) {
        let pts = [self.at(from.0, from.1), self.at(to.0, to.1)];
        let w = w * self.s;
        self.p.stroke(&pts, w, c);
    }

    fn sun(&mut self, x: f32, y: f32, r: f32) {
        self.circle(x, y, r, SUN);
        for i in 0..RAYS {
            let (sin, cos) = (i as f32 * std::f32::consts::TAU / RAYS as f32).sin_cos();
            let (a, b) = (r * 1.45, r * 1.95);
            self.line((x + cos * a, y + sin * a), (x + cos * b, y + sin * b), r * 0.3, SUN);
        }
    }

    /// A crescent: its outer arc, then back along the inner one.
    fn moon(&mut self, x: f32, y: f32, r: f32) {
        const STEPS: usize = 24;
        let arc = |cx: f32, cy: f32, r: f32, from: f32, to: f32| {
            (0..=STEPS).map(move |i| {
                let (sin, cos) = (from + (to - from) * i as f32 / STEPS as f32).to_radians().sin_cos();
                (cx + cos * r, cy + sin * r)
            })
        };
        // The inner circle, as large, sits up and to the right by `d`; they
        // meet where each is 60° to either side of the line between them.
        let d = r * 0.5f32.sqrt();
        let outer = arc(x, y, r, 15.0, 255.0);
        let inner = arc(x + d, y - d, r, 195.0, 75.0);
        let pts: Vec<Vector2> = outer.chain(inner).map(|(x, y)| self.at(x, y)).collect();
        self.p.fill_polygon(&pts, MOON);
    }

    /// A cloud about 18 wide, its flat base at `base`.
    fn cloud(&mut self, x: f32, base: f32, c: Rgba) {
        self.circle(x + 4.5, base - 4.0, 4.0, c);
        self.circle(x + 9.0, base - 6.6, 5.4, c);
        self.circle(x + 14.0, base - 4.4, 4.4, c);
        let (a, s) = (self.at(x + 4.5, base - 4.0), self.s);
        self.p.round_rect(RectF { x: a.x, y: a.y, w: 9.5 * s, h: 4.0 * s }, 0.0, c);
    }
}

/// The picture for `sky` in the middle of `r`; at night the moon for the sun.
pub fn draw(p: &mut Painter, r: RectF, sky: Sky, day: bool) {
    let side = r.w.min(r.h);
    let (x, y) = (r.x + (r.w - side) / 2.0, r.y + (r.h - side) / 2.0);
    let mut pen = Pen { p, x, y, s: side / 24.0 };
    match sky {
        Sky::Clear if day => pen.sun(12.0, 12.0, 5.2),
        Sky::Clear => pen.moon(12.0, 12.0, 7.5),
        Sky::Partly => {
            if day {
                pen.sun(15.5, 8.5, 3.9);
            } else {
                pen.moon(16.0, 8.0, 5.2);
            }
            pen.cloud(1.5, 20.0, CLOUD);
        }
        Sky::Cloudy => {
            pen.cloud(5.5, 15.5, DARK_CLOUD);
            pen.cloud(1.5, 19.5, CLOUD);
        }
        Sky::Fog => {
            pen.cloud(3.0, 13.5, CLOUD);
            for (y, from, to) in [(16.5, 4.0, 20.0), (20.0, 6.5, 17.5)] {
                pen.line((from, y), (to, y), 1.5, DARK_CLOUD);
            }
        }
        Sky::Rain => {
            pen.cloud(3.0, 14.5, CLOUD);
            for x in [8.0, 12.5, 17.0] {
                pen.line((x, 17.0), (x - 1.8, 21.0), 1.6, DROP);
            }
        }
        Sky::Snow => {
            pen.cloud(3.0, 14.0, CLOUD);
            for (x, y) in [(7.0, 17.5), (12.0, 20.5), (17.0, 17.5)] {
                pen.circle(x, y, 1.3, FLAKE);
            }
        }
        Sky::Storm => {
            pen.cloud(3.0, 14.0, DARK_CLOUD);
            let bolt: Vec<Vector2> = [(13.2, 11.5), (9.0, 17.6), (11.8, 17.6), (10.4, 22.5), (15.2, 15.8), (12.4, 15.8)]
                .iter()
                .map(|(x, y)| pen.at(*x, *y))
                .collect();
            pen.p.fill_polygon(&bolt, SUN);
        }
    }
}
