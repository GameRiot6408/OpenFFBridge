//! Buttons, switches and sliders, and the memory they need between two pictures.
//!
//! Every picture is drawn from scratch, so a control is just a function that draws itself and says
//! whether it was used. What has to be remembered (how far a switch has slid, which control has the
//! keyboard) is kept here under the control's name.

use std::collections::HashMap;

use super::canvas::{Align, Canvas, Color, Face, Font, Rect, Step, font, rect};
use super::motion::Spring;
use super::theme::*;

pub type Id = u64;

pub const fn id(name: &str) -> Id {
    let bytes = name.as_bytes();
    let (mut hash, mut i) = (0xCBF2_9CE4_8422_2325u64, 0);
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u64).wrapping_mul(0x0000_0100_0000_01B3);
        i += 1;
    }
    hash
}

/// One of many of the same kind.
pub const fn nth(name: &str, n: usize) -> Id {
    (id(name) ^ (n as u64 + 1)).wrapping_mul(0x0000_0100_0000_01B3)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Escape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pointer {
    #[default]
    Arrow,
    Hand,
}

#[derive(Default)]
pub struct Ui {
    /// [`NOWHERE`] while the mouse is outside the window.
    pub mouse: (f32, f32),
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub scroll: f32,
    pub keys: Vec<Key>,
    /// Space or Enter was pressed.
    pub confirm: bool,
    /// Tab: +1 forwards, -1 backwards.
    pub tab: i32,
    pub now: f64,
    pub dt: f32,
    /// Windows is set to show no animations.
    pub still: bool,
    /// Something is still on its way, so another picture is needed.
    pub moving: bool,
    pub pointer: Pointer,
    /// Draw again at this time, even if nothing moves until then.
    pub again_at: Option<f64>,
    /// Something lies on top, so nothing below may react.
    pub covered: bool,

    active: Option<Id>,
    focus: Option<Id>,
    /// The keyboard is in use, so show where it is.
    keyboard: bool,
    order: Vec<Id>,
    springs: HashMap<(Id, u8), (Spring, u64)>,
    frame: u64,
    tip: Option<(Id, Rect, String)>,
    /// Which control the mouse rests on, and since when.
    resting: Option<(Id, f64)>,
}

/// What is happening to one control.
#[derive(Clone, Copy, Debug, Default)]
pub struct Touch {
    /// 0..1, how much it lights up under the mouse.
    pub hover: f32,
    pub press: f32,
    pub held: bool,
    pub clicked: bool,
    pub focused: bool,
}

/// Where the mouse is while it is somewhere else.
pub const NOWHERE: (f32, f32) = (-1e6, -1e6);

impl Ui {
    pub fn new(still: bool) -> Self {
        Self { mouse: NOWHERE, still, ..Default::default() }
    }

    pub fn begin(&mut self, now: f64) {
        self.dt = if self.frame == 0 { 0.016 } else { (now - self.now).clamp(0.0, 0.25) as f32 };
        self.now = now;
        self.frame += 1;
        self.moving = false;
        self.again_at = None;
        self.tip = None;
        self.pointer = Pointer::Arrow;
        self.keyboard = (self.keyboard || self.tab != 0) && !self.pressed;

        if self.tab != 0 && !self.order.is_empty() {
            let count = self.order.len() as i32;
            let next = match self.focus.and_then(|f| self.order.iter().position(|o| *o == f)) {
                Some(i) => (i as i32 + self.tab).rem_euclid(count),
                None if self.tab > 0 => 0,
                None => count - 1,
            };
            self.focus = Some(self.order[next as usize]);
        }
        self.order.clear();
    }

    /// Forgets the clicks and keys of this picture.
    pub fn end(&mut self) {
        (self.pressed, self.released, self.confirm) = (false, false, false);
        (self.scroll, self.tab) = (0.0, 0);
        self.keys.clear();
        if !self.down {
            self.active = None;
        }
        let frame = self.frame;
        self.springs.retain(|_, (_, used)| frame - *used < 120);
    }

    /// Follows a goal smoothly. It starts at the goal, so nothing moves when a page first opens.
    pub fn spring(&mut self, id: Id, part: u8, goal: f32, pace: f32) -> f32 {
        self.spring_from(id, part, goal, goal, pace)
    }

    pub fn spring_from(&mut self, id: Id, part: u8, start: f32, goal: f32, pace: f32) -> f32 {
        let (spring, used) = self.springs.entry((id, part)).or_insert((Spring::new(start), 0));
        *used = self.frame;
        if self.still {
            *spring = Spring::new(goal);
        } else {
            self.moving |= spring.follow(goal, pace, self.dt);
        }
        spring.at
    }

    pub fn touch(&mut self, id: Id, area: Rect) -> Touch {
        if self.covered {
            return Touch {
                hover: self.spring(id, 0, 0.0, 700.0),
                press: self.spring(id, 1, 0.0, 900.0),
                ..Default::default()
            };
        }
        self.order.push(id);
        let over = area.has(self.mouse) && self.active.is_none_or(|a| a == id);
        if over && self.pressed {
            self.active = Some(id);
            self.focus = Some(id);
        }
        let held = self.active == Some(id) && self.down;
        let clicked = over && self.released && self.active == Some(id);
        let focused = self.focus == Some(id);
        if over || held {
            self.pointer = Pointer::Hand;
        }
        Touch {
            hover: self.spring(id, 0, f32::from(over || held), 700.0),
            press: self.spring(id, 1, f32::from(held && over), 900.0),
            held,
            clicked: clicked || (focused && self.confirm),
            focused: focused && self.keyboard,
        }
    }

    /// A short explanation next to a control, for when the mouse rests on it.
    pub fn tip(&mut self, id: Id, hover: f32, near: Rect, text: &str) {
        if hover > 0.5 && !self.covered {
            self.tip = Some((id, near, text.into()));
        }
    }

    /// Draws the explanation on top of everything else.
    pub fn draw_tip(&mut self, c: &mut Canvas, window: Rect) {
        const DELAY: f64 = 0.45;
        let Some((id, near, text)) = self.tip.take().filter(|_| !self.down) else {
            self.resting = None;
            return;
        };
        if self.resting.is_none_or(|(resting, _)| resting != id) {
            self.resting = Some((id, self.now));
        }
        let since = self.resting.map_or(self.now, |(_, since)| since);
        if self.now < since + DELAY {
            self.again_at = Some(since + DELAY);
            return;
        }
        let show = if self.still {
            1.0
        } else {
            super::motion::ease_out(super::motion::progress(self.now, since + DELAY, 0.16))
        };
        self.moving |= show < 1.0;
        let width = c.width(&text, SMALL).min(300.0);
        let height = c.height(&text, width + 1.0, SMALL);
        let size = (width + 24.0, height + 14.0);
        let above = near.y - size.1 - 9.0;
        let y = if above > 54.0 { above } else { near.bottom() + 9.0 };
        let x = (near.x + near.w / 2.0 - size.0 / 2.0).clamp(8.0, (window.w - size.0 - 8.0).max(8.0));
        let r = rect(x, y + 4.0 * (1.0 - show), size.0, size.1);
        c.alpha = show;
        c.shadow(r, 8.0, 10.0);
        c.fill(r, 8.0, LINE);
        c.paragraph(&text, r.inset(12.0, 7.0), SMALL, BRIGHT, Align::Left);
        c.alpha = 1.0;
    }

    pub fn has_key(&self, key: Key) -> bool {
        self.keys.contains(&key)
    }
}

/// Shows where the keyboard is.
pub fn focus_ring(c: &Canvas, touch: &Touch, r: Rect, radius: f32) {
    if touch.focused {
        c.outline(r.inset(-3.0, -3.0), radius + 3.0, 2.0, BRIGHT.fade(0.85));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// The one thing to do next.
    Main,
    Plain,
    /// Only the emergency stop.
    Stop,
    /// Just words, for what is rarely needed.
    Quiet,
}

pub fn button(c: &mut Canvas, ui: &mut Ui, id: Id, r: Rect, label: &str, look: Look) -> bool {
    let t = ui.touch(id, r);
    let r = r.inset(t.press * 1.5, t.press * 1.5);
    let radius = (r.h / 2.0).min(9.0);
    let words = if r.h > 40.0 { font(Face::TextBold, 15.5) } else { STRONG };
    let color = match look {
        Look::Main => {
            c.fill(r, radius, STRAW.mix(BRIGHT, t.hover * 0.25));
            ASPHALT
        }
        Look::Plain => {
            c.fill(r, radius, RAISED.mix(LINE, t.hover));
            BRIGHT
        }
        Look::Stop => {
            c.fill(r, radius, RED.fade(0.14 + t.hover * 0.86));
            c.outline(r, radius, 1.5, RED);
            RED.mix(BRIGHT, 0.25 + t.hover * 0.75)
        }
        Look::Quiet => {
            c.fill(r, radius, RAISED.fade(t.hover * 0.8));
            DIM.mix(BRIGHT, t.hover)
        }
    };
    c.text(label, r.inset(10.0, 0.0), words, color, Align::Center);
    focus_ring(c, &t, r, radius);
    t.clicked
}

/// A switch. Returns whether it was flipped.
pub fn switch(c: &mut Canvas, ui: &mut Ui, id: Id, at: (f32, f32), on: bool) -> bool {
    let r = rect(at.0, at.1, 42.0, 24.0);
    let t = ui.touch(id, r.inset(-8.0, -8.0));
    let slid = ui.spring(id, 2, f32::from(on), 650.0);
    c.fill(r, 12.0, RAISED.mix(LINE, t.hover).mix(STRAW, slid));
    let grow = t.press * 3.0;
    let left = r.x + 4.0 + slid * (18.0 - grow);
    c.fill(rect(left, r.y + 4.0, 16.0 + grow, 16.0), 8.0, DIM.mix(ASPHALT, slid));
    focus_ring(c, &t, r, 12.0);
    t.clicked
}

/// A switch with words next to it. The words can be clicked too.
pub fn option(c: &mut Canvas, ui: &mut Ui, id: Id, r: Rect, label: &str, detail: &str, on: bool) -> bool {
    let words = r.w - 62.0;
    c.text(label, rect(r.x, r.y, words, 22.0), STRONG, BRIGHT, Align::Left);
    c.paragraph(detail, rect(r.x, r.y + 22.0, words, 0.0), SMALL, DIM, Align::Left);
    switch(c, ui, id, (r.right() - 42.0, r.y + 4.0), on)
}

/// One of a few choices next to each other. Returns the one that was picked.
pub fn choice(c: &mut Canvas, ui: &mut Ui, id: Id, r: Rect, labels: &[&str], picked: Option<usize>) -> Option<usize> {
    let width = r.w / labels.len() as f32;
    c.fill(r, 9.0, CARBON);
    if let Some(i) = picked {
        let at = ui.spring(id, 0, i as f32, 520.0);
        c.fill(rect(r.x + at * width, r.y, width, r.h).inset(3.0, 3.0), 7.0, LINE);
    }
    let mut result = None;
    for (i, label) in labels.iter().enumerate() {
        let part = rect(r.x + i as f32 * width, r.y, width, r.h);
        let t = ui.touch(id.wrapping_add(i as u64 + 1), part);
        let color = if picked == Some(i) { BRIGHT } else { DIM.mix(TITANIUM, t.hover) };
        c.text(label, part, STRONG, color, Align::Center);
        focus_ring(c, &t, part.inset(3.0, 3.0), 7.0);
        if t.clicked && picked != Some(i) {
            result = Some(i);
        }
    }
    result
}

/// What a slider stands for.
#[derive(Clone, Copy)]
pub struct Range {
    pub low: f64,
    pub high: f64,
    /// Values snap to multiples of this.
    pub step: f64,
}

/// Returns the new value while it is being moved.
pub fn slider(c: &mut Canvas, ui: &mut Ui, id: Id, r: Rect, value: f64, range: Range, color: Color) -> Option<f64> {
    const KNOB: f32 = 9.0;
    let t = ui.touch(id, r.inset(-6.0, 0.0));
    let span = (range.high - range.low).max(f64::EPSILON);
    let track = rect(r.x + KNOB, r.y + r.h / 2.0 - 2.5, r.w - 2.0 * KNOB, 5.0);
    let snap = |v: f64| ((v / range.step).round() * range.step).clamp(range.low, range.high);

    let mut new = None;
    if t.held {
        let part = f64::from(((ui.mouse.0 - track.x) / track.w).clamp(0.0, 1.0));
        new = Some(snap(range.low + part * span));
    } else if ui.focus == Some(id) && !ui.covered {
        for key in &ui.keys {
            let big = (span / 10.0).max(range.step);
            new = match key {
                Key::Left | Key::Down => Some(value - range.step),
                Key::Right | Key::Up => Some(value + range.step),
                Key::PageDown => Some(value - big),
                Key::PageUp => Some(value + big),
                Key::Home => Some(range.low),
                Key::End => Some(range.high),
                Key::Escape => None,
            }
            .map(snap)
            .or(new);
        }
    }

    let goal = ((new.unwrap_or(value) - range.low) / span) as f32;
    // Under the mouse the knob has to be exactly where the hand is.
    let part = ui.spring(id, 2, goal, if t.held { 6000.0 } else { 520.0 }).clamp(0.0, 1.0);
    let x = track.x + part * track.w;
    c.fill(track, 2.5, RAISED);
    c.fill(rect(track.x, track.y, x - track.x, track.h), 2.5, color);
    let middle = r.y + r.h / 2.0;
    c.dot((x, middle), KNOB + 5.0 * t.hover, color.fade(0.18 * t.hover));
    c.dot((x, middle), KNOB - 1.0 + t.press, BRIGHT);
    c.dot((x, middle), 3.0, color);
    focus_ring(c, &t, r, 8.0);
    new.filter(|v| (v - value).abs() > range.step * 0.01)
}

/// Words with a line below that lead somewhere.
pub fn link(c: &mut Canvas, ui: &mut Ui, id: Id, at: (f32, f32), label: &str, words: Font) -> bool {
    let width = c.width(label, words);
    let r = rect(at.0, at.1, width, words.size * 1.6);
    let t = ui.touch(id, r.inset(-4.0, -2.0));
    let color = STRAW.mix(BRIGHT, t.hover);
    c.text(label, rect(r.x, r.y, width + 4.0, r.h), words, color, Align::Left);
    c.line((r.x, r.bottom() - 2.0), (r.x + width, r.bottom() - 2.0), 1.0, color.fade(0.35 + 0.65 * t.hover));
    focus_ring(c, &t, r, 4.0);
    t.clicked
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Close,
    Minimize,
    Maximize,
    Restore,
    Plus,
    Hidden,
}

/// Small signs, drawn from lines, `size` pixels across.
pub fn icon(c: &Canvas, icon: Icon, (x, y): (f32, f32), size: f32, color: Color) {
    let h = size / 2.0;
    let w = (size / 9.0).max(1.1);
    match icon {
        Icon::Close => {
            c.line((x - h, y - h), (x + h, y + h), w, color);
            c.line((x + h, y - h), (x - h, y + h), w, color);
        }
        Icon::Minimize => c.line((x - h, y), (x + h, y), w, color),
        Icon::Maximize => c.outline(rect(x - h, y - h, size, size), 2.0, w, color),
        Icon::Restore => {
            c.outline(rect(x - h, y - h + 2.0, size - 2.0, size - 2.0), 2.0, w, color);
            let steps = [
                Step::Move(x - h + 2.5, y - h),
                Step::Line(x + h - 1.5, y - h),
                Step::Arc(x + h, y - h + 1.5, 1.5, true, false),
                Step::Line(x + h, y + h - 2.5),
            ];
            if let Some(shape) = c.shape(&steps) {
                c.stroke(&shape, w, color);
            }
        }
        Icon::Plus => {
            c.line((x - h, y), (x + h, y), w, color);
            c.line((x, y - h), (x, y + h), w, color);
        }
        Icon::Hidden => {
            let lid = [Step::Move(x - h, y), Step::Curve(x - h * 0.5, y - h * 0.9, x + h * 0.5, y - h * 0.9, x + h, y)];
            let below =
                [Step::Move(x - h, y), Step::Curve(x - h * 0.5, y + h * 0.9, x + h * 0.5, y + h * 0.9, x + h, y)];
            for shape in [c.shape(&lid), c.shape(&below)].into_iter().flatten() {
                c.stroke(&shape, w, color);
            }
            c.dot((x, y), size * 0.14, color);
            c.line((x - h * 0.8, y + h * 0.8), (x + h * 0.8, y - h * 0.8), w * 1.2, color);
        }
    }
}
