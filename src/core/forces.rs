//! From the game's force feedback reports to what the real wheel should do next.
//!
//! Reports are decoded the moment they arrive and land in an [`Outbox`], where a newer value for
//! the same effect replaces an older one. A separate thread empties the outbox to the wheel as
//! fast as USB allows. So the game never waits for the wheel, and the wheel never works through
//! a queue of forces that are already out of date.

use super::config::{ForceEngine, ForceSettings};
use super::mixer::{self, LIFELINE_MS, RENEW_EVERY, Scaled};
use super::pid::{Change, Decoder, Effect, Kind, Motion, SLOTS};
use super::safety::{Guard, Slew, Verdict};

/// Force fades in over this time after a start, a stop, or a reconnect.
pub const FADE_IN: f64 = 1.5;
/// Limited springs and dampers follow the recent peak of the game's force, not every wiggle, so
/// they neither flutter nor get sent hundreds of times a second.
const HELD_DECAY: f64 = 1.5;
/// A game that gives no sign of life for this long has hung or crashed, and must not leave the
/// wheel pulling to one side. Springs, dampers and vibrations do not pull, so they stay.
const SILENT_AFTER: f64 = 1.5;
const SILENT_FADE: f64 = 1.0;
/// A parked car can pull on the wheel without the game sending anything new. That is fine as long
/// as the game is there, but not for ever.
const LONGEST_HOLD: f64 = 30.0;
/// Two passes this far apart mean that the PC was frozen or asleep.
const FROZEN: f64 = 1.0;

/// What the wheel still has to be told.
#[derive(Clone, Debug, PartialEq)]
pub struct Outbox {
    pub stop_all: bool,
    pub removed: u64,
    effects: [Option<Scaled>; SLOTS],
    /// The single summed force of [`ForceEngine::Reducer`], -1..+1 of the real wheel.
    pub constant: Option<f64>,
}

impl Default for Outbox {
    fn default() -> Self {
        Self { stop_all: false, removed: 0, effects: [None; SLOTS], constant: None }
    }
}

impl Outbox {
    pub fn is_empty(&self) -> bool {
        !self.stop_all && self.removed == 0 && self.constant.is_none() && self.effects.iter().all(Option::is_none)
    }
}

/// One round of commands, in the order they have to be sent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Batch {
    pub stop_all: bool,
    pub removed: Vec<u8>,
    /// Weaker first, so the total never overshoots in between.
    pub effects: Vec<(u8, Scaled)>,
    pub constant: Option<f64>,
}

/// Something the user should hear about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Calmed,
    Stopped,
}

#[derive(Debug)]
pub struct Forces {
    settings: ForceSettings,
    decoder: Decoder,
    guard: Guard,
    slew: Slew,
    outbox: Outbox,
    wheel_ready: bool,
    stopped: bool,
    fade_from: f64,
    last_tick: Option<f64>,
    /// Counts the renewals of steady pulls.
    renewals: u32,
    renewed: f64,
    last_report: f64,
    last_sign: f64,
    /// 1 while the game is there, falling to 0 once it is gone.
    presence: f64,
    last_mix: f64,
    held_direct: f64,
    /// Strength each [`Group`] was last sent with.
    scales: [f64; 3],
    /// Peak of what each effect was last sent with.
    sent: [f64; SLOTS],
    shown: f64,
    reports: u64,
}

impl Forces {
    pub fn new(settings: ForceSettings, now: f64) -> Self {
        Self {
            settings,
            decoder: Decoder::default(),
            guard: Guard::default(),
            slew: Slew::default(),
            outbox: Outbox::default(),
            wheel_ready: false,
            stopped: false,
            fade_from: now,
            last_tick: None,
            renewals: 0,
            renewed: now,
            last_report: now,
            last_sign: now,
            presence: 1.0,
            last_mix: now,
            held_direct: 0.0,
            scales: [0.0; 3],
            sent: [0.0; SLOTS],
            shown: 0.0,
            reports: 0,
        }
    }

    pub fn decoder(&self) -> &Decoder {
        &self.decoder
    }

    /// The force on the wheel right now, -1..+1 of what the wheel can do.
    pub fn shown(&self) -> f64 {
        self.shown
    }

    pub fn reports(&self) -> u64 {
        self.reports
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub fn has_work(&self) -> bool {
        !self.outbox.is_empty()
    }

    pub fn configure(&mut self, settings: ForceSettings, now: f64) {
        let restart = settings.engine_mode != self.settings.engine_mode || settings.enabled != self.settings.enabled;
        self.settings = settings;
        if restart {
            self.fade_in(now);
        } else {
            self.mix(now, None, true);
        }
    }

    /// Takes one force feedback report from the game.
    pub fn report(&mut self, id: u8, data: &[u8], now: f64) {
        self.reports += 1;
        (self.last_report, self.last_sign) = (now, now);
        match self.decoder.report(id, data, now) {
            Change::Nothing => {}
            Change::Effect(slot) => self.mix(now, Some(slot), false),
            Change::Solo(slot) => {
                self.halt();
                self.mix(now, Some(slot), true);
            }
            Change::Removed(slot) => {
                self.outbox.effects[usize::from(slot)] = None;
                self.outbox.removed |= 1 << slot;
                self.sent[usize::from(slot)] = 0.0;
            }
            Change::StoppedAll => self.halt(),
            Change::Resumed | Change::Gain => self.mix(now, None, true),
        }
    }

    /// Runs once per control loop pass, whether or not the game sent anything.
    pub fn tick(&mut self, now: f64, motion: Motion) -> Option<Event> {
        let sum = self.decoder.sum(&self.settings, now, motion);
        let step = now - self.last_tick.replace(now).unwrap_or(now);
        let there = if now - self.last_sign < SILENT_AFTER { 1.0 } else { 0.0 };
        self.presence += (there - self.presence).clamp(-step / SILENT_FADE, step / FADE_IN);
        if !self.live() {
            self.shown = 0.0;
            return None;
        }
        if step > FROZEN {
            // The wheel may have let go by itself, and must not be pulled back with a jerk.
            self.fade_in(now);
        }

        match self.guard.feed(sum.swing, &self.settings, now) {
            Verdict::Fine => {}
            Verdict::Calm => {
                self.fade_in(now);
                return Some(Event::Calmed);
            }
            Verdict::Stop => {
                self.stop();
                return Some(Event::Stopped);
            }
        }

        let force = (sum.total - sum.pull * (1.0 - self.presence)) * self.level(now);
        match self.settings.engine_mode {
            ForceEngine::Native => {
                self.mix(now, None, false);
                self.renew(now);
                self.shown = force;
            }
            ForceEngine::Reducer => {
                let wanted = if self.settings.invert_direction { -force } else { force };
                let per_second = self.settings.slew_rate_per_second * self.settings.max_scale().max(0.05);
                self.shown = self.slew.follow(wanted, per_second, now);
                self.outbox.constant = Some(self.shown);
            }
        }
        None
    }

    /// How long the game has not sent anything.
    pub fn quiet(&self, now: f64) -> f64 {
        now - self.last_report
    }

    /// The game is quiet, but it is still running and answers.
    pub fn still_there(&mut self, now: f64) {
        if self.quiet(now) < LONGEST_HOLD {
            self.last_sign = now;
        }
    }

    /// Emergency stop. Nothing reaches the wheel again until [`Forces::resume`].
    pub fn stop(&mut self) {
        self.stopped = true;
        self.shown = 0.0;
        self.halt();
    }

    pub fn resume(&mut self, now: f64) {
        self.stopped = false;
        self.guard.reset();
        self.fade_in(now);
    }

    /// The real wheel was opened or lost.
    pub fn set_wheel_ready(&mut self, ready: bool, now: f64) {
        self.wheel_ready = ready;
        if ready {
            self.fade_in(now);
        } else {
            self.shown = 0.0;
            self.sent = [0.0; SLOTS];
        }
    }

    /// Hands over what the wheel still has to be told.
    pub fn take(&mut self) -> Batch {
        let outbox = std::mem::take(&mut self.outbox);
        let mut effects: Vec<(f64, u8, Scaled)> = Vec::new();
        for (slot, scaled) in outbox.effects.into_iter().enumerate() {
            if let Some(scaled) = scaled {
                let peak = scaled.peak();
                effects.push((peak - self.sent[slot], slot as u8, scaled));
                self.sent[slot] = peak;
            }
        }
        effects.sort_by(|a, b| a.0.total_cmp(&b.0));
        Batch {
            stop_all: outbox.stop_all,
            removed: (0..64).filter(|slot| outbox.removed >> slot & 1 == 1).collect(),
            effects: effects.into_iter().map(|(_, slot, scaled)| (slot, scaled)).collect(),
            constant: outbox.constant,
        }
    }

    fn live(&self) -> bool {
        self.wheel_ready && self.settings.enabled && !self.stopped && self.decoder.motors_on() && !self.decoder.paused()
    }

    /// Everything off, at once. Whatever was still waiting to be sent is dropped.
    fn halt(&mut self) {
        let removed = self.outbox.removed;
        self.outbox = Outbox { stop_all: true, removed, ..Default::default() };
        self.sent = [0.0; SLOTS];
    }

    /// Lets go, then brings back what the game still wants, starting from nothing.
    fn fade_in(&mut self, now: f64) {
        self.fade_from = now;
        self.slew.reset(now);
        self.decoder.drop_finite();
        self.halt();
        self.mix(now, None, true);
    }

    /// Strength of the force right now, relative to the wheel.
    fn level(&self, now: f64) -> f64 {
        let fade = ((now - self.fade_from) / FADE_IN).clamp(0.0, 1.0);
        self.settings.max_scale() * fade
    }

    /// Works out every effect's strength and queues the ones that changed.
    fn mix(&mut self, now: f64, changed: Option<u8>, all: bool) {
        if self.settings.engine_mode != ForceEngine::Native || !self.live() {
            return;
        }
        let gain = self.decoder.device_gain();
        let level = self.level(now);

        let (mut direct, mut condition) = (0.0, 0.0);
        for (_, e) in self.decoder.effects().filter(|(_, e)| e.running) {
            let peak = mixer::demand(e, gain, &self.settings);
            if e.kind.is_condition() { condition += peak } else { direct += peak }
        }
        let decayed = self.held_direct - (now - self.last_mix) / HELD_DECAY;
        self.held_direct = f64::max(direct.min(1.0), decayed);
        self.last_mix = now;

        // At full strength the wheel's own limit is the budget, and nothing is touched.
        let (direct_share, condition_share) = if self.settings.max_scale() > 0.999 {
            (1.0, 1.0)
        } else {
            mixer::share(direct, ((self.held_direct * 16.0).ceil() / 16.0).min(1.0), condition)
        };
        let wanted = [level * direct_share * self.presence, level * direct_share, level * condition_share];
        let mut resend = [all; 3];
        for ((current, wanted), resend) in self.scales.iter_mut().zip(wanted).zip(&mut resend) {
            *resend |= moved(*current, wanted);
            if *resend {
                *current = wanted;
            }
        }

        for (slot, e) in self.decoder.effects() {
            if changed == Some(slot) || (e.running && resend[Group::of(e.kind) as usize]) {
                self.outbox.effects[usize::from(slot)] = Some(self.order(e));
            }
        }
    }

    /// What the wheel is told about one effect.
    fn order(&self, e: &Effect) -> Scaled {
        let scale = self.scales[Group::of(e.kind) as usize];
        let mut order = mixer::scale(e, self.decoder.device_gain(), &self.settings, scale);
        if mixer::needs_lifeline(e) {
            (order.duration_ms, order.loops) = (LIFELINE_MS, 1);
            order.play = order.play.wrapping_add(self.renewals);
        }
        order
    }

    /// Plays steady pulls again before their time on the wheel is over.
    fn renew(&mut self, now: f64) {
        if now - self.renewed < RENEW_EVERY {
            return;
        }
        self.renewed = now;
        self.renewals = self.renewals.wrapping_add(1);
        for (slot, e) in self.decoder.effects().filter(|(_, e)| e.running && mixer::needs_lifeline(e)) {
            self.outbox.effects[usize::from(slot)] = Some(self.order(e));
        }
    }
}

/// Effects that are scaled together.
enum Group {
    Pull,
    Wave,
    Condition,
}

impl Group {
    fn of(kind: Kind) -> Self {
        if kind.is_condition() {
            Group::Condition
        } else if kind.is_pull() {
            Group::Pull
        } else {
            Group::Wave
        }
    }
}

/// Always follow a decrease. Tiny increases are not worth a USB transfer.
fn moved(current: f64, wanted: f64) -> bool {
    wanted < current - 1e-6 || wanted > current + 0.002 || (wanted > current && wanted > 0.9995)
}

#[cfg(test)]
mod tests {
    use super::super::pid::tests::{condition_report, constant, set_effect};
    use super::super::pid::{DEVICE_CONTROL, OPERATION, SET_CONDITION, SET_CONSTANT, SET_EFFECT};
    use super::*;

    const WARM: f64 = 10.0;

    fn ready(settings: ForceSettings) -> Forces {
        let mut f = Forces::new(settings, 0.0);
        f.set_wheel_ready(true, 0.0);
        f.take();
        f
    }

    fn untouched() -> ForceSettings {
        ForceSettings {
            physical_wheel_peak_nm: 12.0,
            hard_torque_limit_nm: 12.0,
            high_torque_unlocked: true,
            ..Default::default()
        }
    }

    fn play(f: &mut Forces, slot: u8, kind: Kind, params: (u8, Vec<u8>), now: f64) {
        f.report(SET_EFFECT, &set_effect(slot, kind, 0xFFFF, 255, 9000), now);
        f.report(params.0, &params.1, now);
        f.report(OPERATION, &[slot, 1, 1], now);
    }

    fn sent(batch: &Batch, slot: u8) -> Scaled {
        batch.effects.iter().find(|(s, _)| *s == slot).expect("sent").1
    }

    /// Lets time go by, the way the running bridge does.
    fn pass(f: &mut Forces, from: f64, to: f64) {
        for i in 0..=((to - from) * 100.0) as u32 {
            f.tick(from + f64::from(i) / 100.0, Motion::default());
        }
    }

    #[test]
    fn full_strength_passes_every_effect_through_unchanged() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 9_876)), WARM);
        play(&mut f, 2, Kind::Damper, (SET_CONDITION, condition_report(2, 10_000, 10_000)), WARM);
        let batch = f.take();
        assert_eq!(sent(&batch, 1).magnitude, 9_876);
        assert_eq!(sent(&batch, 2).condition.positive_saturation, 10_000);
    }

    #[test]
    fn a_limit_holds_for_all_effects_together() {
        let limited = ForceSettings { physical_wheel_peak_nm: 30.0, hard_torque_limit_nm: 6.0, ..Default::default() };
        let mut f = ready(limited);
        for slot in 1..=3 {
            play(&mut f, slot, Kind::Constant, (SET_CONSTANT, constant(slot, 10_000)), WARM);
        }
        play(&mut f, 4, Kind::Damper, (SET_CONDITION, condition_report(4, 10_000, 10_000)), WARM);
        let total: f64 = f.take().effects.iter().map(|(_, e)| e.peak()).sum();
        assert!(total <= 0.2 + 1e-9, "{total} is above a fifth");
        assert!(total > 0.19, "{total} wastes the limit");
    }

    #[test]
    fn only_the_newest_force_is_sent() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 100)), WARM);
        for m in 1..=50 {
            f.report(SET_CONSTANT, &constant(1, m * 100), WARM);
        }
        let batch = f.take();
        assert_eq!(batch.effects.len(), 1);
        assert_eq!(batch.effects[0].1.magnitude, 5_000);
        assert!(f.take().effects.is_empty(), "nothing is sent twice");
    }

    #[test]
    fn weaker_effects_go_out_first() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 9_000)), WARM);
        play(&mut f, 2, Kind::Constant, (SET_CONSTANT, constant(2, 0)), WARM);
        f.take();
        f.report(SET_CONSTANT, &constant(2, 9_000), WARM);
        f.report(SET_CONSTANT, &constant(1, 0), WARM);
        let order: Vec<u8> = f.take().effects.iter().map(|(s, _)| *s).collect();
        assert_eq!(order, [1, 2]);
    }

    #[test]
    fn a_stop_drops_what_was_waiting_and_nothing_gets_past_it() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 9_000)), WARM);
        f.stop();
        f.report(SET_CONSTANT, &constant(1, 8_000), WARM);
        f.tick(WARM + 0.1, Motion::default());
        let batch = f.take();
        assert!(batch.stop_all && batch.effects.is_empty());
        assert_eq!(f.shown(), 0.0);
    }

    #[test]
    fn after_a_stop_the_force_fades_back_in() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 10_000)), WARM);
        f.stop();
        f.resume(20.0);
        let start = f.take();
        assert!(start.stop_all);
        assert_eq!(sent(&start, 1).magnitude, 0);
        f.report(SET_CONSTANT, &constant(1, 10_000), 20.75);
        assert_eq!(sent(&f.take(), 1).magnitude, 5_000);
        f.report(SET_CONSTANT, &constant(1, 10_000), 22.0);
        f.tick(22.0, Motion::default());
        assert_eq!(sent(&f.take(), 1).magnitude, 10_000);
    }

    #[test]
    fn a_game_that_went_silent_lets_go_of_the_wheel() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 10_000)), WARM);
        play(&mut f, 2, Kind::Spring, (SET_CONDITION, condition_report(2, 10_000, 10_000)), WARM);
        f.take();
        pass(&mut f, WARM, WARM + 1.4);
        assert_eq!(f.shown(), 1.0);
        pass(&mut f, WARM + 1.4, WARM + 3.0);
        assert_eq!(f.shown(), 0.0);
        let batch = f.take();
        assert_eq!(sent(&batch, 1).magnitude, 0);
        assert_eq!(batch.effects.len(), 1, "the spring was not touched");

        f.report(SET_CONSTANT, &constant(1, 10_000), WARM + 3.1);
        assert!(sent(&f.take(), 1).magnitude < 1_000, "it does not come back with a jerk");
        for i in 0..200 {
            let now = WARM + 3.1 + f64::from(i) / 100.0;
            f.report(SET_CONSTANT, &constant(1, 10_000), now);
            f.tick(now, Motion::default());
        }
        assert_eq!(sent(&f.take(), 1).magnitude, 10_000);
    }

    #[test]
    fn a_parked_car_goes_on_pulling_while_the_game_is_there() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 5_000)), WARM);
        for i in 0..200 {
            let now = WARM + f64::from(i) / 10.0;
            f.still_there(now);
            f.tick(now, Motion::default());
            assert_eq!(f.shown(), 0.5, "after {i} looks");
        }
        for i in 200..400 {
            let now = WARM + f64::from(i) / 10.0;
            f.still_there(now);
            f.tick(now, Motion::default());
        }
        assert_eq!(f.shown(), 0.0, "but not for ever");
    }

    #[test]
    fn a_steady_pull_ends_by_itself_unless_it_is_renewed() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 4_000)), WARM);
        play(&mut f, 2, Kind::Damper, (SET_CONDITION, condition_report(2, 10_000, 10_000)), WARM);
        let first = f.take();
        assert_eq!((sent(&first, 1).duration_ms, sent(&first, 1).loops), (LIFELINE_MS, 1));
        assert_eq!(sent(&first, 2).duration_ms, 0, "a damper cannot pull, so it may stay");
        f.tick(WARM, Motion::default());
        f.take();
        pass(&mut f, WARM, WARM + 0.9);
        assert!(f.take().effects.is_empty(), "too early");
        pass(&mut f, WARM + 0.9, WARM + 1.1);
        let renewed = f.take();
        assert_eq!(renewed.effects.len(), 1);
        assert_eq!(sent(&renewed, 1), Scaled { play: sent(&renewed, 1).play, ..sent(&first, 1) });
        assert_ne!(sent(&renewed, 1).play, sent(&first, 1).play);
    }

    #[test]
    fn a_bump_keeps_its_own_length() {
        let mut f = ready(untouched());
        f.report(SET_EFFECT, &set_effect(1, Kind::Constant, 300, 255, 9000), WARM);
        f.report(SET_CONSTANT, &constant(1, 4_000), WARM);
        f.report(OPERATION, &[1, 1, 2], WARM);
        let bump = sent(&f.take(), 1);
        assert_eq!((bump.duration_ms, bump.loops), (300, 2));
    }

    #[test]
    fn the_same_force_again_is_passed_on_again() {
        // Some wheels smooth the force between two updates, so they have to see each one.
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 4_000)), WARM);
        let first = sent(&f.take(), 1);
        f.report(SET_CONSTANT, &constant(1, 4_000), WARM + 0.01);
        let second = sent(&f.take(), 1);
        assert_eq!(second, Scaled { updates: first.updates + 1, ..first });
    }

    #[test]
    fn after_a_frozen_moment_the_force_fades_in() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 10_000)), WARM);
        pass(&mut f, WARM, WARM + 0.5);
        f.report(SET_CONSTANT, &constant(1, 10_000), WARM + 9.0);
        f.take();
        f.tick(WARM + 9.0, Motion::default());
        let batch = f.take();
        assert!(batch.stop_all);
        assert_eq!(sent(&batch, 1).magnitude, 0);
    }

    #[test]
    fn pausing_the_game_does_not_weaken_the_wheel_afterwards() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 7_000)), WARM);
        f.report(DEVICE_CONTROL, &[5], WARM + 1.0);
        assert!(f.take().stop_all);
        f.report(DEVICE_CONTROL, &[6], WARM + 2.0);
        assert_eq!(sent(&f.take(), 1).magnitude, 7_000);
    }

    #[test]
    fn violent_shaking_fades_out_by_itself() {
        let mut f = ready(untouched());
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 0)), WARM);
        let mut events = Vec::new();
        for i in 0..1_000 {
            let now = WARM + f64::from(i) / 1000.0;
            let side = if i / 50 % 2 == 0 { 9_500 } else { -9_500 };
            f.report(SET_CONSTANT, &constant(1, side), now);
            events.extend(f.tick(now, Motion::default()));
        }
        assert_eq!(events[0], Event::Calmed);
        assert!(events.contains(&Event::Stopped));
        assert!(f.is_stopped());
    }

    #[test]
    fn the_pc_engine_sends_one_force() {
        let mut f =
            ready(ForceSettings { engine_mode: ForceEngine::Reducer, slew_rate_per_second: 200.0, ..untouched() });
        play(&mut f, 1, Kind::Constant, (SET_CONSTANT, constant(1, 5_000)), WARM);
        play(&mut f, 2, Kind::Constant, (SET_CONSTANT, constant(2, -2_000)), WARM);
        f.tick(WARM, Motion::default());
        let batch = f.take();
        assert!(batch.effects.is_empty());
        assert!((batch.constant.unwrap() - 0.3).abs() < 1e-9);
    }
}
