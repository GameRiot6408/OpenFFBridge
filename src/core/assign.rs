use super::axis::{AxisMode, AxisTransform};
use super::config::{Config, Device};
use super::devices::Found;
use super::mapping::{AXES, BUTTONS, Control, InputKind, POVS, Reading, Rule};

/// How far an axis has to move before it counts as "the one you moved".
const NOTICEABLE: f32 = 0.25;
/// Both ends of a learned travel are trimmed by this much: load cells drift at rest and rarely
/// reach the exact same peak twice.
const TRIM: f64 = 0.02;
const RELEASED: f64 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    /// Position in the list of devices in use.
    pub slot: usize,
    pub kind: InputKind,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Nothing has moved yet.
    Waiting,
    /// A pedal is being pressed; letting go finishes.
    Pressed,
    Done(Source),
}

/// One "assign this control". Buttons, the D-pad and steering finish as soon as they move. Pedals
/// finish when they are let go again, so rest and full press are learned in the same movement and
/// a reversed pedal needs no extra step.
#[derive(Clone, Debug)]
pub struct Session {
    pub control: Control,
    pub index: usize,
    start: Vec<Option<Reading>>,
    source: Option<Source>,
    rest: f64,
    peak: f64,
    now: f64,
    phase: Phase,
}

impl Session {
    pub fn new(control: Control, index: usize, readings: &[Option<Reading>]) -> Self {
        Self {
            control,
            index,
            start: readings.to_vec(),
            source: None,
            rest: 0.0,
            peak: 0.0,
            now: 0.0,
            phase: Phase::Waiting,
        }
    }

    /// Learns the travel of an axis that is already assigned again. `None` if it is not answering.
    pub fn recalibrate(control: Control, slot: usize, axis: usize, readings: &[Option<Reading>]) -> Option<Self> {
        let rest = f64::from((*readings.get(slot)?)?.axes[axis]);
        let mut session = Self::new(control, 0, readings);
        session.source = Some(Source { slot, kind: InputKind::Axis, index: axis });
        (session.rest, session.peak, session.now) = (rest, rest, rest);
        Some(session)
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// How far the pedal is pressed now and how far it went, for drawing it while it is learned.
    pub fn travel(&self) -> Option<(f64, f64)> {
        let reach = (self.peak - self.rest).abs();
        self.source.filter(|_| self.control.is_pedal()).map(|_| ((self.now - self.rest).abs() / 2.0, reach / 2.0))
    }

    pub fn update(&mut self, readings: &[Option<Reading>]) -> Phase {
        if let Phase::Done(_) = self.phase {
            return self.phase;
        }
        let source = match self.source {
            Some(source) => source,
            None => {
                let Some(source) = self.detect(readings) else { return self.phase };
                self.source = Some(source);
                if !self.control.is_pedal() {
                    self.phase = Phase::Done(source);
                    return self.phase;
                }
                self.rest = self.start[source.slot].map_or(0.0, |r| f64::from(r.axes[source.index]));
                self.peak = self.rest;
                source
            }
        };

        let Some(Some(reading)) = readings.get(source.slot) else { return self.phase };
        self.now = f64::from(reading.axes[source.index]);
        if (self.now - self.rest).abs() > (self.peak - self.rest).abs() {
            self.peak = self.now;
        }
        let travel = (self.peak - self.rest).abs();
        if travel >= f64::from(NOTICEABLE) {
            let released = (self.now - self.rest).abs() <= travel * RELEASED;
            self.phase = if released { Phase::Done(source) } else { Phase::Pressed };
        }
        self.phase
    }

    fn detect(&mut self, readings: &[Option<Reading>]) -> Option<Source> {
        let wanted = self.control.natural_source();
        let mut best = NOTICEABLE;
        let mut axis = None;
        for (slot, reading) in readings.iter().enumerate() {
            let Some(now) = reading else { continue };
            let Some(Some(before)) = self.start.get(slot).copied() else {
                // Plugged in after the session began: this is its starting point.
                self.start.resize(self.start.len().max(slot + 1), None);
                self.start[slot] = Some(*now);
                continue;
            };
            match wanted {
                InputKind::Button => {
                    let new = now.buttons & !before.buttons;
                    if new != 0 {
                        return Some(Source { slot, kind: wanted, index: new.trailing_zeros() as usize });
                    }
                    // A button that was held down at the start counts once it was let go.
                    self.start[slot] = Some(Reading { buttons: before.buttons & now.buttons, ..before });
                }
                InputKind::Pov => {
                    if let Some(index) = (0..POVS).find(|&i| now.povs[i].is_some() && now.povs[i] != before.povs[i]) {
                        return Some(Source { slot, kind: wanted, index });
                    }
                }
                InputKind::Axis => {
                    for index in 0..AXES {
                        let moved = (now.axes[index] - before.axes[index]).abs();
                        if moved > best {
                            best = moved;
                            axis = Some(Source { slot, kind: wanted, index });
                        }
                    }
                }
            }
        }
        axis
    }

    /// The finished rule. `None` until [`Phase::Done`].
    pub fn rule(&self, device_id: &str, device_name: &str) -> Option<Rule> {
        let Phase::Done(source) = self.phase else { return None };
        let mut rule = rule_for(source, device_id, device_name, self.control, self.index);
        if self.control.is_pedal() {
            let trim = (self.peak - self.rest) * TRIM;
            rule.transform.raw_min = Some(self.rest + trim);
            rule.transform.raw_max = Some(self.peak - trim);
        }
        Some(rule)
    }
}

/// A rule with sensible shaping for its control.
pub fn rule_for(source: Source, device_id: &str, device_name: &str, control: Control, index: usize) -> Rule {
    debug_assert!(source.index < BUTTONS);
    Rule {
        id: format!("{control:?}-{index}").to_lowercase(),
        enabled: true,
        source_device_id: device_id.into(),
        source_device_name: device_name.into(),
        source_kind: source.kind,
        source_index: source.index,
        target: control,
        target_index: if control == Control::Button { index } else { 0 },
        transform: AxisTransform {
            mode: if control.is_pedal() { AxisMode::Unipolar } else { AxisMode::Centered },
            // A load cell reacts to the weight of a resting foot, so the brake starts gently.
            deadzone: if control == Control::Brake { 0.02 } else { 0.0 },
            curve: if control == Control::Brake { 1.5 } else { 1.0 },
            ..Default::default()
        },
    }
}

/// Nobody has to be told that the wheel steers: if it is known and nothing steers yet, it does.
pub fn steer_with_the_wheel(config: &mut Config, found: &[Found], pairs: &[Option<usize>]) -> bool {
    if config.rule(Control::Steering, 0).is_some() {
        return false;
    }
    let is_wheel = |device: &Device, place: &Option<usize>| {
        device.enabled && device.is_ffb_target && place.is_some_and(|i| found[i].axis_mask & 1 == 1)
    };
    let Some((wheel, _)) = config.devices.iter().zip(pairs).find(|(device, place)| is_wheel(device, place)) else {
        return false;
    };
    let source = Source { slot: 0, kind: InputKind::Axis, index: 0 };
    let rule = rule_for(source, &wheel.stable_id, &wheel.name, Control::Steering, 0);
    config.mappings.push(rule);
    true
}

/// Puts a rule in place of whatever drove that control before.
pub fn replace(rules: &mut Vec<Rule>, rule: Rule) {
    clear(rules, rule.target, rule.target_index);
    rules.push(rule);
}

pub fn clear(rules: &mut Vec<Rule>, control: Control, index: usize) -> bool {
    let before = rules.len();
    rules.retain(|r| !r.drives(control, index));
    rules.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axes(values: &[f32]) -> Option<Reading> {
        let mut r = Reading::default();
        r.axes[..values.len()].copy_from_slice(values);
        Some(r)
    }

    fn buttons(mask: u128) -> Option<Reading> {
        Some(Reading { buttons: mask, ..Default::default() })
    }

    #[test]
    fn a_pedal_learns_rest_and_full_press_in_one_movement() {
        let mut s = Session::new(Control::Brake, 0, &[axes(&[0.0, 0.9])]);
        assert_eq!(s.update(&[axes(&[0.01, 0.85])]), Phase::Waiting);
        assert_eq!(s.update(&[axes(&[0.0, 0.2])]), Phase::Pressed);
        assert_eq!(s.update(&[axes(&[0.0, -0.7])]), Phase::Pressed);
        assert_eq!(s.update(&[axes(&[0.0, 0.3])]), Phase::Pressed);
        let source = Source { slot: 0, kind: InputKind::Axis, index: 1 };
        assert_eq!(s.update(&[axes(&[0.0, 0.88])]), Phase::Done(source));

        let rule = s.rule("pedals", "Pedals").unwrap();
        assert_eq!(rule.transform.apply_unit(0.9), 0.0);
        assert_eq!(rule.transform.apply_unit(-0.7), 1.0);
    }

    #[test]
    fn a_button_that_was_already_held_does_not_count() {
        let mut s = Session::new(Control::Button, 7, &[buttons(0b1)]);
        assert_eq!(s.update(&[buttons(0b1)]), Phase::Waiting);
        assert_eq!(s.update(&[buttons(0b1001)]), Phase::Done(Source { slot: 0, kind: InputKind::Button, index: 3 }));
        assert_eq!(s.rule("d", "D").unwrap().target_index, 7);

        let mut again = Session::new(Control::Button, 0, &[buttons(0b1)]);
        again.update(&[buttons(0)]);
        assert!(matches!(again.update(&[buttons(0b1)]), Phase::Done(_)));
    }

    #[test]
    fn a_device_plugged_in_halfway_is_not_mistaken_for_movement() {
        let mut s = Session::new(Control::Steering, 0, &[None]);
        assert_eq!(s.update(&[axes(&[0.9])]), Phase::Waiting);
        assert!(matches!(s.update(&[axes(&[0.4])]), Phase::Done(_)));
    }

    #[test]
    fn a_new_rule_replaces_the_old_one() {
        let source = Source { slot: 0, kind: InputKind::Button, index: 0 };
        let mut rules =
            vec![rule_for(source, "a", "A", Control::Button, 1), rule_for(source, "a", "A", Control::Button, 2)];
        replace(&mut rules, rule_for(source, "b", "B", Control::Button, 1));
        assert_eq!(rules.len(), 2);
        assert_eq!(rules.iter().filter(|r| r.drives(Control::Button, 1)).count(), 1);
        assert!(clear(&mut rules, Control::Button, 2));
        assert!(!clear(&mut rules, Control::Button, 2));
    }

    #[test]
    fn recalibrating_needs_the_device_to_answer() {
        assert!(Session::recalibrate(Control::Brake, 0, 1, &[None]).is_none());
        let mut s = Session::recalibrate(Control::Brake, 0, 0, &[axes(&[-1.0])]).unwrap();
        s.update(&[axes(&[1.0])]);
        assert!(matches!(s.update(&[axes(&[-1.0])]), Phase::Done(_)));
    }

    #[test]
    fn a_new_wheel_steers_by_itself_but_never_takes_over() {
        let found = [Found { axis_mask: 1, vendor_id: 1, product_id: 2, ..Default::default() }];
        let mut config = Config::default();
        config.devices.push(Device { stable_id: "w".into(), enabled: true, is_ffb_target: true, ..Default::default() });
        assert!(!steer_with_the_wheel(&mut config, &found, &[None]), "it has to be plugged in");
        assert!(steer_with_the_wheel(&mut config, &found, &[Some(0)]));
        assert_eq!(config.rule(Control::Steering, 0).unwrap().source_device_id, "w");
        assert!(!steer_with_the_wheel(&mut config, &found, &[Some(0)]));
    }
}
