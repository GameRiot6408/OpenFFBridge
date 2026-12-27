//! The other pages: devices, force, the wheel the game sees, and the log.

use super::canvas::{Align, Canvas, Rect, rect};
use super::kit::{Look, Range, Ui, button, choice, focus_ring, id, link, nth, option, slider, switch};
use super::theme::*;
use crate::app::{App, Page, lock};
use crate::core::config::{ForceEngine, UNLOCK_NM};
use crate::core::wheel::Identity;
use crate::engine::Status;
use crate::sys::hidhide;

/// The part of the page that is used, with the same margins everywhere.
fn content(area: Rect) -> Rect {
    let width = area.w.min(1440.0) - 96.0;
    rect(area.x + (area.w - width) / 2.0, area.y + 24.0, width, area.h - 24.0)
}

fn heading(c: &mut Canvas, r: Rect, title: &str, detail: &str) {
    c.text(title, rect(r.x, r.y, r.w, 38.0), HEADLINE, BRIGHT, Align::Left);
    c.text(detail, rect(r.x, r.y + 38.0, r.w, 24.0), BODY, DIM, Align::Left);
}

fn rule_line(c: &Canvas, r: Rect, y: f32) {
    c.line((r.x, y), (r.right(), y), 1.0, RAISED);
}

// ------------------------------------------------------------------ Devices

pub fn devices(c: &mut Canvas, ui: &mut Ui, app: &mut App, area: Rect, scroll: &mut f32) {
    const ROW: f32 = 74.0;
    const COLUMN: f32 = 118.0;
    let r = content(area);
    heading(c, r, "Your devices", "Everything that is plugged in. Move a control to see which one it is.");
    let headings = ["Use", "Force feedback", "Hide from games"];
    let first = r.right() - COLUMN * 3.0;
    for (i, text) in headings.iter().enumerate() {
        c.text(text, rect(first + i as f32 * COLUMN, r.y + 66.0, COLUMN, 20.0), SMALL, DIM, Align::Center);
    }

    let foot = 118.0;
    let list = rect(r.x - 12.0, r.y + 90.0, r.w + 24.0, area.bottom() - foot - r.y - 90.0);
    let height = ROW * app.config.devices.len() as f32;
    let at = scrolled(ui, list, height, scroll);
    if app.config.devices.is_empty() {
        let text = "Nothing is plugged in yet. Connect your wheel, and it shows up here.";
        c.text(text, rect(list.x, list.y, list.w, 80.0), BODY, DIM, Align::Center);
    }
    let mut forget = None;
    c.clipped(list, |c| {
        for i in 0..app.config.devices.len() {
            let row = rect(r.x, list.y + i as f32 * ROW - at, r.w, ROW);
            if row.bottom() < list.y || row.y > list.bottom() {
                continue;
            }
            device(c, ui, app, i, row, first, COLUMN, &mut forget);
            rule_line(c, r, row.bottom());
        }
    });
    if let Some(i) = forget {
        app.edit(|config| {
            let device = config.devices.remove(i);
            config.mappings.retain(|rule| rule.source_device_id != device.stable_id);
        });
        app.plugged.remove(i);
        app.engine.request_scan();
    }
    hiding(c, ui, app, rect(r.x, area.bottom() - foot + 6.0, r.w, foot - 16.0));
}

#[allow(clippy::too_many_arguments)]
fn device(
    c: &mut Canvas,
    ui: &mut Ui,
    app: &mut App,
    i: usize,
    row: Rect,
    first: f32,
    column: f32,
    forget: &mut Option<usize>,
) {
    let device = app.config.devices[i].clone();
    let here = app.plugged.get(i).copied().unwrap_or(false);
    let middle = row.y + row.h / 2.0;
    let there = ui.spring(nth("device", i), 0, f32::from(here), 200.0);
    c.ring((row.x + 6.0, middle), 4.2, 1.6, DIM.fade(1.0 - there));
    c.dot((row.x + 6.0, middle), 5.0, GREEN.fade(there));
    let words = rect(row.x + 26.0, middle - 21.0, 250.0, 22.0);
    c.text(&device.name, words, STRONG, DIM.mix(BRIGHT, there), Align::Left);
    let place = match (device.vendor_id, device.product_id) {
        (Some(v), Some(p)) => format!("USB id {v:04X}:{p:04X}"),
        _ => String::new(),
    };
    c.text(if here { &place } else { "Not connected" }, words.shifted(0.0, 21.0), SMALL, DIM, Align::Left);

    let live = rect(row.x + 290.0, middle - 14.0, (first - row.x - 310.0).max(0.0), 28.0);
    if !here {
        let place = rect(live.x, middle - 16.0, 84.0, 32.0);
        if button(c, ui, nth("forget", i), place, "Forget", Look::Quiet) {
            *forget = Some(i);
        }
    } else if let Some(reading) = app.reading(i) {
        let mut x = live.x;
        for axis in reading.axes {
            if x + 7.0 > live.right() {
                break;
            }
            c.fill(rect(x, live.y, 7.0, live.h), 3.5, RAISED);
            let level = (axis + 1.0) / 2.0 * live.h;
            let color = if axis == 0.0 { LINE } else { TITANIUM };
            c.clipped(rect(x, live.bottom() - level, 7.0, level), |c| c.fill(rect(x, live.y, 7.0, live.h), 3.5, color));
            x += 12.0;
        }
        let pressed: Vec<String> =
            (0..128).filter(|b| reading.buttons >> b & 1 == 1).take(6).map(|b| (b + 1).to_string()).collect();
        if !pressed.is_empty() {
            let text = format!("Button {}", pressed.join(", "));
            c.text(
                &text,
                rect(x + 12.0, live.y, (live.right() - x - 12.0).max(0.0), live.h),
                SMALL,
                STRAW,
                Align::Left,
            );
        }
    }

    let place = |n: f32| (first + column * n + column / 2.0 - 21.0, middle - 12.0);
    if switch(c, ui, nth("use", i), place(0.0), device.enabled) {
        app.edit(|config| config.devices[i].enabled = !device.enabled);
    }
    if switch(c, ui, nth("motor", i), place(1.0), device.is_ffb_target && device.enabled) {
        app.edit(|config| {
            // Force goes to one wheel only.
            let on = !(device.is_ffb_target && device.enabled);
            config.devices.iter_mut().for_each(|d| d.is_ffb_target = false);
            config.devices[i].is_ffb_target = on;
            config.devices[i].enabled |= on;
        });
    }
    if switch(c, ui, nth("hide", i), place(2.0), device.hide_with_hid_hide && device.enabled) {
        app.edit(|config| config.devices[i].hide_with_hid_hide = !device.hide_with_hid_hide);
    }
}

fn hiding(c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect) {
    rule_line(c, r, r.y);
    let words = rect(r.x, r.y + 16.0, r.w - 230.0, 22.0);
    let installing = lock(&app.installing).clone();
    if installing.running {
        c.text("Installing HidHide", words, STRONG, BRIGHT, Align::Left);
        c.text(&installing.text, words.shifted(0.0, 22.0), SMALL, DIM, Align::Left);
        let track = rect(r.right() - 210.0, r.y + 33.0, 210.0, 6.0);
        c.fill(track, 3.0, RAISED);
        let part = ui.spring(id("install"), 0, installing.part, 200.0);
        if installing.part >= 1.0 && !ui.still {
            // Nobody knows how long the rest takes, so it only shows that it is alive.
            ui.moving = true;
            let run = ((ui.now * 0.7) % 1.0) as f32;
            c.clipped(track, |c| c.fill(rect(track.x - 80.0 + run * 290.0, track.y, 80.0, 6.0), 3.0, STRAW));
        } else {
            c.fill(rect(track.x, track.y, track.w * part, 6.0), 3.0, STRAW);
        }
        return;
    }
    let (title, detail) = match app.hidhide {
        hidhide::State::Missing => (
            "Games see your controls twice",
            "Once from your own devices and once from the bridge. HidHide prevents that. It is free, and comes from its \
             official page.",
        ),
        hidhide::State::RestartNeeded => {
            ("Restart your PC once", "HidHide is installed, but its driver only starts together with Windows.")
        }
        hidhide::State::Busy => (
            "Hidden while the bridge runs",
            "HidHide's own window is open right now. The bridge closes it when it starts.",
        ),
        hidhide::State::Ready => (
            "Hidden while the bridge runs",
            "Games only see the one wheel. Afterwards your devices come back by themselves.",
        ),
    };
    c.text(title, words, STRONG, BRIGHT, Align::Left);
    c.paragraph(detail, rect(words.x, words.y + 23.0, words.w.min(620.0), 0.0), SMALL, DIM, Align::Left);
    if app.hidhide == hidhide::State::Missing {
        if button(c, ui, id("install"), rect(r.right() - 160.0, r.y + 20.0, 160.0, 38.0), "Install HidHide", Look::Main)
        {
            app.install_hidhide();
        }
    } else {
        let on = app.config.hid_hide.enabled;
        c.text(if on { "On" } else { "Off" }, rect(r.right() - 110.0, r.y + 26.0, 56.0, 24.0), BODY, DIM, Align::Right);
        if switch(c, ui, id("hiding"), (r.right() - 42.0, r.y + 26.0), on) {
            app.edit(|config| config.hid_hide.enabled = !on);
        }
    }
}

// ------------------------------------------------------------------ Force

pub fn force(c: &mut Canvas, ui: &mut Ui, app: &mut App, area: Rect) {
    let r = content(area);
    heading(c, r, "Force feedback", "How strong the game may pull on your wheel.");
    let gap = 72.0;
    let left = rect(r.x, r.y + 86.0, (r.w - gap) * 0.5, r.h - 86.0);
    let right = rect(left.right() + gap, left.y, r.w - gap - left.w, left.h);
    strength(c, ui, app, left);
    effects(c, ui, app, right);
}

fn strength(c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect) {
    let force = app.config.force_feedback.clone();
    let (peak, limit) = (force.physical_wheel_peak_nm, force.max_nm());
    let full = limit > peak - 0.05;

    c.text("Strongest force", rect(r.x, r.y, r.w, 22.0), STRONG, TITANIUM, Align::Left);
    let shown = f64::from(ui.spring(id("limit"), 0, limit as f32, 700.0));
    let number = format!("{shown:.1}");
    let width = c.width(&number, HUGE);
    c.text(&number, rect(r.x, r.y + 20.0, width + 4.0, 62.0), HUGE, BRIGHT, Align::Left);
    c.text("Nm", rect(r.x + width + 10.0, r.y + 38.0, 60.0, 34.0), NUMBER, DIM, Align::Left);
    let place = rect(r.x + width + 60.0, r.y + 39.0, r.w - width - 60.0, 34.0);
    let words = if full {
        "the same as without the bridge".into()
    } else {
        format!("{:.0}% of your wheel", limit / peak * 100.0)
    };
    c.text(&words, place, BODY, if full { GREEN } else { DIM }, Align::Right);

    let track = rect(r.x, r.y + 88.0, r.w, 28.0);
    let range = Range { low: 0.5, high: peak, step: 0.1 };
    if let Some(value) = slider(c, ui, id("limit slider"), track, limit, range, temper((limit / peak) as f32)) {
        app.edit(|config| config.force_feedback.hard_torque_limit_nm = value);
    }
    let mut y = track.bottom() + 8.0;
    if force.hard_torque_limit_nm > UNLOCK_NM && !force.high_torque_unlocked {
        let text = "More than 10 Nm can sprain a wrist. Hold the wheel by its rim, never through the spokes.";
        let height = c.paragraph(text, rect(r.x, y, r.w - 150.0, 0.0), SMALL, STRAW, Align::Left);
        if button(c, ui, id("unlock"), rect(r.right() - 134.0, y - 2.0, 134.0, 34.0), "Allow it", Look::Plain) {
            app.edit(|config| config.force_feedback.high_torque_unlocked = true);
        }
        y += height + 6.0;
    } else {
        let text = if full {
            "The game's force goes to your wheel exactly as it was sent."
        } else {
            "The game's strongest force becomes this much, and everything below it shrinks along."
        };
        y += c.paragraph(text, rect(r.x, y, r.w, 0.0), SMALL, DIM, Align::Left);
    }

    y += 26.0;
    rule_line(c, r, y);
    y += 18.0;
    c.text("Your wheel can do", rect(r.x, y, r.w * 0.6, 22.0), STRONG, TITANIUM, Align::Left);
    c.text(&format!("{peak:.1} Nm"), rect(r.right() - 120.0, y, 120.0, 22.0), VALUE, BRIGHT, Align::Right);
    let range = Range { low: 1.0, high: 40.0, step: 0.5 };
    if let Some(value) = slider(c, ui, id("peak slider"), rect(r.x, y + 24.0, r.w, 28.0), peak, range, DIM) {
        app.edit(|config| {
            let force = &mut config.force_feedback;
            // "The same as without the bridge" stays that way when the wheel gets stronger.
            force.hard_torque_limit_nm = if full { value } else { force.hard_torque_limit_nm.min(value) };
            force.physical_wheel_peak_nm = value;
        });
    }
    let text = "At the power it is set to now. A 30 Nm motor with its power at 40% can do 12 Nm.";
    y += 56.0 + c.paragraph(text, rect(r.x, y + 56.0, r.w, 0.0), SMALL, DIM, Align::Left);

    y += 24.0;
    rule_line(c, r, y);
    y += 16.0;
    c.text("Try it", rect(r.x, y, 200.0, 22.0), STRONG, TITANIUM, Align::Left);
    let idle = app.live.status == Status::Idle;
    let text =
        if idle { "A short, gentle pull. Hands off the wheel." } else { "Stop the bridge to try the wheel by itself." };
    c.text(text, rect(r.x, y + 21.0, r.w - 230.0, 20.0), SMALL, DIM, Align::Left);
    if idle && app.config.force_target().is_some() {
        for (i, (label, pull)) in [("Pull left", -1.5), ("Pull right", 1.5)].into_iter().enumerate() {
            let place = rect(r.right() - 214.0 + 110.0 * i as f32, y + 4.0, 104.0, 36.0);
            if button(c, ui, nth("pull", i), place, label, Look::Plain) {
                app.engine.test_pull(pull);
            }
        }
    }
}

fn effects(c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect) {
    let gains = app.config.force_feedback.gains();
    c.text("What the game wants", rect(r.x, r.y, r.w, 22.0), STRONG, TITANIUM, Align::Left);
    if gains.iter().any(|g| *g != 100) {
        let label = "Back to what the game wants";
        let width = c.width(label, SMALL);
        if link(c, ui, id("reset"), (r.right() - width, r.y + 1.0), label, SMALL) {
            app.edit(|config| set_gains(config, [100; 6]));
        }
    }
    let names = ["Steering weight", "Vibration", "Springs", "Damping", "Friction", "Inertia"];
    let range = Range { low: 0.0, high: 200.0, step: 5.0 };
    let mut y = r.y + 34.0;
    for (i, name) in names.into_iter().enumerate() {
        c.text(name, rect(r.x, y, 130.0, 28.0), BODY, BRIGHT, Align::Left);
        let track = rect(r.x + 132.0, y, r.w - 132.0 - 62.0, 28.0);
        let color = if gains[i] == 100 { DIM } else { STRAW };
        if let Some(value) = slider(c, ui, nth("gain", i), track, f64::from(gains[i]), range, color) {
            let mut new = gains;
            new[i] = value as u32;
            app.edit(|config| set_gains(config, new));
        }
        c.text(&format!("{}%", gains[i]), rect(r.right() - 56.0, y, 56.0, 28.0), VALUE, BRIGHT, Align::Right);
        y += 32.0;
    }
    y += 14.0;
    rule_line(c, r, y);
    y += 16.0;

    let force = &app.config.force_feedback;
    let (on, guard, turned) = (force.enabled, force.oscillation_guard_enabled, force.invert_direction);
    let mixes = force.engine_mode == ForceEngine::Reducer;
    let row = |y: f32| rect(r.x, y, r.w, 44.0);
    if option(c, ui, id("force on"), row(y), "Force feedback", "Switch it off to steer without any force.", on) {
        app.edit(|config| config.force_feedback.enabled = !on);
    }
    y += 54.0;
    let text = "Turns the force down for a moment when the wheel shakes by itself.";
    if option(c, ui, id("guard"), row(y), "Calm a shaking wheel", text, guard) {
        app.edit(|config| config.force_feedback.oscillation_guard_enabled = !guard);
    }
    y += 54.0;
    let text = "Only if the wheel pulls into the corner instead of out of it.";
    if option(c, ui, id("reverse"), row(y), "Reverse the direction", text, turned) {
        app.edit(|config| config.force_feedback.invert_direction = !turned);
    }
    y += 54.0;
    if y + 40.0 < r.bottom() {
        let text = "Only for wheels that play nothing but a steady force.";
        if option(c, ui, id("mix"), row(y), "Mix all effects on the PC", text, mixes) {
            let mode = if mixes { ForceEngine::Native } else { ForceEngine::Reducer };
            app.edit(|config| config.force_feedback.engine_mode = mode);
        }
    }
}

fn set_gains(config: &mut crate::core::config::Config, gains: [u32; 6]) {
    let f = &mut config.force_feedback;
    [
        f.constant_gain_percent,
        f.periodic_gain_percent,
        f.spring_gain_percent,
        f.damper_gain_percent,
        f.friction_gain_percent,
        f.inertia_gain_percent,
    ] = gains;
}

// ------------------------------------------------------------------ Wheel

pub fn wheel(c: &mut Canvas, ui: &mut Ui, app: &mut App, area: Rect, sure: &mut bool) {
    let r = content(area);
    heading(c, r, "The wheel your game sees", "Pick one that your game knows. Changes count from the next start on.");
    let gap = 72.0;
    let left = rect(r.x, r.y + 82.0, (r.w - gap) * 0.5, r.h - 82.0);
    let right = rect(left.right() + gap, left.y, r.w - gap - left.w, left.h);

    let row_height = 58.0;
    for (i, identity) in Identity::ALL.iter().enumerate() {
        let row = rect(left.x - 12.0, left.y + i as f32 * row_height, left.w + 24.0, row_height - 4.0);
        let t = ui.touch(nth("identity", i), row);
        let picked = app.config.virtual_wheel.preset_id == identity.id;
        let on = ui.spring(nth("identity", i), 2, f32::from(picked), 500.0);
        c.fill(row, 10.0, RAISED.fade((0.5 * t.hover).max(on)));
        focus_ring(c, &t, row, 10.0);
        let dot = (row.x + 26.0, row.y + row.h / 2.0);
        c.ring(dot, 8.0, 1.8, DIM.mix(STRAW, on));
        c.dot(dot, 4.2 * on, STRAW);
        let words = rect(row.x + 50.0, row.y + 7.0, row.w - 60.0, 21.0);
        c.text(identity.label, words, STRONG, BRIGHT, Align::Left);
        c.text(identity.note, words.shifted(0.0, 20.0), SMALL, DIM, Align::Left);
        if t.clicked && !picked {
            app.edit(|config| config.virtual_wheel.apply(identity));
        }
    }

    let wheel = app.config.virtual_wheel.clone();
    let mut y = right.y + 4.0;
    let turns = |c: &mut Canvas, y: f32, title: &str, detail: &str, value: &str| {
        c.text(title, rect(right.x, y, right.w - 110.0, 22.0), STRONG, TITANIUM, Align::Left);
        c.text(value, rect(right.right() - 130.0, y, 130.0, 22.0), VALUE, BRIGHT, Align::Right);
        c.paragraph(detail, rect(right.x, y + 54.0, right.w, 0.0), SMALL, DIM, Align::Left)
    };
    let range = Range { low: 180.0, high: 1440.0, step: 10.0 };
    let real =
        if wheel.physical_rotation_degrees == 0 { wheel.rotation_degrees } else { wheel.physical_rotation_degrees };
    let text = "From lock to lock, as set in your wheel's own software.";
    let height = turns(c, y, "Your wheel turns", text, &format!("{real}°"));
    let track = rect(right.x, y + 24.0, right.w, 28.0);
    if let Some(value) = slider(c, ui, id("real turn"), track, f64::from(real), range, DIM) {
        app.edit(|config| {
            let value = value as u32;
            let same = value == config.virtual_wheel.rotation_degrees;
            config.virtual_wheel.physical_rotation_degrees = if same { 0 } else { value };
        });
    }
    y += 54.0 + height + 22.0;
    let text = "The game reaches full lock here. Smaller than your wheel's own value makes steering quicker.";
    let height = turns(c, y, "Steering in the game", text, &format!("{}°", wheel.rotation_degrees));
    let track = rect(right.x, y + 24.0, right.w, 28.0);
    if let Some(value) = slider(c, ui, id("game turn"), track, f64::from(wheel.rotation_degrees), range, STRAW) {
        app.edit(|config| {
            // Without a value of its own, the real wheel used to follow this one.
            if config.virtual_wheel.physical_rotation_degrees == 0 {
                config.virtual_wheel.physical_rotation_degrees = config.virtual_wheel.rotation_degrees;
            }
            config.virtual_wheel.rotation_degrees = value as u32;
        });
    }
    y += 54.0 + height + 22.0;
    rule_line(c, right, y);
    y += 18.0;
    c.text("Updates per second", rect(right.x, y, 200.0, 34.0), STRONG, TITANIUM, Align::Left);
    let rates = [250, 500, 1000];
    let picked = rates.iter().position(|rate| *rate == app.config.runtime.polling_hz);
    let place = rect(right.right() - 220.0, y, 220.0, 34.0);
    if let Some(i) = choice(c, ui, id("rate"), place, &["250", "500", "1000"], picked) {
        app.edit(|config| config.runtime.polling_hz = rates[i]);
    }

    let y = right.bottom() - 76.0;
    rule_line(c, right, y);
    let version = format!("OpenFFBridge {}", env!("CARGO_PKG_VERSION"));
    c.text(&version, rect(right.x, y + 14.0, right.w, 20.0), SMALL, DIM, Align::Left);
    let mut x = right.x;
    let project = "https://github.com/GameRiot6408/OpenFFBridge";
    for (name, address) in [("Project page", project), ("Licences", &format!("{project}/blob/main/THIRD-PARTY.md"))] {
        if link(c, ui, id(name), (x, y + 35.0), name, SMALL) {
            super::open(address);
        }
        x += c.width(name, SMALL) + 18.0;
    }
    let idle = app.live.status == Status::Idle;
    let label = if *sure { "Remove it all and close" } else { "Remove from this PC" };
    let width = c.width(label, STRONG) + 30.0;
    if idle && button(c, ui, id("remove"), rect(right.right() - width, y + 18.0, width, 36.0), label, Look::Quiet) {
        if *sure {
            match app.remove_everything() {
                Ok(()) => super::close_now(),
                Err(problem) => app.say(problem, crate::app::Tone::Problem),
            }
        } else {
            *sure = true;
            let text = "This takes the virtual wheel's driver and your settings out of Windows. Press again to do it.";
            app.say(text, crate::app::Tone::Problem);
        }
    }
}

// ------------------------------------------------------------------ Log

pub fn log(c: &mut Canvas, ui: &mut Ui, app: &mut App, area: Rect, scroll: &mut f32) {
    const LINE_HEIGHT: f32 = 26.0;
    let r = content(area);
    heading(c, r, "What happened", "Useful when you ask for help.");
    if button(c, ui, id("copy"), rect(r.right() - 110.0, r.y + 14.0, 110.0, 36.0), "Copy", Look::Plain) {
        let lines: Vec<String> = app.log.iter().map(|(time, text)| format!("{time}  {text}")).collect();
        super::copy(&lines.join("\r\n"));
    }
    let list = rect(r.x, r.y + 84.0, r.w, r.h - 100.0);
    // The newest line is on top, so it is there without scrolling.
    let at = scrolled(ui, list, app.log.len() as f32 * LINE_HEIGHT, scroll);
    c.clipped(list, |c| {
        for (i, (time, text)) in app.log.iter().rev().enumerate() {
            let y = list.y + i as f32 * LINE_HEIGHT - at;
            if y > list.bottom() {
                break;
            }
            if y + LINE_HEIGHT > list.y {
                c.text(time, rect(list.x, y, 76.0, LINE_HEIGHT), VALUE, DIM, Align::Left);
                c.text(text, rect(list.x + 84.0, y, list.w - 84.0, LINE_HEIGHT), BODY, TITANIUM, Align::Left);
            }
        }
    });
}

/// Follows the mouse wheel over a list. Returns how far it is scrolled now.
fn scrolled(ui: &mut Ui, list: Rect, height: f32, scroll: &mut f32) -> f32 {
    if list.has(ui.mouse) && !ui.covered {
        *scroll -= ui.scroll * 74.0;
    }
    *scroll = scroll.clamp(0.0, (height - list.h).max(0.0));
    ui.spring(id("scroll") ^ u64::from(list.y.to_bits()), 0, *scroll, 420.0)
}

/// Whether a page has anything that changes with every movement of a control.
pub fn is_live(page: Page) -> bool {
    matches!(page, Page::Drive | Page::Devices)
}
