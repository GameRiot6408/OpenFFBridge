//! The steering wheel, in a space where its rim is 100 wide from the middle.

use super::canvas::{Canvas, Color, Shape, Step};
use super::theme::*;

pub struct WheelArt {
    rim: Shape,
    outer: Shape,
    inner: Shape,
    grips: [Shape; 2],
    seams: Vec<((f32, f32), (f32, f32))>,
    mark: Shape,
    arms: Shape,
    legs: Shape,
    /// The outlines of both arms and both legs, for the drawing it starts as.
    spokes: [Shape; 4],
    paddles: [Shape; 2],
}

#[derive(Clone, Copy, Default)]
pub struct Pose {
    pub degrees: f32,
    /// 0: a pencil drawing, 1: the finished wheel.
    pub solid: f32,
    /// How much of the drawing is there.
    pub drawn: f32,
    /// How bright it is. Dimmed while no game can see it.
    pub light: f32,
    /// The paddles behind it, left and right.
    pub paddles: [f32; 2],
}

/// A point on a circle, clockwise from the top.
fn on(radius: f32, degrees: f32) -> (f32, f32) {
    let angle = degrees.to_radians();
    (radius * angle.sin(), -radius * angle.cos())
}

/// A circle that is cut flat at the bottom, as on racing wheels, with soft corners.
fn flat_circle(radius: f32, floor: f32) -> [Step; 6] {
    let corner = 0.90;
    let side = (radius * radius - (floor * corner).powi(2)).sqrt();
    let flat = side * 0.66;
    [
        Step::Move(-side, floor * corner),
        Step::Arc(side, floor * corner, radius, true, true),
        Step::Curve(side * 0.90, floor * 0.985, flat * 1.12, floor, flat, floor),
        Step::Line(-flat, floor),
        Step::Curve(-flat * 1.12, floor, -side * 0.90, floor * 0.985, -side, floor * corner),
        Step::Close,
    ]
}

fn band(from: f32, to: f32, inside: f32, outside: f32) -> [Step; 5] {
    let (a, b, d, e) = (on(outside, from), on(outside, to), on(inside, to), on(inside, from));
    [
        Step::Move(a.0, a.1),
        Step::Arc(b.0, b.1, outside, true, to - from > 180.0),
        Step::Line(d.0, d.1),
        Step::Arc(e.0, e.1, inside, false, to - from > 180.0),
        Step::Close,
    ]
}

fn mirrored(steps: &[Step]) -> Vec<Step> {
    steps
        .iter()
        .map(|s| match *s {
            Step::Move(x, y) => Step::Move(-x, y),
            Step::Line(x, y) => Step::Line(-x, y),
            Step::Arc(x, y, r, clockwise, long) => Step::Arc(-x, y, r, !clockwise, long),
            Step::Curve(ax, ay, bx, by, x, y) => Step::Curve(-ax, ay, -bx, by, -x, y),
            Step::Close => Step::Close,
        })
        .collect()
}

impl WheelArt {
    pub fn new(c: &Canvas) -> Option<Self> {
        let outer = flat_circle(100.0, 88.5);
        let inner = flat_circle(83.0, 72.0);
        let rim: Vec<Step> = outer.into_iter().chain(inner).collect();

        // The right arm, with a slot in it, and the right leg of the V below.
        let arm = [
            Step::Move(22.0, -13.0),
            Step::Curve(40.0, -11.0, 60.0, -13.0, 86.0, -20.0),
            Step::Line(88.0, 8.0),
            Step::Curve(64.0, 6.0, 44.0, 9.0, 22.0, 17.0),
            Step::Close,
            Step::Move(46.0, -4.5),
            Step::Curve(56.0, -5.0, 64.0, -6.5, 73.0, -8.5),
            Step::Arc(73.6, -1.0, 3.9, true, false),
            Step::Curve(64.0, -1.2, 56.0, 0.2, 46.6, 3.0),
            Step::Arc(46.0, -4.5, 3.9, true, false),
            Step::Close,
        ];
        let leg = [
            Step::Move(5.0, 22.0),
            Step::Line(20.0, 19.0),
            Step::Curve(24.0, 38.0, 32.0, 57.0, 45.0, 74.0),
            Step::Line(27.0, 76.0),
            Step::Curve(18.0, 58.0, 10.0, 41.0, 5.0, 22.0),
            Step::Close,
        ];
        let both = |half: &[Step]| [half.to_vec(), mirrored(half)].concat();
        let paddle = [
            Step::Move(30.0, -30.0),
            Step::Curve(44.0, -40.0, 58.0, -46.0, 70.0, -47.0),
            Step::Curve(78.0, -36.0, 80.0, -24.0, 78.0, -12.0),
            Step::Curve(62.0, -8.0, 46.0, -8.0, 32.0, -10.0),
            Step::Close,
        ];
        let seams = (0..13)
            .flat_map(|i| {
                let angle = 64.0 + i as f32 * 4.0;
                [angle, -angle].map(|a| (on(84.5, a), on(98.5, a)))
            })
            .collect();
        Some(Self {
            rim: c.shape(&rim)?,
            outer: c.shape(&flat_circle(100.0, 88.5))?,
            inner: c.shape(&flat_circle(83.0, 72.0))?,
            grips: [c.shape(&band(58.0, 116.0, 81.5, 101.5))?, c.shape(&band(244.0, 302.0, 81.5, 101.5))?],
            seams,
            mark: c.shape(&band(-4.5, 4.5, 82.0, 101.0))?,
            arms: c.shape(&both(&arm))?,
            legs: c.shape(&both(&leg))?,
            spokes: [c.shape(&arm)?, c.shape(&mirrored(&arm))?, c.shape(&leg)?, c.shape(&mirrored(&leg))?],
            paddles: [c.shape(&mirrored(&paddle))?, c.shape(&paddle)?],
        })
    }

    /// `radius` is how big it is on the screen.
    pub fn draw(&self, c: &mut Canvas, center: (f32, f32), radius: f32, pose: Pose) {
        c.with(center, pose.degrees, radius / 100.0, |c| self.draw_turned(c, pose));
    }

    fn draw_turned(&self, c: &Canvas, pose: Pose) {
        let Pose { solid, light, .. } = pose;
        let ink = |color: Color| ASPHALT.mix(color, light).fade(solid);
        // The light comes from the upper left and stays there while the wheel turns.
        let (sin, cos) = (-pose.degrees).to_radians().sin_cos();
        let turned = |x: f32, y: f32| (x * cos - y * sin, x * sin + y * cos);
        let (lit, shaded) = (turned(-55.0, -90.0), turned(45.0, 90.0));

        for (paddle, pressed) in self.paddles.iter().zip(pose.paddles) {
            c.paint(paddle, ink(Color::hex(0x3A3F47).mix(STRAW, pressed)));
        }
        let metal = [Color::hex(0xD9DCE1), Color::hex(0x9AA0A9), Color::hex(0x6C727B)].map(ink);
        c.blend(&self.legs, lit, shaded, &metal, ASPHALT);
        c.blend(&self.arms, lit, shaded, &metal, ASPHALT);
        c.stroke(&self.arms, 0.8, ink(Color::hex(0x2A2D33)).fade(0.7));
        c.stroke(&self.legs, 0.8, ink(Color::hex(0x2A2D33)).fade(0.7));

        c.blend(
            &self.rim,
            lit,
            shaded,
            &[Color::hex(0x5B616B), Color::hex(0x383C43), Color::hex(0x24272C)].map(ink),
            ASPHALT,
        );
        for grip in &self.grips {
            c.blend(
                grip,
                lit,
                shaded,
                &[Color::hex(0x474C55), Color::hex(0x2B2E34), Color::hex(0x1D1F23)].map(ink),
                ASPHALT,
            );
        }
        for (a, b) in &self.seams {
            c.line(*a, *b, 0.55, ink(Color::hex(0x15171A)).fade(0.55));
        }
        c.stroke(&self.outer, 0.9, ink(Color::hex(0x7A818C)).fade(0.55));
        c.stroke(&self.inner, 0.9, ink(Color::hex(0x15171A)).fade(0.9));
        c.paint(&self.mark, ink(STRAW));

        c.dot((0.0, 2.0), 29.0, ink(Color::hex(0x2B2E34)));
        c.ring((0.0, 2.0), 28.4, 1.2, ink(Color::hex(0x6C727B)));
        for i in 0..6 {
            let (x, y) = on(20.5, i as f32 * 60.0);
            c.dot((x, y + 2.0), 2.7, ink(Color::hex(0x9AA0A9)));
            c.dot((x, y + 2.0), 1.3, ink(Color::hex(0x24272C)));
        }
        c.dot((0.0, 2.0), 12.0, ink(Color::hex(0x1D1F23)));
        c.ring((0.0, 2.0), 12.0, 0.8, ink(Color::hex(0x4A4F58)));

        // The pencil drawing it starts as.
        let pencil = 1.0 - solid;
        if pencil > 0.01 {
            let line = TITANIUM.fade(pencil);
            let part = |begin: f32, length: f32| ((pose.drawn - begin) / length).clamp(0.0, 1.0);
            c.stroke_part(&self.outer, 0.0, part(0.0, 0.70), 1.4, line);
            c.stroke_part(&self.inner, 0.0, part(0.12, 0.70), 1.1, line.fade(0.8));
            for spoke in &self.spokes {
                c.stroke_part(spoke, 0.0, part(0.40, 0.60), 1.0, line.fade(0.7));
            }
            c.arc((0.0, 2.0), 28.4, 0.0, 359.9 * part(0.55, 0.45), 1.1, line);
            c.paint(&self.mark, STRAW.fade(pencil * part(0.8, 0.2)));
        }
    }

    /// The force around the rim: from the top towards the side the wheel is pulled to.
    pub fn draw_force(&self, c: &Canvas, center: (f32, f32), radius: f32, force: f32, light: f32) {
        const REACH: f32 = 118.0;
        let radius = radius * 1.15;
        c.arc(center, radius, -REACH, 2.0 * REACH, 4.0, RAISED.fade(light));
        let force = force.clamp(-1.0, 1.0);
        let steps = (force.abs() * REACH / 4.0).ceil() as i32;
        for i in 0..steps {
            let begin = i as f32 * 4.0;
            let end = (begin + 4.0).min(force.abs() * REACH);
            let color = temper(begin / REACH);
            c.arc(center, radius, begin * force.signum(), (end - begin) * force.signum(), 6.0, color.fade(light));
        }
        let (x, y) = on(radius, 0.0);
        c.dot((center.0 + x, center.1 + y), 3.2, DIM.fade(light));
    }
}
