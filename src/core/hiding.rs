//! What to change in HidHide so games only see the virtual wheel, and how to undo exactly that.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Everything HidHide is set to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub on: bool,
    /// The list of programs names the ones that may *not* see hidden devices.
    pub inverse: bool,
    pub devices: Vec<String>,
    pub programs: Vec<String>,
}

/// The changes made for one session. Saved before they are made, so a crash can be cleaned up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Changes {
    pub devices: Vec<String>,
    pub programs: Vec<String>,
    pub was_off: bool,
    pub was_inverse: bool,
}

impl Settings {
    /// The same settings, whatever the order and the case. HidHide sorts its lists.
    pub fn is_same(&self, other: &Self) -> bool {
        let same = |a: &[String], b: &[String]| a.iter().all(|x| has(b, x)) && b.iter().all(|x| has(a, x));
        self.on == other.on
            && self.inverse == other.inverse
            && same(&self.devices, &other.devices)
            && same(&self.programs, &other.programs)
    }
}

impl Changes {
    /// Hides `devices` from every program except `program`. What the user has set up stays.
    pub fn plan(now: &Settings, program: &str, devices: &[String]) -> (Settings, Self) {
        let new: Vec<String> = devices.iter().filter(|d| !has(&now.devices, d)).cloned().collect();
        let program = if !now.inverse && has(&now.programs, program) { vec![] } else { vec![program.to_string()] };
        // Turned round, the user's list would lock out the very programs it names.
        let known = if now.inverse { vec![] } else { now.programs.clone() };
        let wanted = Settings {
            on: true,
            inverse: false,
            devices: [now.devices.clone(), new.clone()].concat(),
            programs: [known, program.clone()].concat(),
        };
        let kept = if now.inverse { now.programs.clone() } else { program };
        (wanted, Self { devices: new, programs: kept, was_off: !now.on, was_inverse: now.inverse })
    }

    pub fn undo(&self, now: &Settings) -> Settings {
        let without = |list: &[String], remove: &[String]| -> Vec<String> {
            list.iter().filter(|x| !has(remove, x)).cloned().collect()
        };
        Settings {
            on: now.on && !self.was_off,
            inverse: now.inverse || self.was_inverse,
            devices: without(&now.devices, &self.devices),
            programs: if self.was_inverse { self.programs.clone() } else { without(&now.programs, &self.programs) },
        }
    }

    /// Version 1 kept its own file. It named programs as `C:\…`, HidHide names them by volume.
    pub fn from_version_1(text: &str, now: &Settings) -> Option<Self> {
        let old: Value = serde_json::from_str(text).ok()?;
        let list = |key: &str| -> Vec<String> {
            old[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
        };
        let programs = list("Apps")
            .iter()
            .filter_map(|app| app.split_once(':').map(|(_, path)| path.to_lowercase()))
            .filter_map(|path| now.programs.iter().find(|p| p.to_lowercase().ends_with(&path)).cloned())
            .collect();
        Some(Self {
            devices: list("HiddenPaths"),
            programs,
            was_off: !old["PreviousActive"].as_bool().unwrap_or(true),
            was_inverse: false,
        })
    }
}

fn has(list: &[String], item: &str) -> bool {
    list.iter().any(|x| x.eq_ignore_ascii_case(item))
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = r"\Device\HarddiskVolume3\Apps\OpenFFBridge.exe";
    const PEDALS: &str = r"HID\VID_2341&PID_8037&MI_02\7&1&0&0000";
    const WHEEL: &str = r"HID\VID_1209&PID_FFB0\7&2&0&0000";

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn hiding_and_undoing_leaves_the_users_own_settings_alone() {
        let before = Settings {
            devices: list(&["HID\\SOMETHING\\1", &PEDALS.to_lowercase()]),
            programs: list(&["\\Device\\HarddiskVolume3\\ds4.exe"]),
            ..Default::default()
        };
        let (wanted, changes) = Changes::plan(&before, APP, &list(&[PEDALS, WHEEL]));
        assert!(wanted.on && wanted.programs.len() == 2);
        assert_eq!(changes.devices, [WHEEL], "the pedals were hidden already, so they stay hidden");
        assert!(changes.undo(&wanted).is_same(&before));
    }

    #[test]
    fn a_list_that_works_the_other_way_round_is_put_back() {
        let before = Settings { on: true, inverse: true, programs: list(&["game.exe"]), ..Default::default() };
        let (wanted, changes) = Changes::plan(&before, APP, &list(&[WHEEL]));
        assert_eq!((wanted.inverse, wanted.programs.clone()), (false, list(&[APP])));
        assert!(changes.undo(&wanted).is_same(&before));
    }

    #[test]
    fn nothing_is_added_twice() {
        let before = Settings { on: true, programs: list(&[&APP.to_uppercase()]), ..Default::default() };
        let (wanted, changes) = Changes::plan(&before, APP, &[]);
        assert!(wanted.is_same(&before));
        assert_eq!(changes, Changes::default());
    }

    #[test]
    fn a_crashed_version_1_can_be_cleaned_up() {
        let old = r#"{"CliPath":"C:\\x\\HidHideCLI.exe","PreviousActive":false,
            "HiddenPaths":["HID\\VID_1209&PID_FFB0\\7&2&0&0000"],"Apps":["C:\\Apps\\OpenFFBridge.exe"]}"#;
        let now = Settings { on: true, inverse: false, devices: list(&[WHEEL]), programs: list(&[APP]) };
        let changes = Changes::from_version_1(old, &now).unwrap();
        assert_eq!(changes.undo(&now), Settings::default());
    }
}
