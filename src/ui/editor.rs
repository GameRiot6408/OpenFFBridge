//! Assigning a control by moving it, and fine-tuning it afterwards.

use super::canvas::{Align, Canvas, Rect, Step, rect};
use super::kit::{Key, Look, Range, Ui, button, id, option, slider};
use super::motion::ease_out;
use super::theme::*;
use crate::app::{App, control_name, describe};
use crate::core::assign::{Phase, replace};
use crate::core::mapping::{Control, InputKind, Rule};
use crate::engine::Status;

pub fn draw(c: &mut Canvas, ui: &mut Ui, app: &mut App, window: Rect) {
    let open = app.editing.is_some() || app.closing;
    let show = ui.spring_from(id("editor"), 0, 0.0, f32::from(open), 520.0).clamp(0.0, 1.0);
    if show < 0.01 {
        return;
    }
    c.alpha = 1.0;
    c.fill(window, 0.0, ASPHALT.fade(0.78 * show));
    if !open {
        return;
    }
    if ui.has_key(Key::Escape) {
        (app.editing, app.closing) = (None, false);
        return;
    }
    c.alpha = show;
    let lift = 14.0 * (1.0 - ease_out(show));
    let card = |height: f32| rect((window.w - 480.0) / 2.0, (window.h - height) / 2.0 - 16.0 + lift, 480.0, height);
    if app.closing {
        closing(c, ui, app, card(196.0));
    } else if let Some(editing) = &app.editing {
        let (control, index) = (editing.control, editing.index);
        match app.config.rule(control, index).cloned() {
            Some(rule) if editing.session.is_none() => tune(c, ui, app, &card, rule),
            assigned => listen(c, ui, app, card(280.0), control, index, assigned.is_some()),
        }
    }
    c.alpha = 1.0;
}

fn sheet(c: &mut Canvas, r: Rect, title: &str) {
    c.shadow(r, 16.0, 30.0);
    c.fill(r, 16.0, CARBON);
    c.outline(r, 16.0, 1.0, LINE);
    c.text(title, rect(r.x + 28.0, r.y + 22.0, r.w - 56.0, 34.0), HEADLINE, BRIGHT, Align::Left);
}

fn listen(c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect, control: Control, index: usize, assigned: bool) {
    sheet(c, r, &control_name(control, index));
    let session = app.editing.as_ref().and_then(|e| e.session.as_ref());
    let phase = session.map_or(Phase::Waiting, |s| s.phase());
    let text = match (control, phase) {
        (_, Phase::Pressed) => "Good. Now let it go again.",
        (Control::Steering, _) => "Turn your wheel to one side.",
        (Control::Button, _) => "Press the button you want to use.",
        (Control::Pov, _) => "Press any direction of your D-pad.",
        (Control::Handbrake, _) => "Pull the handbrake all the way, then let it go.",
        _ => "Press the pedal all the way down, then let it go.",
    };
    c.text(text, rect(r.x + 28.0, r.y + 58.0, r.w - 56.0, 24.0), BODY, TITANIUM, Align::Left);

    let place = rect(r.x + 28.0, r.y + 112.0, r.w - 56.0, 62.0);
    match session.and_then(|s| s.travel()) {
        Some((now, peak)) => {
            let track = rect(place.x, place.y + 22.0, place.w, 16.0);
            c.fill(track, 8.0, RAISED);
            c.fill(rect(track.x, track.y, track.w * peak.clamp(0.0, 1.0) as f32, track.h), 8.0, LINE);
            let level = ui.spring(id("travel"), 0, now.clamp(0.0, 1.0) as f32, 3000.0);
            c.fill(rect(track.x, track.y, (track.w * level).max(16.0), track.h), 8.0, STRAW);
        }
        None => {
            // Three rings that spread out: "I am listening."
            let center = (place.x + place.w / 2.0, place.y + place.h / 2.0);
            let run = if ui.still { 0.5 } else { ((ui.now * 0.55) % 1.0) as f32 };
            ui.moving |= !ui.still;
            for i in 0..3 {
                let t = (run + i as f32 / 3.0) % 1.0;
                c.ring(center, 8.0 + 30.0 * ease_out(t), 2.0, STRAW.fade((1.0 - t) * 0.9));
            }
            c.dot(center, 6.0, STRAW);
        }
    }
    let y = r.bottom() - 60.0;
    if button(c, ui, id("cancel"), rect(r.right() - 28.0 - 110.0, y, 110.0, 38.0), "Cancel", Look::Plain) {
        match &mut app.editing {
            Some(editing) if assigned => editing.session = None,
            editing => *editing = None,
        }
    }
}

fn tune(c: &mut Canvas, ui: &mut Ui, app: &mut App, card: &dyn Fn(f32) -> Rect, rule: Rule) {
    let control = rule.target;
    let is_axis = rule.source_kind == InputKind::Axis;
    let shapes = is_axis && control.is_pedal();
    let r = card(if shapes {
        424.0
    } else if is_axis {
        300.0
    } else {
        200.0
    });
    sheet(c, r, &control_name(control, rule.target_index));
    let inside = rect(r.x + 28.0, r.y, r.w - 56.0, r.h);
    let source = format!("{} of {}", describe(&rule), rule.source_device_name);
    let mut letters = source.chars();
    let source: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
    c.text(&source, rect(inside.x, r.y + 57.0, inside.w, 22.0), BODY, DIM, Align::Left);
    let mut new = rule.transform.clone();
    let raw = app.raw(&rule).unwrap_or(0.0);

    if is_axis {
        let y = r.y + 96.0;
        let value = rule.transform.apply(raw);
        if shapes {
            let plot = rect(inside.x, y, 132.0, 132.0);
            curve(c, &rule, raw, plot);
            let column = rect(plot.right() + 28.0, y, inside.w - plot.w - 28.0, 0.0);
            let line = |c: &mut Canvas, y: f32, name: &str, value: &str| {
                c.text(name, rect(column.x, y, column.w, 20.0), BODY, BRIGHT, Align::Left);
                c.text(value, rect(column.x, y, column.w, 20.0), VALUE, BRIGHT, Align::Right);
            };
            line(c, y, "Dead zone", &format!("{:.0}%", new.deadzone * 100.0));
            let range = Range { low: 0.0, high: 0.30, step: 0.01 };
            if let Some(v) =
                slider(c, ui, id("dead"), rect(column.x, y + 20.0, column.w, 28.0), new.deadzone, range, STRAW)
            {
                new.deadzone = v;
            }
            line(c, y + 70.0, "Softer at the start", &format!("{:.1}", new.curve));
            let range = Range { low: 0.5, high: 3.0, step: 0.1 };
            if let Some(v) =
                slider(c, ui, id("curve"), rect(column.x, y + 90.0, column.w, 28.0), new.curve, range, STRAW)
            {
                new.curve = v;
            }
        } else {
            let track = rect(inside.x, y + 8.0, inside.w, 12.0);
            c.fill(track, 6.0, RAISED);
            let middle = track.x + track.w / 2.0;
            let length = value.clamp(-1.0, 1.0) as f32 * track.w / 2.0;
            c.fill(rect(middle.min(middle + length), track.y, length.abs(), track.h), 3.0, STRAW);
            c.fill(rect(middle - 1.0, track.y - 4.0, 2.0, track.h + 8.0), 1.0, DIM);
        }
        let y = if shapes { y + 154.0 } else { y + 44.0 };
        let text =
            if shapes { "Only if it is pressed when you let go." } else { "Only if left and right are swapped." };
        if option(c, ui, id("flip"), rect(inside.x, y, inside.w, 44.0), "Reverse", text, new.inverted) {
            new.inverted = !new.inverted;
        }
    }
    if new != rule.transform {
        app.edit(|config| replace(&mut config.mappings, Rule { transform: new, ..rule.clone() }));
    }

    let y = r.bottom() - 60.0;
    if button(c, ui, id("again"), rect(inside.x, y, 124.0, 38.0), "Assign again", Look::Plain) {
        app.listen();
    }
    if button(c, ui, id("clear"), rect(inside.x + 134.0, y, 96.0, 38.0), "Remove", Look::Quiet) {
        app.unassign();
        return;
    }
    if button(c, ui, id("done"), rect(inside.right() - 110.0, y, 110.0, 38.0), "Done", Look::Main) {
        app.editing = None;
    }
}

/// How far the pedal is pressed (to the right) and what the game gets (upwards).
fn curve(c: &mut Canvas, rule: &Rule, raw: f64, r: Rect) {
    c.fill(r, 10.0, ASPHALT);
    let r = r.inset(12.0, 12.0);
    let shape = &rule.transform;
    let (low, high) = (shape.raw_min.unwrap_or(-1.0), shape.raw_max.unwrap_or(1.0));
    let at = |t: f64| {
        let out = shape.apply_unit(low + (high - low) * t);
        (r.x + r.w * t as f32, r.bottom() - r.h * out as f32)
    };
    c.line((r.x, r.bottom()), (r.right(), r.y), 1.0, RAISED);
    let mut steps = vec![Step::Move(at(0.0).0, at(0.0).1)];
    steps.extend((1..=40).map(|i| at(f64::from(i) / 40.0)).map(|(x, y)| Step::Line(x, y)));
    if let Some(line) = c.shape(&steps) {
        c.stroke(&line, 2.4, TITANIUM);
    }
    let pressed = ((raw - low) / (high - low).abs().max(0.01).copysign(high - low)).clamp(0.0, 1.0);
    c.dot(at(pressed), 6.0, STRAW);
}

fn closing(c: &mut Canvas, ui: &mut Ui, app: &mut App, r: Rect) {
    sheet(c, r, "Stop driving?");
    let text = "The bridge is running. Closing this window takes the wheel away from your game.";
    c.paragraph(text, rect(r.x + 28.0, r.y + 60.0, r.w - 56.0, 0.0), BODY, TITANIUM, Align::Left);
    let y = r.bottom() - 60.0;
    if button(c, ui, id("stay"), rect(r.right() - 28.0 - 126.0, y, 126.0, 38.0), "Keep it open", Look::Main) {
        app.closing = false;
    }
    if button(c, ui, id("leave"), rect(r.right() - 28.0 - 266.0, y, 130.0, 38.0), "Stop and close", Look::Plain)
        || app.live.status == Status::Idle
    {
        super::close_now();
    }
}
