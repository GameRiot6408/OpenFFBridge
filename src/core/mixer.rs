//! Scales a game's effects to the strength the user chose.
//!
//! The wheel plays every effect itself and adds them up, so capping each one separately is not
//! enough: three effects at 5 Nm make 15. When the user set a limit below the wheel's peak, all
//! effects share one torque budget. At full strength the budget is the wheel's own limit, and
//! everything passes through untouched.

use super::config::ForceSettings;
use super::pid::{Condition, Effect, Envelope, FULL, Kind};

/// Dampers and springs always keep this much of the budget, because damping is what keeps a
/// strong wheel calm.
const CONDITION_RESERVE: f64 = 0.25;

/// A steady pull lasts this long on the wheel, and is renewed long before that. If this program or
/// the whole PC dies, nobody renews it any more, and the wheel lets go by itself.
pub const LIFELINE_MS: u32 = 2_500;
pub const RENEW_EVERY: f64 = 1.0;

/// An effect with every force already scaled to the real wheel (10,000 is its full torque).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scaled {
    pub kind: Kind,
    pub running: bool,
    /// The wheel plays it from the start whenever this changes.
    pub play: u32,
    /// The wheel gets its strength and shape again whenever this changes.
    pub updates: u32,
    pub duration_ms: u32,
    pub delay_ms: u32,
    pub loops: u8,
    pub magnitude: i32,
    pub offset: i32,
    pub ramp_start: i32,
    pub ramp_end: i32,
    pub phase: i32,
    pub period_ms: u32,
    pub condition: Condition,
    pub envelope: Option<Envelope>,
}

impl Scaled {
    /// One steady force, for when the PC does all the mixing.
    pub fn steady(magnitude: i32, now: f64) -> Self {
        Self {
            kind: Kind::Constant,
            running: true,
            play: 1 + (now / RENEW_EVERY) as u32,
            updates: 0,
            duration_ms: LIFELINE_MS,
            delay_ms: 0,
            loops: 1,
            magnitude,
            offset: 0,
            ramp_start: 0,
            ramp_end: 0,
            phase: 0,
            period_ms: 100,
            condition: Condition::default(),
            envelope: None,
        }
    }

    /// The most this effect can ever ask for, 0..1 of the real wheel.
    pub fn peak(&self) -> f64 {
        if !self.running {
            return 0.0;
        }
        let most = if self.kind.is_condition() {
            self.condition.positive_saturation.max(self.condition.negative_saturation)
        } else {
            strongest(self.magnitude, self.offset, self.ramp_start, self.ramp_end, self.envelope)
        };
        f64::from(most) / FULL
    }
}

/// Shares of the budget for direct forces and for conditions, so that together they never exceed
/// it. Direct forces carry the detail of the game and are served first.
pub fn share(direct: f64, held_direct: f64, condition: f64) -> (f64, f64) {
    let direct_limit = 1.0 - condition.min(CONDITION_RESERVE);
    let direct_share = if direct > direct_limit { direct_limit / direct } else { 1.0 };
    let condition_limit = 1.0 - direct.max(held_direct).min(direct_limit);
    let condition_share = if condition > condition_limit { condition_limit / condition } else { 1.0 };
    (direct_share, condition_share)
}

/// An endless pull without a beginning or an end feels the same when it is renewed now and then.
/// Everything else would change with that, and does not hold the wheel to one side anyway.
pub fn needs_lifeline(e: &Effect) -> bool {
    e.kind == Kind::Constant
        && e.is_endless()
        && e.delay_ms == 0
        && e.envelope.is_none_or(|env| env.attack_ms == 0 && env.fade_ms == 0)
}

/// The most an effect can ask for relative to the game's full force. Above 1 with gains over 100%.
///
/// For a soft spring it is tempting to assume much less than its limit. But wheels multiply it by a
/// gain of their own, OpenFFBoard by four, so the limit is what counts.
pub fn demand(e: &Effect, device_gain: f64, settings: &ForceSettings) -> f64 {
    let level = if e.kind.is_condition() {
        let (positive, negative) = e.condition.limits();
        positive.max(negative)
    } else {
        strongest(e.magnitude, e.offset, e.ramp_start, e.ramp_end, e.envelope)
    };
    f64::from(level) / FULL * gain(e, device_gain, settings)
}

pub fn scale(e: &Effect, device_gain: f64, settings: &ForceSettings, scale: f64) -> Scaled {
    let factor = scale.max(0.0) * gain(e, device_gain, settings);
    let negative = (e.direction < 0.0) != settings.invert_direction;
    let signed = if negative { -factor } else { factor };
    let c = e.condition;
    let (positive_limit, negative_limit) = c.limits();
    Scaled {
        kind: if negative { mirrored(e.kind) } else { e.kind },
        running: e.running,
        play: e.play,
        updates: e.updates,
        duration_ms: e.duration_ms,
        delay_ms: e.delay_ms,
        loops: e.loops,
        magnitude: times(e.magnitude, if e.kind.is_periodic() { factor } else { signed }),
        offset: times(e.offset, signed),
        ramp_start: times(e.ramp_start, signed),
        ramp_end: times(e.ramp_end, signed),
        phase: phase(e, negative),
        period_ms: e.period_ms,
        condition: Condition {
            offset: c.offset,
            positive_coefficient: times(c.positive_coefficient, factor),
            negative_coefficient: times(c.negative_coefficient, factor),
            positive_saturation: times(positive_limit, factor),
            negative_saturation: times(negative_limit, factor),
            dead_band: c.dead_band,
        },
        envelope: e.envelope.map(|env| Envelope {
            attack_level: times(env.attack_level, factor),
            fade_level: times(env.fade_level, factor),
            ..env
        }),
    }
}

fn gain(e: &Effect, device_gain: f64, settings: &ForceSettings) -> f64 {
    // Springs and dampers have no left or right, so a direction does not weaken them.
    let direction = if e.kind.is_condition() { 1.0 } else { e.direction.abs().min(1.0) };
    e.kind.gain(settings) * device_gain * e.gain * direction
}

fn strongest(magnitude: i32, offset: i32, ramp_start: i32, ramp_end: i32, envelope: Option<Envelope>) -> i32 {
    let edge = envelope.map_or(0, |env| env.attack_level.max(env.fade_level) + offset.abs());
    (magnitude.abs() + offset.abs()).max(ramp_start.abs()).max(ramp_end.abs()).max(edge)
}

/// The strength of a wave has no sign, so the other direction is half a turn of phase.
fn phase(e: &Effect, negative: bool) -> i32 {
    let symmetric = matches!(e.kind, Kind::Sine | Kind::Square | Kind::Triangle);
    let phase = e.phase.clamp(0, 35_999);
    if negative && symmetric { (phase + 18_000) % 36_000 } else { phase }
}

/// A sawtooth that goes up on one side goes down on the other.
fn mirrored(kind: Kind) -> Kind {
    match kind {
        Kind::SawtoothUp => Kind::SawtoothDown,
        Kind::SawtoothDown => Kind::SawtoothUp,
        kind => kind,
    }
}

fn times(value: i32, factor: f64) -> i32 {
    whole(f64::from(value) * factor)
}

/// Cuts instead of rounding up, so a sum of effects cannot creep past the limit. The nudge keeps
/// 1:1 exact when a factor is off by the last bit.
fn whole(value: f64) -> i32 {
    (value + value.signum() * 1e-6).clamp(-FULL, FULL) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(kind: Kind, magnitude: i32) -> Effect {
        Effect { used: true, running: true, kind, magnitude, ..Default::default() }
    }

    #[test]
    fn full_strength_changes_nothing() {
        let s = ForceSettings::default();
        for m in [-10_000, -1, 1, 3_333, 9_999, 10_000] {
            assert_eq!(scale(&effect(Kind::Constant, m), 1.0, &s, 1.0).magnitude, m);
            let left = Effect { direction: -1.0, ..effect(Kind::Constant, m) };
            assert_eq!(scale(&left, 1.0, &s, 1.0).magnitude, -m);
        }
        let c =
            Condition { positive_coefficient: 4_321, negative_coefficient: 1_234, dead_band: 77, ..Default::default() };
        let damper = Effect { condition: c, ..effect(Kind::Damper, 0) };
        assert_eq!(scale(&damper, 1.0, &s, 1.0).condition, c);
    }

    #[test]
    fn shares_never_add_up_to_more_than_the_budget() {
        for direct in 0..=30 {
            for held in 0..=10 {
                for condition in 0..=30 {
                    let (d, h, c) = (f64::from(direct) / 10.0, f64::from(held) / 10.0, f64::from(condition) / 10.0);
                    let (ds, cs) = share(d, h, c);
                    assert!(d * ds + c * cs <= 1.0 + 1e-9, "{d} {h} {c} gives {ds} {cs}");
                    assert!((0.0..=1.0).contains(&ds) && (0.0..=1.0).contains(&cs));
                }
            }
        }
    }

    #[test]
    fn a_soft_spring_keeps_the_limits_the_game_chose() {
        let s = ForceSettings::default();
        let sent = |positive_saturation, negative_saturation| {
            let c =
                Condition { positive_coefficient: 900, positive_saturation, negative_saturation, ..Default::default() };
            let spring = Effect { condition: c, ..effect(Kind::Spring, 900) };
            let c = scale(&spring, 1.0, &s, 1.0).condition;
            (c.positive_saturation, c.negative_saturation)
        };
        assert_eq!(sent(10_000, 7_000), (10_000, 7_000));
        assert_eq!(sent(10_000, 0), (10_000, 0), "it only pushes to one side");
        assert_eq!(sent(0, 0), (10_000, 10_000), "no limit");
    }

    #[test]
    fn reversing_a_wave_shifts_it_by_half_a_turn() {
        let s = ForceSettings { invert_direction: true, ..Default::default() };
        let wave = Effect { phase: 9_000, ..effect(Kind::Sine, 5_000) };
        let out = scale(&wave, 1.0, &s, 1.0);
        assert_eq!((out.magnitude, out.phase), (5_000, 27_000));
        let saw = scale(&effect(Kind::SawtoothUp, 5_000), 1.0, &s, 1.0);
        assert_eq!((saw.kind, saw.magnitude, saw.phase), (Kind::SawtoothDown, 5_000, 0));
    }

    #[test]
    fn peaks_include_offsets_and_envelopes() {
        let s = ForceSettings::default();
        let env = Envelope { attack_level: 9_000, fade_level: 0, attack_ms: 10, fade_ms: 0 };
        let e = Effect { offset: 500, envelope: Some(env), ..effect(Kind::Sine, 2_000) };
        assert!((demand(&e, 1.0, &s) - 0.95).abs() < 1e-9);
        assert!((scale(&e, 1.0, &s, 0.5).peak() - 0.475).abs() < 1e-9);
    }
}
