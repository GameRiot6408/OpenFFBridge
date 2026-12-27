use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AxisMode {
    /// -1..+1 around a centre, for steering.
    #[default]
    Centered,
    /// 0..1 across the whole travel, for pedals.
    Unipolar,
    PositiveHalf,
    NegativeHalf,
}

/// Turns a raw axis (-1..+1) into a control value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AxisTransform {
    pub mode: AxisMode,
    pub deadzone: f64,
    pub saturation: f64,
    /// 1.0 is linear, above 1.0 is softer at the start of the travel.
    pub curve: f64,
    pub inverted: bool,
    /// Learned rest and full-press positions. `raw_min` may be above `raw_max` for a reversed pedal.
    pub raw_min: Option<f64>,
    pub raw_max: Option<f64>,
}

impl Default for AxisTransform {
    fn default() -> Self {
        Self {
            mode: AxisMode::Centered,
            deadzone: 0.0,
            saturation: 1.0,
            curve: 1.0,
            inverted: false,
            raw_min: None,
            raw_max: None,
        }
    }
}

impl AxisTransform {
    pub fn apply(&self, raw: f64) -> f64 {
        let mut raw = raw.clamp(-1.0, 1.0);
        if let (Some(min), Some(max)) = (self.raw_min, self.raw_max)
            && (max - min).abs() > 0.01
        {
            raw = ((raw - min) / (max - min)).clamp(0.0, 1.0) * 2.0 - 1.0;
        }

        let value = match self.mode {
            AxisMode::Centered => raw,
            AxisMode::Unipolar => (raw + 1.0) * 0.5,
            AxisMode::PositiveHalf => raw.max(0.0),
            AxisMode::NegativeHalf => (-raw).max(0.0),
        };

        let centered = self.mode == AxisMode::Centered;
        let deadzone = self.deadzone.clamp(0.0, 0.45);
        let saturation = self.saturation.clamp(deadzone + 0.05, 1.0);
        let magnitude =
            ((value.abs() - deadzone) / (saturation - deadzone)).clamp(0.0, 1.0).powf(self.curve.clamp(0.2, 4.0));

        let shaped = if centered { magnitude * sign(value) } else { magnitude };
        match (self.inverted, centered) {
            (true, true) => -shaped,
            (true, false) => 1.0 - shaped,
            (false, _) => shaped,
        }
    }

    /// The value as a pedal, 0..1, whatever the mode.
    pub fn apply_unit(&self, raw: f64) -> f64 {
        let value = self.apply(raw);
        if self.mode == AxisMode::Centered { (value + 1.0) * 0.5 } else { value }
    }
}

fn sign(v: f64) -> f64 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} is not {b}");
    }

    #[test]
    fn steering_passes_through_untouched() {
        let t = AxisTransform::default();
        for raw in [-1.0, -0.37, 0.0, 0.002, 0.5, 1.0] {
            close(t.apply(raw), raw);
        }
    }

    #[test]
    fn a_calibrated_pedal_uses_its_real_travel_even_when_reversed() {
        let t =
            AxisTransform { mode: AxisMode::Unipolar, raw_min: Some(0.8), raw_max: Some(-0.6), ..Default::default() };
        close(t.apply(0.8), 0.0);
        close(t.apply(0.1), 0.5);
        close(t.apply(-0.6), 1.0);
        close(t.apply(-1.0), 1.0);
    }

    #[test]
    fn deadzone_and_curve_keep_both_ends() {
        let t = AxisTransform { mode: AxisMode::Unipolar, deadzone: 0.1, curve: 2.0, ..Default::default() };
        close(t.apply(-1.0), 0.0);
        close(t.apply(-0.8), 0.0);
        close(t.apply(1.0), 1.0);
        close(t.apply(0.1), 0.25);
    }

    #[test]
    fn inverting_a_pedal_swaps_rest_and_full() {
        let t = AxisTransform { mode: AxisMode::Unipolar, inverted: true, ..Default::default() };
        close(t.apply(-1.0), 1.0);
        close(t.apply(1.0), 0.0);
    }
}
