use std::collections::VecDeque;

use super::config::ForceSettings;

/// Notices a wheel that is being thrown from side to side, which some games do on loading screens
/// and which hurts on a strong wheel.
#[derive(Clone, Debug, Default)]
pub struct Guard {
    last_sign: i8,
    reversals: VecDeque<f64>,
    calmed: VecDeque<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    /// Let go for a moment, then fade the force back in.
    Calm,
    /// It keeps happening: stop until the user says so.
    Stop,
}

const TOO_OFTEN: usize = 3;
const TOO_OFTEN_WITHIN: f64 = 10.0;

impl Guard {
    /// `force` is -1..+1 of the game's full force.
    pub fn feed(&mut self, force: f64, settings: &ForceSettings, now: f64) -> Verdict {
        if !settings.oscillation_guard_enabled || force.abs() < settings.oscillation_amplitude_threshold {
            return Verdict::Fine;
        }
        let sign = if force > 0.0 { 1 } else { -1 };
        let reversed = self.last_sign == -sign;
        self.last_sign = sign;
        if !reversed {
            return Verdict::Fine;
        }

        let window = f64::from(settings.oscillation_window_ms.max(100)) / 1000.0;
        remember(&mut self.reversals, now, window);
        if self.reversals.len() < settings.oscillation_reversals_limit.max(3) as usize {
            return Verdict::Fine;
        }
        self.reversals.clear();
        self.last_sign = 0;
        remember(&mut self.calmed, now, TOO_OFTEN_WITHIN);
        if self.calmed.len() >= TOO_OFTEN {
            self.calmed.clear();
            Verdict::Stop
        } else {
            Verdict::Calm
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

fn remember(times: &mut VecDeque<f64>, now: f64, window: f64) {
    times.push_back(now);
    while times.front().is_some_and(|t| now - t > window) {
        times.pop_front();
    }
}

/// Limits how fast a force may change, for the engine that adds everything up on the PC.
#[derive(Clone, Copy, Debug, Default)]
pub struct Slew {
    last: f64,
    at: Option<f64>,
}

impl Slew {
    pub fn follow(&mut self, wanted: f64, per_second: f64, now: f64) -> f64 {
        let step = self.at.map_or(f64::INFINITY, |at| per_second * (now - at).max(0.0));
        self.at = Some(now);
        self.last += (wanted - self.last).clamp(-step, step);
        self.last
    }

    /// Starts again from no force.
    pub fn reset(&mut self, now: f64) {
        *self = Self { last: 0.0, at: Some(now) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shake(guard: &mut Guard, from: f64, hz: f64, force: f64, seconds: f64) -> Vec<Verdict> {
        let s = ForceSettings::default();
        let steps = (seconds * 1000.0) as usize;
        (0..steps)
            .map(|i| {
                let t = i as f64 / 1000.0;
                let side = if ((t * hz * 2.0) as u64).is_multiple_of(2) { force } else { -force };
                guard.feed(side, &s, from + t)
            })
            .filter(|v| *v != Verdict::Fine)
            .collect()
    }

    #[test]
    fn violent_shaking_is_calmed_and_then_stopped() {
        assert_eq!(shake(&mut Guard::default(), 0.0, 10.0, 0.9, 0.4), [Verdict::Calm]);
        let long = shake(&mut Guard::default(), 0.0, 10.0, 0.9, 1.2);
        assert_eq!(long[..3], [Verdict::Calm, Verdict::Calm, Verdict::Stop]);
    }

    #[test]
    fn normal_driving_is_left_alone() {
        assert!(shake(&mut Guard::default(), 0.0, 10.0, 0.5, 2.0).is_empty(), "weak shaking");
        assert!(shake(&mut Guard::default(), 0.0, 1.5, 1.0, 10.0).is_empty(), "slalom at full force");
    }

    #[test]
    fn force_follows_at_the_chosen_speed() {
        let mut slew = Slew::default();
        slew.reset(0.0);
        assert!((slew.follow(1.0, 2.0, 0.1) - 0.2).abs() < 1e-9);
        assert!((slew.follow(1.0, 2.0, 0.2) - 0.4).abs() < 1e-9);
        assert!((slew.follow(-1.0, 100.0, 0.3) + 1.0).abs() < 1e-9);
    }
}
