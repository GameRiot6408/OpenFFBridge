use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::mapping::{Control, Rule};
use super::wheel::Identity;

pub const SCHEMA: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub schema_version: u32,
    pub virtual_wheel: WheelSettings,
    pub force_feedback: ForceSettings,
    pub devices: Vec<Device>,
    pub mappings: Vec<Rule>,
    pub hid_hide: HideSettings,
    pub runtime: Runtime,
    pub telemetry: TelemetrySettings,
}

/// The wheel the game sees.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WheelSettings {
    pub preset_id: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub product_string: String,
    pub manufacturer_string: String,
    /// How far the wheel the game sees turns, lock to lock.
    pub rotation_degrees: u32,
    /// How far the real wheel turns. 0 means "the same", so steering is not scaled.
    pub physical_rotation_degrees: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ForceEngine {
    /// Every effect goes to the wheel as it is and the wheel's own controller plays it. Best feel.
    #[default]
    Native,
    /// The PC adds all effects up and sends one constant force. For wheels that only support that.
    Reducer,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ForceSettings {
    pub enabled: bool,
    pub engine_mode: ForceEngine,
    /// The wheel's strongest torque at the power it is set to now.
    pub physical_wheel_peak_nm: f64,
    /// What the game's full force becomes. Equal to the peak, the bridge changes nothing.
    pub hard_torque_limit_nm: f64,
    /// The user agreed to go above [`UNLOCK_NM`].
    pub high_torque_unlocked: bool,
    /// The user has seen the strength setting at least once.
    pub reviewed: bool,

    pub constant_gain_percent: u32,
    pub periodic_gain_percent: u32,
    pub spring_gain_percent: u32,
    pub damper_gain_percent: u32,
    pub friction_gain_percent: u32,
    pub inertia_gain_percent: u32,
    pub invert_direction: bool,

    /// How fast the summed force may change per second. Only used by [`ForceEngine::Reducer`].
    pub slew_rate_per_second: f64,

    pub oscillation_guard_enabled: bool,
    pub oscillation_amplitude_threshold: f64,
    pub oscillation_reversals_limit: u32,
    pub oscillation_window_ms: u32,
}

/// Strength above this asks once before it is allowed.
pub const UNLOCK_NM: f64 = 10.0;

/// A real controller the user has plugged in at some point.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Device {
    /// Assignments point at this, so it never changes, even in another USB port.
    pub stable_id: String,
    pub name: String,
    pub instance_path: Option<String>,
    pub last_instance_guid: Option<String>,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub enabled: bool,
    pub is_ffb_target: bool,
    pub hide_with_hid_hide: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HideSettings {
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Runtime {
    pub polling_hz: u32,
}

/// Optional zero-SimHub telemetry bridge for a FlatShift Active FFB shifter.
/// Starts dormant (`enabled = false`) so rigs without an active shifter pay zero overhead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TelemetrySettings {
    pub enabled: bool,
    /// Specific COM port (e.g. "COM5") or empty string for auto-detecting a FlatShift FFB board.
    pub com_port: String,
    /// UDP port for BeamNG.drive OutGauge telemetry.
    pub beamng_port: u16,
    /// Flip clutch polarity if a game or mod reports 1.0 = released.
    pub invert_clutch: bool,
}

impl Default for TelemetrySettings {
    fn default() -> Self {
        Self { enabled: false, com_port: String::new(), beamng_port: 4444, invert_clutch: false }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA,
            virtual_wheel: WheelSettings::default(),
            force_feedback: ForceSettings::default(),
            devices: Vec::new(),
            mappings: Vec::new(),
            hid_hide: HideSettings::default(),
            runtime: Runtime::default(),
            telemetry: TelemetrySettings::default(),
        }
    }
}

impl Default for WheelSettings {
    fn default() -> Self {
        let mut settings = Self {
            preset_id: String::new(),
            vendor_id: 0,
            product_id: 0,
            product_string: String::new(),
            manufacturer_string: String::new(),
            rotation_degrees: 540,
            physical_rotation_degrees: 0,
        };
        settings.apply(&Identity::ALL[0]);
        settings
    }
}

impl Default for ForceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            engine_mode: ForceEngine::Native,
            physical_wheel_peak_nm: 30.0,
            hard_torque_limit_nm: 6.0,
            high_torque_unlocked: false,
            reviewed: false,
            constant_gain_percent: 100,
            periodic_gain_percent: 100,
            spring_gain_percent: 100,
            damper_gain_percent: 100,
            friction_gain_percent: 100,
            inertia_gain_percent: 100,
            invert_direction: false,
            slew_rate_per_second: 50.0,
            oscillation_guard_enabled: true,
            oscillation_amplitude_threshold: 0.60,
            oscillation_reversals_limit: 5,
            oscillation_window_ms: 350,
        }
    }
}

impl Default for HideSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self { polling_hz: 1000 }
    }
}

impl WheelSettings {
    pub fn apply(&mut self, identity: &Identity) {
        self.preset_id = identity.id.into();
        self.vendor_id = identity.vendor_id;
        self.product_id = identity.product_id;
        self.product_string = identity.product.into();
        self.manufacturer_string = identity.manufacturer.into();
        self.rotation_degrees = identity.rotation;
    }

    pub fn steering_ratio(&self) -> f64 {
        if self.physical_rotation_degrees == 0 || self.rotation_degrees == 0 {
            1.0
        } else {
            f64::from(self.physical_rotation_degrees) / f64::from(self.rotation_degrees)
        }
    }

    /// Where the real wheel stands, for drawing it. The game may already be at its lock.
    pub fn shown_degrees(&self, steering: f64) -> f64 {
        steering * f64::from(self.rotation_degrees) / 2.0
    }
}

impl ForceSettings {
    /// The strongest force the bridge will ever ask for, in Nm.
    pub fn max_nm(&self) -> f64 {
        let peak = self.physical_wheel_peak_nm.max(1.0);
        let limit = self.hard_torque_limit_nm.clamp(0.5, peak.max(0.5));
        if self.high_torque_unlocked { limit } else { limit.min(UNLOCK_NM) }
    }

    /// The same, as a fraction of what the wheel can do.
    pub fn max_scale(&self) -> f64 {
        (self.max_nm() / self.physical_wheel_peak_nm.max(1.0)).clamp(0.0, 1.0)
    }

    /// The game's force reaches the wheel exactly as it was sent.
    pub fn is_untouched(&self) -> bool {
        self.max_scale() > 0.999
            && !self.invert_direction
            && self.engine_mode == ForceEngine::Native
            && self.gains().iter().all(|g| *g == 100)
    }

    pub fn gains(&self) -> [u32; 6] {
        [
            self.constant_gain_percent,
            self.periodic_gain_percent,
            self.spring_gain_percent,
            self.damper_gain_percent,
            self.friction_gain_percent,
            self.inertia_gain_percent,
        ]
    }

    /// Version 1 had four settings that all changed the strength. They become one.
    fn fold_version_1(&mut self, old: &Value) {
        let number = |key: &str, fallback: f64| old[key].as_f64().unwrap_or(fallback);
        let peak = self.physical_wheel_peak_nm.max(1.0);
        let matched = old["matchEmulatedTorque"].as_bool().unwrap_or(true);
        let base = if matched { number("emulatedWheelRatedNm", 5.5).min(peak) } else { peak };
        let wanted = base * number("masterGainPercent", 100.0) / 100.0;
        self.hard_torque_limit_nm = self.max_nm().min(wanted).max(0.5);
        self.reviewed = true;
    }
}

/// Something that has to be fixed before the bridge can start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub text: String,
    pub place: Place,
}

/// Where in the app a problem is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Drive,
    Devices,
    Force,
    Wheel,
}

impl Config {
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("OpenFFBridge").join("config.json")
    }

    pub fn parse(text: &str) -> Result<Self, serde_json::Error> {
        let raw: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
        let mut config = Config::deserialize(&raw)?;
        if config.schema_version < 2 {
            config.force_feedback.fold_version_1(&raw["forceFeedback"]);
        }
        config.schema_version = SCHEMA;
        config.make_sane();
        Ok(config)
    }

    /// Reads the settings, or the defaults if there are none yet.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(io::Error::from),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes to a second file first, so a crash or power cut never leaves half a file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let next = path.with_extension("json.new");
        fs::write(&next, serde_json::to_string_pretty(self)?)?;
        fs::rename(&next, path)
    }

    /// Hand-edited or damaged numbers are pulled back into range instead of being refused.
    fn make_sane(&mut self) {
        let f = &mut self.force_feedback;
        f.physical_wheel_peak_nm = finite(f.physical_wheel_peak_nm, 30.0).clamp(1.0, 60.0);
        f.hard_torque_limit_nm = finite(f.hard_torque_limit_nm, 6.0).clamp(0.5, f.physical_wheel_peak_nm);
        f.slew_rate_per_second = finite(f.slew_rate_per_second, 50.0).clamp(0.5, 200.0);
        f.oscillation_amplitude_threshold = finite(f.oscillation_amplitude_threshold, 0.6).clamp(0.2, 1.0);
        for gain in [
            &mut f.constant_gain_percent,
            &mut f.periodic_gain_percent,
            &mut f.spring_gain_percent,
            &mut f.damper_gain_percent,
            &mut f.friction_gain_percent,
            &mut f.inertia_gain_percent,
        ] {
            *gain = (*gain).min(200);
        }
        self.runtime.polling_hz = self.runtime.polling_hz.clamp(125, 1000);
        if self.telemetry.beamng_port < 1024 {
            self.telemetry.beamng_port = 4444;
        }
        let w = &mut self.virtual_wheel;
        w.rotation_degrees = w.rotation_degrees.clamp(90, 2880);
        w.physical_rotation_degrees = w.physical_rotation_degrees.min(2880);
        // A known wheel always goes by its real name. Version 1 had it slightly wrong.
        if let Some(identity) = Identity::find(&w.preset_id) {
            (w.vendor_id, w.product_id) = (identity.vendor_id, identity.product_id);
            w.product_string = identity.product.into();
            w.manufacturer_string = identity.manufacturer.into();
        } else if w.product_string.trim().is_empty() {
            w.apply(&Identity::ALL[0]);
        }
        let mut seen_target = false;
        for device in &mut self.devices {
            if device.is_ffb_target {
                device.is_ffb_target = !seen_target;
                seen_target = true;
            }
        }
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.stable_id.eq_ignore_ascii_case(id))
    }

    pub fn force_target(&self) -> Option<&Device> {
        self.devices.iter().find(|d| d.enabled && d.is_ffb_target)
    }

    pub fn rule(&self, control: Control, index: usize) -> Option<&Rule> {
        self.mappings.iter().find(|r| r.drives(control, index))
    }

    pub fn problems(&self) -> Vec<Problem> {
        let mut found = Vec::new();
        for rule in self.mappings.iter().filter(|r| r.enabled) {
            let what = match rule.target {
                Control::Button => format!("Button {}", rule.target_index + 1),
                control => control.label().to_string(),
            };
            match self.device(&rule.source_device_id) {
                Some(device) if device.enabled => {}
                Some(device) => found.push(Problem {
                    text: format!("{what} uses {}, which is switched off.", device.name),
                    place: Place::Devices,
                }),
                None => found.push(Problem {
                    text: format!("{what} uses a device that is no longer in the list. Assign it again."),
                    place: Place::Drive,
                }),
            }
        }
        if self.force_feedback.enabled && self.force_target().is_none() {
            found.push(Problem {
                text: "Choose which device is your wheel, so force feedback knows where to go.".into(),
                place: Place::Devices,
            });
        }
        found
    }
}

fn finite(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::axis::AxisMode;

    /// Written by version 1 of the app, shortened.
    const VERSION_1: &str = r#"{
      "schemaVersion": 1,
      "virtualWheel": { "presetId": "moza-r5", "vendorId": 13422, "productId": 4, "productString": "MOZA R5",
        "manufacturerString": "Gudsen Technology", "rotationDegrees": 540, "physicalRotationDegrees": 900,
        "steeringRatio": 1.6666666666666667, "buttonCount": 32 },
      "forceFeedback": { "enabled": true, "engineMode": "native", "physicalWheelPeakNm": 12, "emulatedWheelRatedNm": 5.5,
        "matchEmulatedTorque": false, "hardTorqueLimitNm": 12, "highTorqueUnlocked": true, "masterGainPercent": 100,
        "constantGainPercent": 100, "periodicGainPercent": 100, "springGainPercent": 100, "damperGainPercent": 100,
        "frictionGainPercent": 100, "inertiaGainPercent": 100, "invertDirection": false, "slewRatePerSecond": 12,
        "oscillationGuardEnabled": true, "watchdogTimeoutMs": 250 },
      "devices": [ { "stableId": "\\\\?\\HID#VID_2341&PID_8037", "name": "Arduino Micro", "instancePath": "x",
        "lastInstanceGuid": "6f1d2b60-d5a0-11cf-bfc7-444553540000", "productGuid": null, "vendorId": 9025,
        "productId": 32823, "enabled": true, "isFfbTarget": false, "hideWithHidHide": true } ],
      "mappings": [ { "id": "a", "enabled": true, "sourceDeviceId": "\\\\?\\hid#vid_2341&pid_8037",
        "sourceDeviceName": "Arduino Micro", "sourceKind": "axis", "sourceIndex": 2, "target": "accelerator",
        "targetIndex": 0, "transform": { "mode": "unipolar", "deadzone": 0, "saturation": 1, "curve": 1,
        "inverted": false, "rawMin": -0.98, "rawMax": 0.71 } } ],
      "hidHide": { "enabled": true, "cliPath": "C:\\x.exe", "whitelistOpenFfBoardConfig": true, "restoreOnExit": true },
      "runtime": { "pollingHz": 500, "autoInstallDriver": false }
    }"#;

    #[test]
    fn settings_from_version_1_carry_over() {
        let c = Config::parse(VERSION_1).unwrap();
        assert_eq!(c.schema_version, SCHEMA);
        assert_eq!(c.force_feedback.max_nm(), 12.0);
        assert!(c.force_feedback.is_untouched());
        assert!(c.force_feedback.reviewed);
        assert_eq!(c.runtime.polling_hz, 500);
        let throttle = c.rule(Control::Accelerator, 0).unwrap();
        assert_eq!(throttle.transform.mode, AxisMode::Unipolar);
        assert_eq!(throttle.transform.raw_max, Some(0.71));
        assert_eq!(c.device(&throttle.source_device_id).unwrap().name, "Arduino Micro");
    }

    #[test]
    fn an_old_matched_strength_becomes_a_plain_limit() {
        let old = VERSION_1
            .replace("\"matchEmulatedTorque\": false", "\"matchEmulatedTorque\": true")
            .replace("\"physicalWheelPeakNm\": 12", "\"physicalWheelPeakNm\": 30");
        assert_eq!(Config::parse(&old).unwrap().force_feedback.max_nm(), 5.5);
    }

    #[test]
    fn what_is_saved_loads_back_the_same() {
        let c = Config::parse(VERSION_1).unwrap();
        assert_eq!(Config::parse(&serde_json::to_string(&c).unwrap()).unwrap(), c);
        assert_eq!(Config::parse("{}").unwrap(), Config::default());
    }

    #[test]
    fn strong_wheels_stay_capped_until_unlocked() {
        let mut f = ForceSettings { physical_wheel_peak_nm: 30.0, hard_torque_limit_nm: 30.0, ..Default::default() };
        assert_eq!(f.max_nm(), 10.0);
        f.high_torque_unlocked = true;
        assert_eq!(f.max_nm(), 30.0);
        assert!(f.is_untouched());
    }

    #[test]
    fn only_one_device_gets_the_force() {
        let device = |t| Device { is_ffb_target: t, enabled: true, ..Default::default() };
        let mut c = Config { devices: vec![device(false), device(true), device(true)], ..Default::default() };
        c.make_sane();
        assert_eq!(c.devices.iter().map(|d| d.is_ffb_target).collect::<Vec<_>>(), [false, true, false]);
    }

    #[test]
    fn problems_say_where_to_fix_them() {
        let mut c = Config::parse(VERSION_1).unwrap();
        c.devices[0].enabled = false;
        let places: Vec<_> = c.problems().iter().map(|p| p.place).collect();
        assert_eq!(places, [Place::Devices, Place::Devices]);
        c.devices.clear();
        assert_eq!(c.problems()[0].place, Place::Drive);
    }
}
