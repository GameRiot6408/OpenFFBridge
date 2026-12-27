//! What is always there: the row of pages on top, and starting, force and the emergency stop below.

use super::canvas::{Align, Canvas, Rect, Step, rect};
use super::kit::{Icon, Look, Ui, button, focus_ring, icon, id, nth};
use super::motion::{ease_out, progress};
use super::theme::*;
use crate::app::{App, Page, Tone};
use crate::engine::Status;

pub const TOP: f32 = 48.0;
pub const BOTTOM: f32 = 84.0;
/// Minimise, maximise and close.
pub const CAPTION: f32 = 46.0;

/// What the buttons in the title bar look like right now. Windows itself handles their clicks, so
/// that Snap and everything else works as usual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hot {
    #[default]
    None,
    Minimize,
    Maximize,
    Close,
}

pub fn caption_button(width: f32, at: (f32, f32)) -> Hot {
    if at.1 >= TOP {
        return Hot::None;
    }
    match ((width - at.0) / CAPTION).floor() as i32 {
        0 => Hot::Close,
        1 => Hot::Maximize,
        2 => Hot::Minimize,
        _ => Hot::None,
    }
}

/// Where the tabs end. Everything right of them moves the window.
pub fn tabs_end(c: &mut Canvas) -> f32 {
    Page::ALL.iter().fold(LEFT_OF_TABS, |x, (_, label)| x + c.width(label, STRONG) + 30.0)
}

const LEFT_OF_TABS: f32 = 176.0;

pub fn top(c: &mut Canvas, ui: &mut Ui, app: &mut App, window: Rect, hot: Hot, maximized: bool, active: bool) {
    let show = c.alpha;
    let on = ui.spring(id("logo"), 0, f32::from(app.live.status == Status::Running), 120.0);
    let logo = (27.0, TOP / 2.0);
    c.ring(logo, 8.5, 2.6, DIM.mix(STRAW, on));
    c.line((logo.0 - 7.5, logo.1), (logo.0 + 7.5, logo.1), 2.2, DIM.mix(STRAW, on));
    c.line(logo, (logo.0, logo.1 + 7.5), 2.2, DIM.mix(STRAW, on));
    let name = if active { TITANIUM } else { DIM };
    c.text(
        "OpenFFBridge",
        rect(46.0, 0.0, 120.0, TOP),
        super::canvas::font(super::canvas::Face::SignBold, 15.5),
        name,
        Align::Left,
    );

    let mut x = LEFT_OF_TABS;
    for (i, (page, label)) in Page::ALL.into_iter().enumerate() {
        let width = c.width(label, STRONG) + 30.0;
        let r = rect(x, 0.0, width, TOP);
        let t = ui.touch(nth("tab", i), r);
        let here = app.page == page;
        let color = if here { BRIGHT } else { DIM.mix(TITANIUM, t.hover) };
        c.text(label, r, STRONG, color, Align::Center);
        focus_ring(c, &t, r.inset(4.0, 9.0), 6.0);
        if here {
            let left = ui.spring(id("tab line"), 0, x + 15.0, 520.0);
            let wide = ui.spring(id("tab line"), 1, width - 30.0, 520.0);
            c.fill(rect(left, TOP - 7.0, wide, 3.0), 1.5, STRAW);
        }
        if t.clicked {
            app.page = page;
        }
        x += width;
    }

    c.alpha = 1.0;
    let sign = [Icon::Close, if maximized { Icon::Restore } else { Icon::Maximize }, Icon::Minimize];
    for (i, (what, sign)) in [Hot::Close, Hot::Maximize, Hot::Minimize].into_iter().zip(sign).enumerate() {
        let r = rect(window.w - CAPTION * (i + 1) as f32, 0.0, CAPTION, 34.0);
        let lit = ui.spring(nth("caption", i), 0, f32::from(hot == what), 900.0);
        c.fill(r, 0.0, if what == Hot::Close { RED.fade(lit) } else { RAISED.fade(lit) });
        icon(c, sign, (r.x + r.w / 2.0, r.y + r.h / 2.0), 9.5, TITANIUM.mix(BRIGHT, lit));
    }
    c.alpha = show;
}

pub fn bottom(c: &mut Canvas, ui: &mut Ui, app: &mut App, window: Rect) {
    let r = rect(0.0, window.h - BOTTOM, window.w, BOTTOM);
    c.fill(r, 0.0, CARBON);
    c.line((0.0, r.y), (window.w, r.y), 1.0, RAISED);
    let edge = ((window.w - 1440.0) / 2.0).max(0.0) + 48.0;
    let row = rect(edge, r.y + 18.0, window.w - 2.0 * edge, 48.0);

    let main = rect(row.x, row.y, 178.0, row.h);
    match app.live.status {
        Status::Idle => {
            if button(c, ui, id("start"), main, "Start bridge", Look::Main) {
                app.start();
            }
        }
        Status::Running => {
            if button(c, ui, id("start"), main, "Stop bridge", Look::Plain) {
                app.engine.stop();
            }
        }
        status => {
            c.fill(main, 9.0, RAISED);
            busy(c, ui, main);
            let word = if status == Status::Stopping { "Stopping" } else { "Starting" };
            c.text(word, main, super::canvas::font(super::canvas::Face::TextBold, 15.5), TITANIUM, Align::Center);
        }
    }

    let stop = rect(row.right() - 196.0, row.y, 196.0, row.h);
    let stopped = app.live.stopped.clone();
    if stopped.is_some() {
        if button(c, ui, id("resume"), stop, "Turn force back on", Look::Main) {
            app.engine.resume();
        }
    } else {
        if button(c, ui, id("emergency"), stop, "Stop the force", Look::Stop) {
            app.engine.emergency_stop("You pressed the button.");
        }
        let hover = ui.spring(id("emergency"), 0, f32::from(stop.has(ui.mouse)), 700.0);
        ui.tip(id("emergency"), hover, stop, "Ctrl + Shift + F12 does the same from inside any game.");
    }

    let middle = rect(main.right() + 40.0, row.y, stop.x - main.right() - 80.0, row.h);
    match &stopped {
        Some(reason) => {
            c.text("The force is off", rect(middle.x, middle.y + 2.0, middle.w, 22.0), STRONG, BRIGHT, Align::Left);
            c.text(reason, rect(middle.x, middle.y + 24.0, middle.w, 20.0), SMALL, DIM, Align::Left);
        }
        None => meter(c, ui, app, middle),
    }
}

/// The force on the wheel, from the middle to the side it pulls to.
fn meter(c: &mut Canvas, ui: &mut Ui, app: &App, r: Rect) {
    let settings = &app.config.force_feedback;
    let on = app.live.status == Status::Running && settings.enabled;
    let show = ui.spring(id("meter"), 0, f32::from(on), 200.0);
    let force = if on { app.live.force as f32 } else { 0.0 };
    let force = ui.spring(id("meter"), 1, force, 5000.0).clamp(-1.0, 1.0);

    let label = if !settings.enabled {
        "Force feedback is switched off"
    } else if on && !app.live.force_ready {
        "Waiting for your wheel"
    } else {
        "Force on your wheel"
    };
    c.text(label, rect(r.x, r.y, r.w * 0.6, 22.0), SMALL, DIM, Align::Left);
    let max = settings.max_nm();
    let words = rect(r.x + r.w * 0.4, r.y - 1.0, r.w * 0.6, 24.0);
    let now = f64::from(force.abs()) * max;
    let text = if on { format!("{now:.1} of {max:.1} Nm") } else { format!("up to {max:.1} Nm") };
    c.text(&text, words, VALUE, DIM.mix(BRIGHT, show), Align::Right);

    let track = rect(r.x, r.y + 30.0, r.w, 9.0);
    c.fill(track, 4.5, RAISED);
    let middle = track.x + track.w / 2.0;
    let half = track.w / 2.0;
    let end = middle + force * half;
    let (left, right, y) = (middle.min(end), middle.max(end), track.y);
    let steps = [
        Step::Move(left, y),
        Step::Line(right, y),
        Step::Line(right, y + track.h),
        Step::Line(left, y + track.h),
        Step::Close,
    ];
    if right - left > 0.5
        && let Some(filled) = c.shape(&steps)
    {
        let colors = [0.0, 0.25, 0.5, 0.75, 1.0].map(|heat| temper(heat).fade(show));
        c.blend(&filled, (middle, y), (middle + half.copysign(force), y), &colors, CARBON);
    }
    c.fill(rect(middle - 1.0, track.y - 3.0, 2.0, track.h + 6.0), 1.0, DIM);
}

/// Light that wanders through a button while something is being done.
fn busy(c: &mut Canvas, ui: &mut Ui, r: Rect) {
    if ui.still {
        return;
    }
    ui.moving = true;
    let run = ((ui.now * 0.8) % 1.0) as f32;
    let width = r.w * 0.4;
    let x = r.x - width + run * (r.w + width);
    c.clipped(r, |c| c.fill(rect(x, r.bottom() - 3.0, width, 3.0), 1.5, STRAW));
}

/// One thing the user should know now, above the bottom bar.
pub fn message(c: &mut Canvas, ui: &mut Ui, app: &mut App, window: Rect) {
    let Some(message) = app.message.clone() else { return };
    let come = if ui.still { 1.0 } else { ease_out(progress(ui.now, message.since, 0.28)) };
    ui.moving |= come < 1.0;
    let width = (window.w - 96.0).min(720.0);
    let words = width - 78.0;
    let height = c.height(&message.text, words, BODY) + 26.0;
    let r = rect((window.w - width) / 2.0, window.h - BOTTOM - height - 14.0 + 16.0 * (1.0 - come), width, height);
    c.alpha = come;
    c.shadow(r, 11.0, 18.0);
    c.fill(r, 11.0, LINE);
    let color = if message.tone == Tone::Good { GREEN } else { STRAW };
    c.dot((r.x + 20.0, r.y + 23.5), 4.5, color);
    c.paragraph(&message.text, rect(r.x + 36.0, r.y + 13.0, words, 0.0), BODY, BRIGHT, Align::Left);
    let close = rect(r.right() - 38.0, r.y + 9.0, 28.0, 28.0);
    let t = ui.touch(id("close message"), close);
    c.fill(close, 7.0, RAISED.fade(t.hover));
    icon(c, Icon::Close, close.center(), 8.5, DIM.mix(BRIGHT, t.hover));
    focus_ring(c, &t, close, 7.0);
    c.alpha = 1.0;
    let is_old = message.tone == Tone::Good && ui.now > message.since + 9.0;
    if message.tone == Tone::Good {
        ui.again_at = Some(ui.again_at.unwrap_or(f64::MAX).min(message.since + 9.1));
    }
    if t.clicked || is_old {
        app.message = None;
    }
}
