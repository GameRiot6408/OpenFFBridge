use serde::{Deserialize, Serialize};

use super::axis::{AxisMode, AxisTransform};

pub const AXES: usize = 8;
pub const POVS: usize = 4;
pub const BUTTONS: usize = 128;

/// One read of a real device. Axes are -1..+1, a D-pad is hundredths of a degree or `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub axes: [f32; AXES],
    pub buttons: u128,
    pub povs: [Option<u16>; POVS],
}

/// What the virtual wheel shows the game. Steering is -1..+1, pedals are 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelState {
    pub steering: f64,
    pub accelerator: f64,
    pub brake: f64,
    pub clutch: f64,
    pub handbrake: f64,
    pub aux1: f64,
    pub buttons: u128,
    pub pov: Option<u16>,
}

impl WheelState {
    pub fn pedal(&self, control: Control) -> f64 {
        match control {
            Control::Accelerator => self.accelerator,
            Control::Brake => self.brake,
            Control::Clutch => self.clutch,
            Control::Handbrake => self.handbrake,
            Control::Aux1 => self.aux1,
            _ => 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Control {
    Steering,
    Accelerator,
    Brake,
    Clutch,
    Handbrake,
    Aux1,
    Button,
    Pov,
}

impl Control {
    pub const PEDALS: [Control; 5] =
        [Control::Accelerator, Control::Brake, Control::Clutch, Control::Handbrake, Control::Aux1];

    pub fn is_pedal(self) -> bool {
        Self::PEDALS.contains(&self)
    }

    /// The kind of input that can drive this control when assigning by movement.
    pub fn natural_source(self) -> InputKind {
        match self {
            Control::Button => InputKind::Button,
            Control::Pov => InputKind::Pov,
            _ => InputKind::Axis,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Control::Steering => "Steering",
            Control::Accelerator => "Throttle",
            Control::Brake => "Brake",
            Control::Clutch => "Clutch",
            Control::Handbrake => "Handbrake",
            Control::Aux1 => "Spare axis",
            Control::Button => "Button",
            Control::Pov => "D-pad",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputKind {
    #[default]
    Axis,
    Button,
    Pov,
}

/// "This input on that device drives this control."
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rule {
    pub id: String,
    pub enabled: bool,
    pub source_device_id: String,
    pub source_device_name: String,
    pub source_kind: InputKind,
    pub source_index: usize,
    pub target: Control,
    pub target_index: usize,
    pub transform: AxisTransform,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            source_device_id: String::new(),
            source_device_name: String::new(),
            source_kind: InputKind::Axis,
            source_index: 0,
            target: Control::Steering,
            target_index: 0,
            transform: AxisTransform::default(),
        }
    }
}

impl Rule {
    pub fn drives(&self, control: Control, index: usize) -> bool {
        self.target == control && (control != Control::Button || self.target_index == index)
    }
}

/// The rules with every device name already looked up, so the control loop never compares text.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    steps: Vec<Step>,
    steering_slot: Option<usize>,
}

#[derive(Clone, Debug)]
struct Step {
    slot: usize,
    kind: InputKind,
    index: usize,
    target: Control,
    target_index: usize,
    transform: AxisTransform,
}

impl Plan {
    /// `devices` are the ids of the devices in use, in the order their readings will be passed.
    pub fn compile<S: AsRef<str>>(rules: &[Rule], devices: &[S]) -> Self {
        let mut plan = Plan::default();
        for rule in rules.iter().filter(|r| r.enabled) {
            let Some(slot) = devices.iter().position(|d| d.as_ref().eq_ignore_ascii_case(&rule.source_device_id))
            else {
                continue;
            };
            let limit = match rule.source_kind {
                InputKind::Axis => AXES,
                InputKind::Button => BUTTONS,
                InputKind::Pov => POVS,
            };
            if rule.source_index >= limit || (rule.target == Control::Button && rule.target_index >= BUTTONS) {
                continue;
            }
            if rule.target == Control::Steering {
                plan.steering_slot = Some(slot);
            }
            plan.steps.push(Step {
                slot,
                kind: rule.source_kind,
                index: rule.source_index,
                target: rule.target,
                target_index: rule.target_index,
                transform: rule.transform.clone(),
            });
        }
        plan
    }

    /// Builds the wheel from the devices that are answering right now. Controls whose device is
    /// silent are released, except steering: that keeps `previous`, because a wheel that snaps to
    /// centre in a corner is worse than one that holds still for a moment.
    pub fn build(&self, readings: &[Option<Reading>], steering_ratio: f64, previous: &WheelState) -> WheelState {
        let mut out = WheelState::default();
        for step in &self.steps {
            let Some(Some(reading)) = readings.get(step.slot) else { continue };
            match step.kind {
                InputKind::Axis => {
                    let raw = f64::from(reading.axes[step.index]);
                    match step.target {
                        Control::Steering => out.steering = step.steering(raw),
                        Control::Accelerator => out.accelerator = out.accelerator.max(step.transform.apply_unit(raw)),
                        Control::Brake => out.brake = out.brake.max(step.transform.apply_unit(raw)),
                        Control::Clutch => out.clutch = out.clutch.max(step.transform.apply_unit(raw)),
                        Control::Handbrake => out.handbrake = out.handbrake.max(step.transform.apply_unit(raw)),
                        Control::Aux1 => out.aux1 = out.aux1.max(step.transform.apply_unit(raw)),
                        Control::Button if step.transform.apply(raw) > 0.5 => out.buttons |= 1 << step.target_index,
                        Control::Button | Control::Pov => {}
                    }
                }
                InputKind::Button => {
                    if step.target == Control::Button && reading.buttons >> step.index & 1 == 1 {
                        out.buttons |= 1 << step.target_index;
                    }
                }
                InputKind::Pov => {
                    if step.target == Control::Pov && reading.povs[step.index].is_some() {
                        out.pov = reading.povs[step.index];
                    }
                }
            }
        }

        let steering_answers = self.steering_slot.is_none_or(|slot| matches!(readings.get(slot), Some(Some(_))));
        out.steering =
            if steering_answers { (out.steering * steering_ratio).clamp(-1.0, 1.0) } else { previous.steering };
        out
    }
}

impl Step {
    fn steering(&self, raw: f64) -> f64 {
        let value = self.transform.apply(raw);
        if self.transform.mode == AxisMode::Centered { value } else { value * 2.0 - 1.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(device: &str, kind: InputKind, index: usize, target: Control, target_index: usize) -> Rule {
        Rule {
            source_device_id: device.into(),
            source_kind: kind,
            source_index: index,
            target,
            target_index,
            transform: AxisTransform {
                mode: if target.is_pedal() { AxisMode::Unipolar } else { AxisMode::Centered },
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn reading(axes: &[f32], buttons: u128) -> Option<Reading> {
        let mut r = Reading { buttons, ..Default::default() };
        r.axes[..axes.len()].copy_from_slice(axes);
        Some(r)
    }

    #[test]
    fn three_devices_become_one_wheel() {
        let rules = [
            rule("WHEEL", InputKind::Axis, 0, Control::Steering, 0),
            rule("pedals", InputKind::Axis, 2, Control::Accelerator, 0),
            rule("pedals", InputKind::Axis, 1, Control::Brake, 0),
            rule("esp32", InputKind::Button, 3, Control::Button, 12),
            rule("esp32", InputKind::Button, 100, Control::Button, 127),
        ];
        let plan = Plan::compile(&rules, &["wheel", "pedals", "esp32"]);
        let out = plan.build(
            &[reading(&[0.25], 0), reading(&[0.0, -1.0, 1.0], 0), reading(&[], 1 << 3 | 1 << 100)],
            1.0,
            &WheelState::default(),
        );
        assert_eq!(out.steering, 0.25);
        assert_eq!(out.accelerator, 1.0);
        assert_eq!(out.brake, 0.0);
        assert_eq!(out.buttons, 1 << 12 | 1 << 127);
    }

    #[test]
    fn a_lost_wheel_holds_its_angle_and_lost_pedals_release() {
        let rules = [
            rule("wheel", InputKind::Axis, 0, Control::Steering, 0),
            rule("pedals", InputKind::Axis, 0, Control::Accelerator, 0),
        ];
        let plan = Plan::compile(&rules, &["wheel", "pedals"]);
        let before = plan.build(&[reading(&[0.4], 0), reading(&[1.0], 0)], 1.0, &WheelState::default());
        let after = plan.build(&[None, None], 1.0, &before);
        assert!((after.steering - 0.4).abs() < 1e-6);
        assert_eq!(after.accelerator, 0.0);
    }

    #[test]
    fn a_wheel_that_turns_further_than_the_game_expects_stops_at_the_lock() {
        let plan = Plan::compile(&[rule("w", InputKind::Axis, 0, Control::Steering, 0)], &["w"]);
        let ratio = 900.0 / 540.0;
        let out = plan.build(&[reading(&[0.3], 0)], ratio, &WheelState::default());
        assert!((out.steering - 0.5).abs() < 1e-6);
        assert_eq!(plan.build(&[reading(&[0.9], 0)], ratio, &WheelState::default()).steering, 1.0);
    }

    #[test]
    fn rules_that_point_nowhere_are_skipped() {
        let mut off = rule("a", InputKind::Button, 0, Control::Button, 0);
        off.enabled = false;
        let rules = [
            off,
            rule("gone", InputKind::Button, 0, Control::Button, 1),
            rule("a", InputKind::Button, 0, Control::Button, 500),
            rule("a", InputKind::Axis, 99, Control::Brake, 0),
        ];
        let out = Plan::compile(&rules, &["a"]).build(&[reading(&[1.0; 8], u128::MAX)], 1.0, &WheelState::default());
        assert_eq!(out, WheelState::default());
    }
}
