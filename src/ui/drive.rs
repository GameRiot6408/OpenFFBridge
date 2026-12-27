//! The dashboard. It shows what the bridge does: your own devices on the left, a line from each one
//! to whatever it drives, and everything together is the one wheel your game sees. Force runs the
//! other way along the same line.

use super::canvas::{Align, Canvas, Rect, Shape, Step, rect};
use super::kit::{Icon, Ui, icon, id, nth};
use super::motion::{Spring, ease_both, ease_out, progress};
use super::theme::*;
use super::wheel_art::{Pose, WheelArt};
use crate::app::{App, Page, control_name, describe};
use crate::core::mapping::{Control, Reading};
use crate::engine::{MAX_DEVICES, Status, Step as Stage};

/// How long the drawing at the start takes, and then its way to its place.
const SKETCH: f64 = 0.75;
const SETTLE: f64 = 0.55;

pub struct Drive {
    art: Option<WheelArt>,
    opened: f64,
    title: Fade,
    detail: Fade,
    turned: Spring,
    last: [Option<Reading>; MAX_DEVICES],
    moved: [f64; MAX_DEVICES],
}

struct Places {
    left: f32,
    right: f32,
    wheel: (f32, f32),
    radius: f32,
    pedals: Rect,
    strip: Rect,
}

fn places(area: Rect) -> Places {
    let width = area.w.min(1440.0) - 96.0;
    let left = area.x + (area.w - width) / 2.0;
    let strip = rect(left, area.bottom() - 62.0, width, 36.0);
    let top = area.y + 78.0;
    let room = strip.y - top - 66.0;
    let across = (width * 0.23).clamp(262.0, 320.0);
    let pedals = left + width - across;
    let x = left + width * 0.505;
    // As large as it can be without its ring of force touching the pedals.
    let radius = (room / 2.16).min((pedals - 30.0 - x) / 1.17).max(80.0);
    // On a very tall window the rest of the space is shared above and below.
    let spare = (room - radius * 2.16).max(0.0) / 2.0;
    let wheel = (x, top + spare + radius * 1.17);
    let height = (radius * 1.42).min(380.0);
    let pedals = rect(pedals, wheel.1 - height / 2.0 - 8.0, across, height);
    Places { left, right: left + width, wheel, radius, pedals, strip }
}

impl Drive {
    pub fn new(now: f64) -> Self {
        Self {
            art: None,
            opened: now,
            title: Fade::default(),
            detail: Fade::default(),
            turned: Spring::new(0.0),
            last: [None; MAX_DEVICES],
            moved: [f64::NEG_INFINITY; MAX_DEVICES],
        }
    }

    /// How much of the window around the wheel is there yet.
    pub fn opening(&self, now: f64) -> f32 {
        ease_out(progress(now, self.opened + SKETCH, SETTLE))
    }

    pub fn draw(&mut self, c: &mut Canvas, ui: &mut Ui, app: &mut App, area: Rect, window: Rect) {
        let p = places(area);
        let shown = c.alpha;
        let settled = if ui.still { 1.0 } else { self.opening(ui.now) };
        ui.moving |= settled < 1.0;
        self.watch(app, ui.now);

        c.alpha = shown;
        let on = ui.spring(id("bridge on"), 2, running(app), 60.0);
        let heat = ui.spring(id("glow"), 0, app.live.force.abs() as f32 * on, 90.0).clamp(0.0, 1.0);
        c.glow(p.wheel, p.radius * 1.75, temper(heat).fade((0.10 * on + 0.26 * heat) * settled), ASPHALT);
        c.alpha = shown * settled;
        self.words(c, ui, app, rect(p.left, area.y + 24.0, p.right - p.left, 80.0));
        self.lines(c, ui, app, &p);
        devices(c, ui, app, &p);
        self.pedals(c, ui, app, p.pedals);
        strip(c, ui, app, p.strip);

        c.alpha = shown;
        self.wheel(c, ui, app, &p, settled, window);
        c.alpha = shown;
    }

    /// Notices which devices are being used, so their lines can show it.
    fn watch(&mut self, app: &App, now: f64) {
        for ((last, moved), reading) in self.last.iter_mut().zip(&mut self.moved).zip(&app.live.inputs) {
            if let (Some(before), Some(reading)) = (last.as_ref(), reading) {
                let turned = before.axes.iter().zip(reading.axes).any(|(a, b)| (a - b).abs() > 0.002);
                if turned || before.buttons != reading.buttons || before.povs != reading.povs {
                    *moved = now;
                }
            }
            *last = *reading;
        }
    }

    fn words(&mut self, c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect) {
        let wheel = app.config.virtual_wheel.product_string.trim_end_matches(" Base").to_string();
        let there = app.config.devices.iter().zip(&app.plugged).filter(|(d, plugged)| d.enabled && **plugged);
        let names: Vec<&str> = there.map(|(d, _)| d.name.as_str()).collect();
        let force = app.config.force_target().map_or("your wheel", |d| d.name.as_str());
        let mut problem = None;
        let (title, detail) = match app.live.status {
            Status::Idle => {
                problem = app.config.problems().into_iter().next();
                let title = match names.as_slice() {
                    [] if !app.looked => "Looking for your devices".into(),
                    [] => "Plug in your wheel".into(),
                    [one] => format!("Your game sees your {one}"),
                    many => format!("Your game sees {} separate devices", many.len()),
                };
                let detail = match names.len() {
                    0 if !app.looked => String::new(),
                    0 => "Wheel, pedals and buttons show up here as soon as they are connected.".into(),
                    _ => format!("Start the bridge, and it sees one {wheel} instead."),
                };
                (title, detail)
            }
            Status::Starting(Stage::Hiding) => {
                ("Hiding your devices from games".into(), "This takes a few seconds.".into())
            }
            Status::Starting(Stage::Creating) => (format!("Plugging in a {wheel}"), "This takes a few seconds.".into()),
            Status::Starting(Stage::Connecting) => ("Connecting force feedback".into(), "Almost there.".into()),
            Status::Running => {
                let detail = if !app.config.force_feedback.enabled {
                    "Force feedback is switched off.".into()
                } else if app.live.force_ready {
                    "Keep this open while you play.".into()
                } else {
                    format!("Waiting for your {force}. Force feedback returns by itself.")
                };
                (format!("Your game sees one {wheel}"), detail)
            }
            Status::Stopping => (format!("Unplugging the {wheel}"), "Your own devices come back for games.".into()),
        };
        self.title.draw(c, ui, &title, rect(r.x, r.y, r.w, 38.0), HEADLINE, BRIGHT);
        let place = rect(r.x, r.y + 38.0, r.w, 24.0);
        match problem {
            Some(problem) => {
                if super::kit::link(c, ui, id("problem"), (place.x, place.y + 1.0), &problem.text, BODY) {
                    app.start();
                }
            }
            None => self.detail.draw(c, ui, &detail, place, BODY, DIM),
        }
    }

    // -------------------------------------------------------------- The lines

    fn lines(&self, c: &mut Canvas, ui: &mut Ui, app: &App, p: &Places) {
        let nodes = nodes(app, p);
        let widest = nodes.iter().map(|n| c.width(&app.config.devices[n.device].name, STRONG)).fold(110.0, f32::max);
        let out = p.left + 40.0 + widest.min(184.0);
        let on = ui.spring(id("bridge on"), 0, running(app), 60.0);
        let to_wheel = nodes.iter().filter(|n| n.wheel).count();
        let to_pedals = nodes.iter().filter(|n| n.pedals).count();
        let (mut wheel_place, mut pedal_place) = (0, 0);
        for (rank, node) in nodes.iter().enumerate() {
            let riser = out + 22.0 + 9.0 * (nodes.len() - 1 - rank) as f32;
            let mut ends: Vec<(Vec<(f32, f32)>, bool)> = Vec::new();
            if node.wheel {
                let y = p.wheel.1 - 26.0 + 12.0 * (wheel_place as f32 - (to_wheel - 1) as f32 / 2.0);
                wheel_place += 1;
                ends.push((vec![(out, node.y), (riser, node.y), (riser, y), (p.wheel.0 - p.radius * 0.95, y)], true));
            }
            if node.pedals {
                // Behind the wheel and out on the other side.
                let y = p.wheel.1 + 30.0 + 12.0 * (pedal_place as f32 - (to_pedals - 1) as f32 / 2.0);
                pedal_place += 1;
                ends.push((vec![(out, node.y), (riser, node.y), (riser, y), (p.pedals.x - 14.0, y)], false));
            }
            if node.buttons {
                ends.push((vec![(out, node.y), (riser, node.y), (riser, p.strip.y - 10.0)], false));
            }
            let live = node.slot.is_some_and(|slot| ui.now - self.moved[slot] < 0.25);
            for (i, (points, is_wheel)) in ends.into_iter().enumerate() {
                let Some(shape) = route(c, &points) else { continue };
                let line = nth("line", rank * 4 + i);
                let there = ui.spring(line, 0, f32::from(node.connected), 200.0);
                c.stroke(&shape, 2.0, RAISED.mix(LINE, there));
                c.stroke_part(&shape, 0.0, on * there, 2.0, DIM.fade(0.75));
                if let Some(end) = points.last() {
                    c.dot(*end, 3.5, LINE.mix(TITANIUM, on * there));
                }
                let busy = ui.spring(line, 1, f32::from(live && node.connected), 120.0);
                pulse(c, ui, &shape, busy * (0.35 + 0.65 * on), STRAW, false);
                if is_wheel && node.force {
                    let force = app.live.force.abs() as f32;
                    let strong = ui.spring(line, 2, if on > 0.9 { force } else { 0.0 }, 200.0);
                    pulse(c, ui, &shape, strong.powf(0.6), temper(strong), true);
                }
            }
        }
    }

    // -------------------------------------------------------------- The wheel

    fn wheel(&mut self, c: &mut Canvas, ui: &mut Ui, app: &mut App, p: &Places, settled: f32, window: Rect) {
        if self.art.is_none() {
            self.art = WheelArt::new(c);
        }
        let on = ui.spring(id("bridge on"), 1, running(app), 90.0);
        let steers = app.config.rule(Control::Steering, 0);
        let degrees = steering_degrees(app);
        // Raw sensor steps are finer than the screen, and a wheel this heavy never jumps.
        ui.moving |= self.turned.follow(degrees as f32, 2600.0, ui.dt);
        let turned = if ui.still { degrees as f32 } else { self.turned.at };

        let sketch = if ui.still { 1.0 } else { ease_both(progress(ui.now, self.opened, SKETCH)) };
        ui.moving |= sketch < 1.0;
        let from = (window.w / 2.0, window.h * 0.46);
        let blend = |a: f32, b: f32| a + (b - a) * settled;
        let center = (blend(from.0, p.wheel.0), blend(from.1, p.wheel.1));
        let radius = blend((window.h * 0.21).min(170.0), p.radius);

        let hit = rect(center.0 - radius, center.1 - radius, 2.0 * radius, 2.0 * radius);
        let t = ui.touch(id("steering"), hit);
        let force = ui.spring(id("force"), 0, app.live.force as f32, 4000.0);
        let force = if on > 0.05 { force } else { 0.0 };
        let paddle = |button: usize| f32::from(app.live.output.buttons >> button & 1 == 1);
        let pose = Pose {
            degrees: turned * settled,
            solid: ease_both(settled),
            drawn: sketch,
            light: 0.52 + 0.48 * on + 0.10 * t.hover * (1.0 - on),
            paddles: [paddle(12), paddle(13)],
        };
        if let Some(art) = &self.art {
            let shown = c.alpha;
            c.alpha = shown * settled;
            if app.config.force_feedback.enabled {
                art.draw_force(c, center, radius, force, 0.25 + 0.75 * on);
            }
            c.alpha = shown;
            art.draw(c, center, radius, pose);
        }
        if t.focused {
            c.ring(center, radius + 5.0, 2.0, BRIGHT.fade(0.85));
        }

        c.alpha *= settled;
        let below = center.1 + radius * 1.0 + 14.0;
        let place = rect(center.0 - 130.0, below, 260.0, 34.0);
        if let Some(rule) = steers {
            c.text(&format!("{turned:.0}°"), place, NUMBER, BRIGHT.fade(0.55 + 0.45 * on), Align::Center);
            let tip =
                format!("Steering comes from {} of {}. Click to change it.", describe(rule), rule.source_device_name);
            // Above the hub, where it covers nothing but the wheel.
            let hub = hit.inset(radius * 0.66, radius * 0.66);
            ui.tip(id("steering"), if settled < 1.0 { 0.0 } else { t.hover }, hub, &tip);
        } else {
            c.text("Click the wheel and turn yours", place, STRONG, STRAW, Align::Center);
        }
        if t.clicked {
            app.assign(Control::Steering, 0);
        }

        // While it opens, say what it is doing.
        let title = 1.0 - ease_out(progress(ui.now, self.opened + SKETCH, 0.2));
        if title > 0.01 && !ui.still {
            c.alpha = sketch * title;
            let words = rect(0.0, from.1 + radius + 26.0, window.w, 34.0);
            c.text("OpenFFBridge", words, HEADLINE, BRIGHT, Align::Center);
            let what = if app.looked { "Your devices are ready" } else { "Looking for your devices" };
            c.text(what, words.shifted(0.0, 32.0), BODY, DIM, Align::Center);
        }
    }

    // -------------------------------------------------------------- The pedals

    fn pedals(&self, c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect) {
        // From left to right as in a car.
        let order = [Control::Clutch, Control::Brake, Control::Accelerator, Control::Handbrake];
        let gap = 16.0;
        let width = (r.w - 3.0 * gap) / 4.0;
        for (i, control) in order.into_iter().enumerate() {
            let place = rect(r.x + i as f32 * (width + gap), r.y, width, r.h);
            let name = nth("pedal", i);
            let t = ui.touch(name, rect(place.x - 4.0, place.y, place.w + 8.0, place.h + 46.0));
            let rule = app.config.rule(control, 0).cloned();
            let value = app.live.output.pedal(control) as f32;
            pedal(c, ui, place, value, rule.is_some(), t.hover);
            super::kit::focus_ring(c, &t, place, 12.0);

            let label = rect(place.x - 14.0, place.bottom() + 9.0, place.w + 28.0, 18.0);
            c.text(control.label(), label, SMALL, if rule.is_some() { TITANIUM } else { DIM }, Align::Center);
            let below = label.shifted(0.0, 17.0);
            match &rule {
                Some(rule) => {
                    c.text(&format!("{:.0}%", value * 100.0), below, VALUE, BRIGHT, Align::Center);
                    let tip = format!("{} of {}. Click to change it.", describe(rule), rule.source_device_name);
                    ui.tip(name, t.hover, place, &capital(&tip));
                }
                None => c.text("Assign", below, SMALL, STRAW.fade(0.55 + 0.45 * t.hover), Align::Center),
            }
            if t.clicked {
                app.assign(control, 0);
            }
        }
    }
}

/// A drilled race pedal that fills up as it is pressed.
fn pedal(c: &mut Canvas, ui: &mut Ui, r: Rect, value: f32, assigned: bool, hover: f32) {
    let plate = if assigned { RAISED } else { CARBON };
    c.fill(r, 12.0, plate.mix(LINE, hover * 0.6));
    if assigned {
        let level = value.clamp(0.0, 1.0) * r.h;
        c.clipped(rect(r.x, r.bottom() - level, r.w, level), |c| c.fill(r, 12.0, STRAW));
        if value > 0.985 {
            c.outline(r, 12.0, 2.0, BRIGHT.fade(0.7));
        }
    }
    let rows = ((r.h - 30.0) / 26.0).floor().max(1.0);
    let step = (r.h - 30.0) / rows;
    for row in 0..=rows as usize {
        let y = r.y + 15.0 + row as f32 * step;
        for side in [0.31, 0.69] {
            c.dot((r.x + r.w * side, y), 3.6, ASPHALT.fade(if assigned { 0.85 } else { 0.5 }));
        }
    }
    if !assigned {
        c.outline(r, 12.0, 1.5, LINE);
        let (x, y) = r.center();
        let show = ui.spring(id("add") ^ r.x.to_bits() as u64, 0, hover, 500.0);
        c.dot((x, y), 13.0, ASPHALT.fade(show));
        icon(c, Icon::Plus, (x, y), 11.0, STRAW.fade(show));
    }
}

fn running(app: &App) -> f32 {
    match app.live.status {
        Status::Idle | Status::Stopping | Status::Starting(Stage::Hiding) => 0.0,
        Status::Starting(Stage::Creating) => 0.45,
        Status::Starting(Stage::Connecting) => 0.8,
        Status::Running => 1.0,
    }
}

/// How far the real wheel is turned, also when the game is at its lock already.
fn steering_degrees(app: &App) -> f64 {
    let settings = &app.config.virtual_wheel;
    match app.config.rule(Control::Steering, 0).and_then(|rule| app.raw(rule).map(|raw| rule.transform.apply(raw))) {
        Some(turned) if settings.physical_rotation_degrees > 0 => {
            turned * f64::from(settings.physical_rotation_degrees) / 2.0
        }
        _ => settings.shown_degrees(app.live.output.steering),
    }
}

// ------------------------------------------------------------------ Your devices

struct Node {
    device: usize,
    y: f32,
    slot: Option<usize>,
    connected: bool,
    force: bool,
    wheel: bool,
    pedals: bool,
    buttons: bool,
}

const NODE: f32 = 62.0;

fn nodes(app: &App, p: &Places) -> Vec<Node> {
    let enabled: Vec<usize> = (0..app.config.devices.len()).filter(|i| app.config.devices[*i].enabled).collect();
    // The ones that are there or have something to do come first.
    let used = |i: usize| app.config.mappings.iter().any(|r| r.source_device_id == app.config.devices[i].stable_id);
    let mut shown: Vec<(usize, usize)> = enabled.iter().copied().enumerate().collect();
    shown.sort_by_key(|(_, i)| !(app.plugged.get(*i).copied().unwrap_or(false) || used(*i)));
    let most = (((p.strip.y - p.wheel.1 + p.radius) / NODE) as usize).clamp(2, 6);
    shown.truncate(most);
    let top = p.wheel.1 - NODE * (shown.len() as f32 - 1.0) / 2.0;
    shown
        .iter()
        .enumerate()
        .map(|(rank, (slot, i))| {
            let device = &app.config.devices[*i];
            let drives = |what: &dyn Fn(Control) -> bool| {
                app.config.mappings.iter().any(|r| r.source_device_id == device.stable_id && what(r.target))
            };
            let force = device.is_ffb_target && app.config.force_feedback.enabled;
            Node {
                device: *i,
                y: top + rank as f32 * NODE,
                slot: (*slot < MAX_DEVICES).then_some(*slot),
                connected: app.plugged.get(*i).copied().unwrap_or(false),
                force,
                wheel: force || drives(&|c| c == Control::Steering),
                pedals: drives(&Control::is_pedal),
                buttons: drives(&|c| matches!(c, Control::Button | Control::Pov)),
            }
        })
        .collect()
}

fn devices(c: &mut Canvas, ui: &mut Ui, app: &mut App, p: &Places) {
    let hidden = matches!(app.live.status, Status::Running | Status::Starting(Stage::Creating | Stage::Connecting))
        && app.config.hid_hide.enabled
        && app.hidhide == crate::sys::hidhide::State::Ready;
    for (rank, node) in nodes(app, p).iter().enumerate() {
        let device = &app.config.devices[node.device];
        let name = nth("node", rank);
        let y = ui.spring(name, 2, node.y, 300.0);
        let r = rect(p.left - 10.0, y - 25.0, 226.0, 50.0);
        let t = ui.touch(name, r);
        c.fill(r, 9.0, RAISED.fade(0.55 * t.hover));
        super::kit::focus_ring(c, &t, r, 9.0);
        let there = ui.spring(name, 3, f32::from(node.connected), 200.0);
        let dot = (p.left + 6.0, y - 9.0);
        c.ring(dot, 4.2, 1.6, DIM.fade(1.0 - there));
        c.dot(dot, 5.0, GREEN.fade(there));
        c.text(&device.name, rect(p.left + 22.0, y - 20.0, 184.0, 22.0), STRONG, DIM.mix(BRIGHT, there), Align::Left);
        let work: Vec<&str> = [
            (node.wheel && node.force, "Steering and force"),
            (node.wheel && !node.force, "Steering"),
            (node.pedals, "Pedals"),
            (node.buttons, "Buttons"),
        ]
        .into_iter()
        .filter_map(|(yes, what)| yes.then_some(what))
        .collect();
        let text = match (node.connected, work.is_empty()) {
            (false, _) => "Not connected".to_string(),
            (true, true) => "Not used for anything yet".into(),
            (true, false) => work.join(", "),
        };
        let mut x = p.left + 22.0;
        let hide = ui.spring(name, 4, f32::from(hidden && node.connected && device.hide_with_hid_hide), 200.0);
        if hide > 0.01 {
            icon(c, Icon::Hidden, (x + 7.0, y + 10.5), 13.0, STRAW.fade(hide));
            x += 20.0 * hide;
        }
        c.text(&text, rect(x, y + 1.0, p.left + 206.0 - x, 19.0), SMALL, DIM, Align::Left);
        if hidden {
            ui.tip(name, t.hover, r, "Games cannot see this device while the bridge runs.");
        }
        if t.clicked {
            app.page = Page::Devices;
        }
    }
}

// ------------------------------------------------------------------ Buttons

fn strip(c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect) {
    let mut x = r.x;
    let output = app.live.output;
    let mut key = |c: &mut Canvas, ui: &mut Ui, app: &mut App, control: Control, index: usize, label: &str| {
        let rule = app.config.rule(control, index).cloned();
        let width = (c.width(label, STRONG) + 24.0).max(36.0);
        if x + width > r.right() - 44.0 {
            return;
        }
        let place = rect(x, r.y, width, r.h);
        x += width + 8.0;
        let name = nth("key", index + 256 * usize::from(control == Control::Pov));
        let t = ui.touch(name, place);
        let pressed = match control {
            Control::Pov => output.pov.is_some(),
            _ => output.buttons >> index & 1 == 1,
        };
        // On at once, off slowly, so even the shortest press can be seen.
        let lit = ui.spring(name, 2, f32::from(pressed), if pressed { 6000.0 } else { 160.0 });
        let place = place.shifted(0.0, lit * 1.5);
        if rule.is_some() {
            c.fill(place, 9.0, RAISED.mix(LINE, t.hover).mix(STRAW, lit));
        } else {
            c.outline(place, 9.0, 1.5, LINE.mix(DIM, t.hover));
        }
        let color = if rule.is_some() { TITANIUM.mix(ASPHALT, lit) } else { DIM.mix(STRAW, t.hover) };
        c.text(label, place, STRONG, color, Align::Center);
        super::kit::focus_ring(c, &t, place, 9.0);
        let what = control_name(control, index);
        let tip = match &rule {
            Some(rule) => format!("{what} is {} of {}. Click to change it.", describe(rule), rule.source_device_name),
            None => format!("Click, then press what should be your {}.", what.to_lowercase()),
        };
        ui.tip(name, t.hover, place, &tip);
        if t.clicked {
            app.assign(control, index);
        }
    };

    key(c, ui, app, Control::Button, 12, "Shift down");
    key(c, ui, app, Control::Button, 13, "Shift up");
    let arrow = match output.pov {
        Some(angle) => ["up", "up right", "right", "down right", "down", "down left", "left", "up left"]
            [(usize::from(angle) + 2_250) / 4_500 % 8],
        None => "",
    };
    let label = if arrow.is_empty() { "D-pad".to_string() } else { format!("D-pad {arrow}") };
    key(c, ui, app, Control::Pov, 0, &label);
    let mut buttons: Vec<usize> = app
        .config
        .mappings
        .iter()
        .filter(|rule| rule.target == Control::Button && !matches!(rule.target_index, 12 | 13))
        .map(|rule| rule.target_index)
        .collect();
    buttons.sort_unstable();
    buttons.dedup();
    let none = buttons.is_empty();
    for index in buttons {
        key(c, ui, app, Control::Button, index, &(index + 1).to_string());
    }

    if let Some(free) = app.free_button() {
        let place = rect(x, r.y, if none { 132.0 } else { 36.0 }, r.h);
        let t = ui.touch(id("new button"), place);
        c.fill(place, 9.0, RAISED.fade(t.hover));
        c.outline(place, 9.0, 1.5, LINE.mix(STRAW, t.hover));
        let color = DIM.mix(STRAW, t.hover.max(if none { 0.7 } else { 0.0 }));
        icon(c, Icon::Plus, (place.x + 18.0, place.y + place.h / 2.0), 11.0, color);
        if none {
            c.text("Add a button", rect(place.x + 32.0, place.y, 100.0, place.h), STRONG, color, Align::Left);
        }
        super::kit::focus_ring(c, &t, place, 9.0);
        ui.tip(id("new button"), t.hover, place, "Add a button: click here, then press it.");
        if t.clicked {
            app.assign(Control::Button, free);
        }
    }
}

// ------------------------------------------------------------------ Drawing helpers

/// A line with soft corners through these points.
fn route(c: &Canvas, points: &[(f32, f32)]) -> Option<Shape> {
    const CORNER: f32 = 14.0;
    let mut steps = vec![Step::Move(points.first()?.0, points.first()?.1)];
    for i in 1..points.len() {
        let (before, here) = (points[i - 1], points[i]);
        let Some(after) = points.get(i + 1) else {
            steps.push(Step::Line(here.0, here.1));
            break;
        };
        let toward = |to: (f32, f32), most: f32| {
            let (dx, dy) = (to.0 - here.0, to.1 - here.1);
            let length = dx.hypot(dy).max(0.001);
            let step = most.min(length / 2.0);
            (here.0 + dx / length * step, here.1 + dy / length * step)
        };
        let short = (here.0 - before.0).abs() + (here.1 - before.1).abs();
        let corner = CORNER.min(short).min((after.0 - here.0).abs() + (after.1 - here.1).abs());
        let (a, b) = (toward(before, corner), toward(*after, corner));
        steps.push(Step::Line(a.0, a.1));
        steps.push(Step::Curve(here.0, here.1, here.0, here.1, b.0, b.1));
    }
    c.shape(&steps)
}

/// Light that runs along a line while something is going on.
fn pulse(c: &Canvas, ui: &mut Ui, shape: &Shape, strength: f32, color: super::canvas::Color, back: bool) {
    if strength < 0.02 {
        return;
    }
    if ui.still {
        c.stroke(shape, 2.4, color.fade(strength * 0.8));
        return;
    }
    ui.moving = true;
    const LENGTH: f32 = 0.16;
    for shift in [0.0, 0.5] {
        let run = ((ui.now * 0.75 + shift) % 1.0) as f32 * (1.0 + LENGTH);
        let head = if back { 1.0 + LENGTH - run } else { run };
        let (from, to) = ((head - LENGTH).max(0.0), head.min(1.0));
        c.stroke_part(shape, from, to, 2.6, color.fade(strength));
    }
}

/// Words that change with a soft crossfade.
#[derive(Default)]
struct Fade {
    now: String,
    before: String,
    since: f64,
}

impl Fade {
    fn draw(
        &mut self,
        c: &mut Canvas,
        ui: &mut Ui,
        text: &str,
        r: Rect,
        font: super::canvas::Font,
        color: super::canvas::Color,
    ) {
        if self.now != text {
            self.before = std::mem::replace(&mut self.now, text.into());
            self.since = if self.before.is_empty() { f64::NEG_INFINITY } else { ui.now };
        }
        let t = if ui.still { 1.0 } else { progress(ui.now, self.since, 0.32) };
        ui.moving |= t < 1.0;
        if t < 1.0 {
            let gone = 1.0 - (t * 2.0).min(1.0);
            c.text(&self.before, r.shifted(0.0, -6.0 * (1.0 - gone)), font, color.fade(gone), Align::Left);
        }
        let come = ease_out((t * 2.0 - 0.6).clamp(0.0, 1.0));
        c.text(&self.now, r.shifted(0.0, 7.0 * (1.0 - come)), font, color.fade(come), Align::Left);
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}
