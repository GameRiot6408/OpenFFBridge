//! Decodes the USB force feedback reports (HID PID 1.0) a game sends to the virtual wheel.
//! The layouts match the descriptor in [`super::wheel`].

use super::config::ForceSettings;

/// Vibrations slower than this really move a wheel.
const SWING_MS: u32 = 60;

/// Effect numbers the driver hands out are 1..=32.
pub const SLOTS: usize = 33;

/// Everything in a report that is a force is a whole number from 0 to this.
pub const FULL: f64 = 10_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    #[default]
    None,
    Constant,
    Ramp,
    Square,
    Sine,
    Triangle,
    SawtoothUp,
    SawtoothDown,
    Spring,
    Damper,
    Inertia,
    Friction,
}

impl Kind {
    const ORDER: [Kind; 12] = [
        Kind::None,
        Kind::Constant,
        Kind::Ramp,
        Kind::Square,
        Kind::Sine,
        Kind::Triangle,
        Kind::SawtoothUp,
        Kind::SawtoothDown,
        Kind::Spring,
        Kind::Damper,
        Kind::Inertia,
        Kind::Friction,
    ];

    fn from_index(index: u8) -> Kind {
        Self::ORDER.get(usize::from(index)).copied().unwrap_or_default()
    }

    pub fn is_periodic(self) -> bool {
        matches!(self, Kind::Square | Kind::Sine | Kind::Triangle | Kind::SawtoothUp | Kind::SawtoothDown)
    }

    /// Springs, dampers, friction and inertia: forces that answer how the wheel is moving.
    pub fn is_condition(self) -> bool {
        matches!(self, Kind::Spring | Kind::Damper | Kind::Inertia | Kind::Friction)
    }

    pub fn is_pull(self) -> bool {
        matches!(self, Kind::Constant | Kind::Ramp)
    }

    pub fn gain(self, settings: &ForceSettings) -> f64 {
        f64::from(match self {
            Kind::None => 100,
            Kind::Constant | Kind::Ramp => settings.constant_gain_percent,
            Kind::Spring => settings.spring_gain_percent,
            Kind::Damper => settings.damper_gain_percent,
            Kind::Friction => settings.friction_gain_percent,
            Kind::Inertia => settings.inertia_gain_percent,
            _ => settings.periodic_gain_percent,
        }) / 100.0
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::None => "unknown",
            Kind::Constant => "constant force",
            Kind::Ramp => "ramp",
            Kind::Square => "square wave",
            Kind::Sine => "sine wave",
            Kind::Triangle => "triangle wave",
            Kind::SawtoothUp | Kind::SawtoothDown => "sawtooth wave",
            Kind::Spring => "spring",
            Kind::Damper => "damper",
            Kind::Inertia => "inertia",
            Kind::Friction => "friction",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Condition {
    pub offset: i32,
    pub positive_coefficient: i32,
    pub negative_coefficient: i32,
    pub positive_saturation: i32,
    pub negative_saturation: i32,
    pub dead_band: i32,
}

impl Condition {
    /// The most it may push to each side. Wheels take two zeros as "no limit".
    pub fn limits(&self) -> (i32, i32) {
        match (self.positive_saturation, self.negative_saturation) {
            (0, 0) => (FULL as i32, FULL as i32),
            limits => limits,
        }
    }
}

impl Default for Condition {
    fn default() -> Self {
        Self {
            offset: 0,
            positive_coefficient: 10_000,
            negative_coefficient: 10_000,
            positive_saturation: 10_000,
            negative_saturation: 10_000,
            dead_band: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Envelope {
    pub attack_level: i32,
    pub fade_level: i32,
    pub attack_ms: u32,
    pub fade_ms: u32,
}

/// One effect as the game described it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Effect {
    pub used: bool,
    pub kind: Kind,
    pub running: bool,
    pub magnitude: i32,
    pub offset: i32,
    pub ramp_start: i32,
    pub ramp_end: i32,
    /// Hundredths of a degree.
    pub phase: i32,
    pub period_ms: u32,
    /// 0 is endless.
    pub duration_ms: u32,
    pub delay_ms: u32,
    /// 0..1.
    pub gain: f64,
    /// 255 is endless.
    pub loops: u8,
    /// How much of the force acts on steering, -1..+1.
    pub direction: f64,
    pub condition: Condition,
    pub envelope: Option<Envelope>,
    pub started_at: f64,
    /// Goes up with every "play", so a bump that is played twice is felt twice.
    pub play: u32,
    /// Goes up whenever the game sends the strength or shape, also if it is the same as before.
    pub updates: u32,
}

impl Default for Effect {
    fn default() -> Self {
        Self {
            used: false,
            kind: Kind::None,
            running: false,
            magnitude: 0,
            offset: 0,
            ramp_start: 0,
            ramp_end: 0,
            phase: 0,
            period_ms: 100,
            duration_ms: 0,
            delay_ms: 0,
            gain: 1.0,
            loops: 1,
            direction: 1.0,
            condition: Condition::default(),
            envelope: None,
            started_at: 0.0,
            play: 0,
            updates: 0,
        }
    }
}

impl Effect {
    pub fn is_endless(&self) -> bool {
        self.duration_ms == 0 || self.loops == 255
    }
}

/// What a report changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Nothing,
    Effect(u8),
    /// A "play this one and stop the others".
    Solo(u8),
    Removed(u8),
    StoppedAll,
    /// The game un-paused the device or switched its motors back on.
    Resumed,
    Gain,
}

/// How the wheel is moving, in half-turns of travel per second and per second squared.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub position: f64,
    pub velocity: f64,
    pub acceleration: f64,
}

/// All running effects added up, -1..+1 of the game's full force.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub total: f64,
    /// Only the forces that hold the wheel to one side.
    pub pull: f64,
    /// Only what can swing the wheel from side to side, for the safety guard. The PC just estimates
    /// damper, friction and inertia from noisy speed, and a fast vibration is felt as a buzz.
    pub swing: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Params {
    Constant,
    Ramp,
    Periodic,
    Condition,
}

#[derive(Clone, Debug)]
pub struct Decoder {
    effects: [Effect; SLOTS],
    /// Parameters some games send before they say which effect they belong to.
    early: [Option<Effect>; 4],
    device_gain: f64,
    motors_on: bool,
    paused: bool,
    active: u8,
    plays: u32,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            effects: [Effect::default(); SLOTS],
            early: [None; 4],
            device_gain: 1.0,
            motors_on: true,
            paused: false,
            active: 0,
            plays: 0,
        }
    }
}

pub const SET_EFFECT: u8 = 0x11;
pub const SET_ENVELOPE: u8 = 0x12;
pub const SET_CONDITION: u8 = 0x13;
pub const SET_PERIODIC: u8 = 0x14;
pub const SET_CONSTANT: u8 = 0x15;
pub const SET_RAMP: u8 = 0x16;
pub const OPERATION: u8 = 0x1A;
pub const BLOCK_FREE: u8 = 0x1B;
pub const DEVICE_CONTROL: u8 = 0x1C;
pub const DEVICE_GAIN: u8 = 0x1D;

impl Decoder {
    pub fn effects(&self) -> impl Iterator<Item = (u8, &Effect)> {
        self.effects.iter().enumerate().filter(|(_, e)| e.used).map(|(i, e)| (i as u8, e))
    }

    pub fn effect(&self, id: u8) -> Option<&Effect> {
        self.effects.get(usize::from(id)).filter(|e| e.used)
    }

    pub fn running(&self) -> usize {
        self.effects.iter().filter(|e| e.running).count()
    }

    pub fn device_gain(&self) -> f64 {
        self.device_gain
    }

    pub fn motors_on(&self) -> bool {
        self.motors_on
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// The effect played last, as the game may ask for it.
    pub fn active(&self) -> u8 {
        self.active
    }

    /// Takes one output report, without its report id.
    pub fn report(&mut self, id: u8, data: &[u8], now: f64) -> Change {
        let mut r = Reader { data };
        self.decode(id, &mut r, now).unwrap_or(Change::Nothing)
    }

    fn decode(&mut self, id: u8, r: &mut Reader, now: f64) -> Option<Change> {
        match id {
            SET_EFFECT => {
                let slot = r.u8()?;
                let kind = Kind::from_index(r.u8()?);
                let duration = r.u16()?;
                let early = self.take_early(kind);
                let e = self.slot(slot)?;
                if let Some(early) = early {
                    copy_params(kind, &early, e);
                }
                e.kind = kind;
                e.duration_ms = if matches!(duration, 0x7FFF | 0xFFFF) { 0 } else { duration.into() };
                if let (Some(_trigger_repeat), Some(_sample), Some(delay)) = (r.u16(), r.u16(), r.u16()) {
                    e.delay_ms = delay.into();
                }
                if let Some(gain) = r.u8() {
                    e.gain = f64::from(gain) / 255.0;
                }
                if let (Some(_button), Some(axes), Some(direction)) = (r.u8(), r.u8(), r.u16()) {
                    e.direction = direction_on_steering(axes, direction);
                }
                Some(Change::Effect(slot))
            }
            SET_ENVELOPE => {
                let slot = r.u8()?;
                let envelope = Envelope {
                    attack_level: r.u16()?.into(),
                    fade_level: r.u16()?.into(),
                    attack_ms: r.u32()?,
                    fade_ms: r.u32()?,
                };
                self.slot(slot)?.envelope = Some(envelope);
                Some(Change::Effect(slot))
            }
            SET_CONDITION => {
                let slot = r.u8()?;
                // The low half is the axis. A steering wheel only has the first one.
                if r.u8()? & 0x0F != 0 {
                    return None;
                }
                let condition = Condition {
                    offset: signed(r.i16()?),
                    positive_coefficient: signed(r.i16()?),
                    negative_coefficient: signed(r.i16()?),
                    positive_saturation: unsigned(r.u16()?),
                    negative_saturation: unsigned(r.u16()?),
                    dead_band: unsigned(r.u16()?),
                };
                self.set(slot, Params::Condition, |e| {
                    e.condition = condition;
                    e.magnitude = condition.positive_coefficient.abs().max(condition.negative_coefficient.abs());
                })
            }
            SET_PERIODIC => {
                let slot = r.u8()?;
                let (magnitude, offset) = (unsigned(r.u16()?), signed(r.i16()?));
                let (phase, period) = (r.u16()?, r.u32()?);
                self.set(slot, Params::Periodic, |e| {
                    e.magnitude = magnitude;
                    e.offset = offset;
                    e.phase = phase.into();
                    e.period_ms = period.max(1);
                })
            }
            SET_CONSTANT => {
                let slot = r.u8()?;
                let magnitude = signed(r.i16()?);
                self.set(slot, Params::Constant, |e| e.magnitude = magnitude)
            }
            SET_RAMP => {
                let slot = r.u8()?;
                let (start, end) = (signed(r.i16()?), signed(r.i16()?));
                self.set(slot, Params::Ramp, |e| {
                    e.ramp_start = start;
                    e.ramp_end = end;
                    e.magnitude = start.abs().max(end.abs());
                })
            }
            OPERATION => {
                let (slot, operation, loops) = (r.u8()?, r.u8()?, r.u8().unwrap_or(1));
                match operation {
                    1 | 2 => {
                        if operation == 2 {
                            self.stop_all();
                        }
                        let kind = self.effect(slot).map_or(Kind::None, |e| e.kind);
                        let early = self.take_early(kind);
                        self.plays = self.plays.wrapping_add(1).max(1);
                        let play = self.plays;
                        let e = self.slot(slot)?;
                        if let Some(early) = early {
                            copy_params(kind, &early, e);
                        }
                        (e.running, e.play, e.started_at, e.loops) = (true, play, now, loops);
                        self.active = slot;
                        Some(if operation == 2 { Change::Solo(slot) } else { Change::Effect(slot) })
                    }
                    3 => {
                        self.effects.get_mut(usize::from(slot)).filter(|e| e.used)?.running = false;
                        Some(Change::Effect(slot))
                    }
                    _ => None,
                }
            }
            BLOCK_FREE => {
                let slot = r.u8()?;
                *self.effects.get_mut(usize::from(slot))? = Effect::default();
                if self.active == slot {
                    self.active = 0;
                }
                Some(Change::Removed(slot))
            }
            DEVICE_CONTROL => match r.u8()? {
                1 => {
                    self.motors_on = true;
                    Some(Change::Resumed)
                }
                2 => {
                    // The effects go on in silence and can be felt again once the motors are on.
                    self.motors_on = false;
                    Some(Change::StoppedAll)
                }
                3 => {
                    self.stop_all();
                    Some(Change::StoppedAll)
                }
                4 => {
                    *self = Self { plays: self.plays, ..Self::default() };
                    Some(Change::StoppedAll)
                }
                5 => {
                    self.paused = true;
                    Some(Change::StoppedAll)
                }
                6 => {
                    self.paused = false;
                    Some(Change::Resumed)
                }
                _ => None,
            },
            DEVICE_GAIN => {
                self.device_gain = f64::from(r.u8()?) / 255.0;
                Some(Change::Gain)
            }
            _ => None,
        }
    }

    fn slot(&mut self, id: u8) -> Option<&mut Effect> {
        let effect = self.effects.get_mut(usize::from(id)).filter(|_| id != 0)?;
        effect.used = true;
        Some(effect)
    }

    fn set(&mut self, id: u8, params: Params, change: impl Fn(&mut Effect)) -> Option<Change> {
        let write = |e: &mut Effect| {
            change(e);
            e.updates = e.updates.wrapping_add(1);
        };
        if id != 0 {
            write(self.slot(id)?);
            return Some(Change::Effect(id));
        }
        // No effect number: keep it for the next effect of this kind, and use it on the one it
        // most likely means.
        write(self.early[params as usize].get_or_insert_default());
        let fits = |e: &Effect| e.used && params_of(e.kind) == Some(params);
        let running = self.effects.iter().position(|e| e.running && fits(e));
        let target = running.or_else(|| Some(usize::from(self.active)).filter(|&i| fits(&self.effects[i])))?;
        write(&mut self.effects[target]);
        Some(Change::Effect(target as u8))
    }

    fn take_early(&mut self, kind: Kind) -> Option<Effect> {
        self.early[params_of(kind)? as usize].take()
    }

    pub fn stop_all(&mut self) {
        for effect in &mut self.effects {
            effect.running = false;
        }
    }

    /// Forgets bumps and gear shifts but keeps endless effects, so picking up again after an
    /// emergency stop brings back steering weight without replaying old hits.
    pub fn drop_finite(&mut self) {
        for effect in self.effects.iter_mut().filter(|e| !e.is_endless()) {
            effect.running = false;
        }
    }

    /// Adds up all running effects and ends the ones whose time is over.
    pub fn sum(&mut self, settings: &ForceSettings, now: f64, motion: Motion) -> Sum {
        if !self.motors_on || self.paused {
            return Sum::default();
        }
        let mut sum = Sum::default();
        for e in self.effects.iter_mut().filter(|e| e.running) {
            let mut age = now - e.started_at - f64::from(e.delay_ms) / 1000.0;
            if age < 0.0 {
                continue;
            }
            let duration = f64::from(e.duration_ms) / 1000.0;
            if duration > 0.0 {
                if !e.is_endless() && age >= duration * f64::from(e.loops.max(1)) {
                    e.running = false;
                    continue;
                }
                age %= duration;
            }
            let force = level(e, age, duration, motion) * e.direction * e.gain * e.kind.gain(settings);
            sum.total += force;
            if e.kind.is_pull() {
                sum.pull += force;
            }
            let swings = match e.kind {
                Kind::Damper | Kind::Inertia | Kind::Friction => false,
                kind => !kind.is_periodic() || e.period_ms >= SWING_MS,
            };
            if swings {
                sum.swing += force;
            }
        }
        Sum {
            total: (sum.total * self.device_gain).clamp(-1.0, 1.0),
            pull: (sum.pull * self.device_gain).clamp(-1.0, 1.0),
            swing: (sum.swing * self.device_gain).clamp(-1.0, 1.0),
        }
    }
}

fn params_of(kind: Kind) -> Option<Params> {
    match kind {
        Kind::None => None,
        Kind::Constant => Some(Params::Constant),
        Kind::Ramp => Some(Params::Ramp),
        k if k.is_periodic() => Some(Params::Periodic),
        _ => Some(Params::Condition),
    }
}

fn copy_params(kind: Kind, from: &Effect, to: &mut Effect) {
    to.magnitude = from.magnitude;
    to.updates = to.updates.wrapping_add(1);
    match params_of(kind) {
        Some(Params::Ramp) => (to.ramp_start, to.ramp_end) = (from.ramp_start, from.ramp_end),
        Some(Params::Periodic) => {
            (to.offset, to.phase, to.period_ms) = (from.offset, from.phase, from.period_ms);
        }
        Some(Params::Condition) => to.condition = from.condition,
        _ => {}
    }
}

/// How much of a force acts on the steering axis. 90 degrees is fully to the right, 270 fully to
/// the left. Without a direction, or with one that does not point sideways at all, games mean
/// "just use the sign of the force".
fn direction_on_steering(axes: u8, hundredths: u16) -> f64 {
    const HAS_DIRECTION: u8 = 0x04;
    if axes & HAS_DIRECTION == 0 {
        return 1.0;
    }
    let sideways = (f64::from(hundredths) / 100.0).to_radians().sin();
    if sideways.abs() < 0.05 {
        1.0
    } else if sideways.abs() > 0.9999 {
        sideways.signum()
    } else {
        sideways
    }
}

fn level(e: &Effect, age: f64, duration: f64, motion: Motion) -> f64 {
    /// Speed at which friction reaches full strength. It ramps through zero instead of flipping,
    /// so sensor noise at rest does not chatter.
    const FRICTION_SPEED: f64 = 0.15;

    let magnitude = f64::from(e.magnitude) / FULL;
    let period = f64::from(e.period_ms) / 1000.0;
    let turn = age / period + f64::from(e.phase) / 36_000.0;
    let wave = |shape: f64| f64::from(e.offset) / FULL + magnitude * shape;
    let shaped = match e.kind {
        Kind::None => 0.0,
        Kind::Constant => magnitude,
        Kind::Ramp => {
            let t = if duration > 0.0 { (age / duration).clamp(0.0, 1.0) } else { 1.0 };
            (f64::from(e.ramp_start) + f64::from(e.ramp_end - e.ramp_start) * t) / FULL
        }
        Kind::Sine => wave((turn * std::f64::consts::TAU).sin()),
        Kind::Square => wave(if turn.fract() < 0.5 { 1.0 } else { -1.0 }),
        Kind::Triangle => wave((turn * std::f64::consts::TAU).sin().asin() * std::f64::consts::FRAC_2_PI),
        Kind::SawtoothUp => wave(turn.fract() * 2.0 - 1.0),
        Kind::SawtoothDown => wave(1.0 - turn.fract() * 2.0),
        Kind::Spring => return condition(&e.condition, motion.position),
        Kind::Damper => return condition(&e.condition, motion.velocity),
        Kind::Inertia => return condition(&e.condition, motion.acceleration),
        Kind::Friction => return -(motion.velocity / FRICTION_SPEED).clamp(-1.0, 1.0) * magnitude.abs(),
    };
    shaped * envelope(e, age, duration)
}

fn condition(c: &Condition, input: f64) -> f64 {
    let off_centre = input - f64::from(c.offset) / FULL;
    let slack = f64::from(c.dead_band) / FULL;
    if off_centre.abs() <= slack {
        return 0.0;
    }
    let (positive_limit, negative_limit) = c.limits();
    let (coefficient, limit) = if off_centre >= 0.0 {
        (c.positive_coefficient, positive_limit)
    } else {
        (c.negative_coefficient, negative_limit)
    };
    let most = f64::from(limit.max(0)) / FULL;
    let past = off_centre - slack.copysign(off_centre);
    (-past * f64::from(coefficient) / FULL).clamp(-most, most)
}

fn envelope(e: &Effect, age: f64, duration: f64) -> f64 {
    let Some(env) = e.envelope else { return 1.0 };
    // Envelope levels are absolute, so they are compared with the effect's own strength.
    let own = f64::from(e.magnitude.abs().max(1));
    let blend = |from: i32, t: f64| {
        let from = f64::from(from) / own;
        from + (1.0 - from) * t
    };
    let (attack, fade) = (f64::from(env.attack_ms) / 1000.0, f64::from(env.fade_ms) / 1000.0);
    if attack > 0.0 && age < attack {
        blend(env.attack_level, age / attack)
    } else if duration > 0.0 && fade > 0.0 && age > duration - fade {
        blend(env.fade_level, ((duration - age) / fade).clamp(0.0, 1.0))
    } else {
        1.0
    }
}

fn signed(v: i16) -> i32 {
    i32::from(v).clamp(-10_000, 10_000)
}

fn unsigned(v: u16) -> i32 {
    i32::from(v).min(10_000)
}

struct Reader<'a> {
    data: &'a [u8],
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, tail) = self.data.split_first_chunk::<N>()?;
        self.data = tail;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }

    fn i16(&mut self) -> Option<i16> {
        self.take().map(i16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Builds the report a game sends to create or change an effect.
    pub fn set_effect(slot: u8, kind: Kind, duration_ms: u16, gain: u8, direction: u16) -> Vec<u8> {
        let mut r = vec![slot, kind as u8];
        for v in [duration_ms, 0, 0, 0] {
            r.extend(v.to_le_bytes());
        }
        r.extend([gain, 0xFF, 0x04]);
        for v in [direction, 0, 0, 0] {
            r.extend(v.to_le_bytes());
        }
        r
    }

    pub fn constant(slot: u8, magnitude: i16) -> Vec<u8> {
        let [a, b] = magnitude.to_le_bytes();
        vec![slot, a, b]
    }

    pub fn condition_report(slot: u8, coefficient: i16, saturation: u16) -> Vec<u8> {
        let mut r = vec![slot, 0];
        r.extend(0i16.to_le_bytes());
        r.extend(coefficient.to_le_bytes());
        r.extend(coefficient.to_le_bytes());
        for v in [saturation, saturation, 0] {
            r.extend(v.to_le_bytes());
        }
        r
    }

    fn still() -> Motion {
        Motion::default()
    }

    fn running_constant(magnitude: i16, direction: u16) -> Decoder {
        let mut d = Decoder::default();
        d.report(SET_EFFECT, &set_effect(1, Kind::Constant, 0xFFFF, 255, direction), 0.0);
        d.report(SET_CONSTANT, &constant(1, magnitude), 0.0);
        d.report(OPERATION, &[1, 1, 1], 0.0);
        d
    }

    #[test]
    fn a_constant_force_comes_out_as_strong_as_it_went_in_to_both_sides() {
        let s = ForceSettings::default();
        for magnitude in [10_000, 7_321, -10_000, 1] {
            let expected = f64::from(magnitude) / FULL;
            assert!((running_constant(magnitude, 9000).sum(&s, 1.0, still()).total - expected).abs() < 1e-9);
            assert!((running_constant(magnitude, 27000).sum(&s, 1.0, still()).total + expected).abs() < 1e-9);
        }
        assert_eq!(running_constant(5000, 0).sum(&s, 1.0, still()).total, 0.5);
    }

    #[test]
    fn a_short_effect_ends_and_can_be_played_again() {
        let s = ForceSettings::default();
        let mut d = Decoder::default();
        d.report(SET_EFFECT, &set_effect(3, Kind::Constant, 100, 255, 9000), 0.0);
        d.report(SET_CONSTANT, &constant(3, 8000), 0.0);
        d.report(OPERATION, &[3, 1, 1], 0.0);
        let first = d.effect(3).unwrap().play;
        assert!((d.sum(&s, 0.05, still()).total - 0.8).abs() < 1e-9);
        assert_eq!(d.sum(&s, 0.15, still()).total, 0.0);
        assert_eq!(d.running(), 0);
        d.report(OPERATION, &[3, 1, 1], 1.0);
        assert_ne!(d.effect(3).unwrap().play, first);
        assert!((d.sum(&s, 1.05, still()).total - 0.8).abs() < 1e-9);
    }

    #[test]
    fn parameters_may_arrive_before_their_effect() {
        let s = ForceSettings::default();
        let mut d = Decoder::default();
        assert_eq!(d.report(SET_CONSTANT, &constant(0, 4000), 0.0), Change::Nothing);
        d.report(SET_EFFECT, &set_effect(1, Kind::Constant, 0xFFFF, 255, 9000), 0.0);
        d.report(OPERATION, &[1, 1, 1], 0.0);
        assert!((d.sum(&s, 0.1, still()).total - 0.4).abs() < 1e-9);
        assert_eq!(d.report(SET_CONSTANT, &constant(0, -2000), 0.2), Change::Effect(1));
        assert!((d.sum(&s, 0.3, still()).total + 0.2).abs() < 1e-9);
    }

    #[test]
    fn a_spring_pulls_back_to_the_centre_and_a_damper_against_the_movement() {
        let s = ForceSettings::default();
        let mut d = Decoder::default();
        for (slot, kind) in [(1, Kind::Spring), (2, Kind::Damper)] {
            d.report(SET_EFFECT, &set_effect(slot, kind, 0xFFFF, 255, 9000), 0.0);
            d.report(SET_CONDITION, &condition_report(slot, 10_000, 10_000), 0.0);
            d.report(OPERATION, &[slot, 1, 1], 0.0);
        }
        let turned = d.sum(&s, 1.0, Motion { position: 0.5, ..still() });
        assert!((turned.total + 0.5).abs() < 1e-9);
        let moving = d.sum(&s, 1.0, Motion { velocity: -0.25, ..still() });
        assert!((moving.total - 0.25).abs() < 1e-9);
        assert_eq!(moving.swing, 0.0);
    }

    #[test]
    fn stop_pause_and_reset_silence_everything() {
        let s = ForceSettings::default();
        let mut d = running_constant(9000, 9000);
        assert_eq!(d.report(DEVICE_CONTROL, &[5], 0.0), Change::StoppedAll);
        assert_eq!(d.sum(&s, 0.1, still()).total, 0.0);
        assert_eq!(d.report(DEVICE_CONTROL, &[6], 0.0), Change::Resumed);
        assert!(d.sum(&s, 0.1, still()).total > 0.8);
        assert_eq!(d.report(DEVICE_CONTROL, &[2], 0.0), Change::StoppedAll);
        assert_eq!(d.sum(&s, 0.1, still()).total, 0.0);
        assert_eq!(d.report(DEVICE_CONTROL, &[1], 0.0), Change::Resumed);
        assert!(d.sum(&s, 0.1, still()).total > 0.8);
        assert_eq!(d.report(DEVICE_CONTROL, &[3], 0.0), Change::StoppedAll);
        assert_eq!(d.running(), 0);
        d.report(DEVICE_CONTROL, &[4], 0.0);
        assert_eq!(d.effects().count(), 0);
        assert!(d.motors_on());
    }

    #[test]
    fn an_attack_envelope_starts_at_its_own_level() {
        let s = ForceSettings::default();
        let mut d = running_constant(5000, 9000);
        let mut report = vec![1];
        report.extend(1000u16.to_le_bytes());
        report.extend(0u16.to_le_bytes());
        report.extend(200u32.to_le_bytes());
        report.extend(0u32.to_le_bytes());
        d.report(SET_ENVELOPE, &report, 0.0);
        assert!((d.sum(&s, 0.0, still()).total - 0.1).abs() < 1e-9);
        assert!((d.sum(&s, 0.1, still()).total - 0.3).abs() < 1e-9);
        assert!((d.sum(&s, 0.3, still()).total - 0.5).abs() < 1e-9);
    }

    #[test]
    fn damaged_reports_change_nothing() {
        let mut d = Decoder::default();
        for id in 0..=255 {
            for len in 0..24 {
                d.report(id, &vec![0xFF; len], 0.0);
            }
        }
        assert_eq!(d.running(), 0);
    }
}
