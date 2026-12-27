//! Pretend devices and a pretend game, to work on the interface without a rig on the desk.
//! `cargo run --features demo -- --demo`
//!
//! For filming it, the variable `OPENFFBRIDGE_DEMO` can hold a little script, such as
//! `start@3,force@9`: seconds after the beginning, and which page or what to do then. `brake` opens
//! the brake's settings, `panic` and `fault` crash it, `again` ends it and starts it again.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::core::assign::{Source, rule_for};
use crate::core::config::{Config, Device, WheelSettings};
use crate::core::devices::{Found, OPENFFBOARD};
use crate::core::mapping::{Control, InputKind, Reading};
use crate::core::mixer::Scaled;
use crate::core::pid::{Kind, OPERATION, SET_CONSTANT, SET_EFFECT};
use crate::core::wheel::REPORT_LEN;
use crate::engine::{Backend, Input, Playing, VirtualWheel, Wheel};
use crate::rt::{Signal, now};

/// The step of the script whose time has come.
pub fn next_step(time: f64) -> Option<String> {
    static SCRIPT: Mutex<Option<Vec<(f64, String)>>> = Mutex::new(None);
    let mut script = SCRIPT.lock().ok()?;
    let steps = script.get_or_insert_with(|| {
        let text = std::env::var("OPENFFBRIDGE_DEMO").unwrap_or_default();
        text.split(',')
            .filter_map(|s| s.split_once('@'))
            .filter_map(|(what, at)| Some((time + at.parse::<f64>().ok()?, what.to_string())))
            .collect()
    });
    let due = steps.iter().position(|(at, _)| time >= *at)?;
    Some(steps.remove(due).1)
}

#[derive(Default)]
pub struct Rig {
    hidden: AtomicBool,
}

struct Pretend(usize);
struct Motor;
struct Game {
    begun: AtomicBool,
}

/// A lap on a road that only exists as a few sine waves.
fn steering() -> f64 {
    let t = now();
    0.42 * (t * 0.55).sin() + 0.20 * (t * 1.3 + 1.0).sin() + 0.02 * (t * 9.0).sin()
}

impl Rig {
    fn devices() -> [Found; 3] {
        let device = |guid: &str, name: &str, (vendor_id, product_id): (u16, u16), axis_mask, buttons| Found {
            guid: guid.into(),
            name: name.into(),
            path: Some(format!(r"\\?\hid#{guid}#1#{{demo}}")),
            vendor_id,
            product_id,
            axis_mask,
            buttons,
            povs: 0,
            force_feedback: buttons == 64,
        };
        [
            device("wheel", "FFBoard HID", OPENFFBOARD, 0b1, 64),
            device("pedals", "Arduino Micro", (0x2341, 0x8037), 0b111, 1),
            device("buttons", "ESP32 button box", (0xE502, 0xBBAB), 0, 16),
        ]
    }

    /// Settings with everything assigned, in a place of their own.
    pub fn settings() -> PathBuf {
        let path = std::env::temp_dir().join("OpenFFBridge-demo").join("config.json");
        let mut config = Config::default();
        for found in Self::devices() {
            config.devices.push(Device {
                stable_id: found.guid.clone(),
                name: found.name.clone(),
                instance_path: found.path.clone(),
                last_instance_guid: Some(found.guid.clone()),
                vendor_id: Some(found.vendor_id),
                product_id: Some(found.product_id),
                enabled: true,
                is_ffb_target: found.force_feedback,
                hide_with_hid_hide: true,
            });
        }
        let mut add = |device: &str, name: &str, kind, index, control, target| {
            config.mappings.push(rule_for(Source { slot: 0, kind, index }, device, name, control, target));
        };
        add("wheel", "FFBoard HID", InputKind::Axis, 0, Control::Steering, 0);
        for (index, control) in [(2, Control::Accelerator), (1, Control::Brake), (0, Control::Clutch)] {
            add("pedals", "Arduino Micro", InputKind::Axis, index, control, 0);
        }
        for (index, target) in [12, 13, 0, 1, 2, 3, 4, 5, 6, 7].into_iter().enumerate() {
            add("buttons", "ESP32 button box", InputKind::Button, index, Control::Button, target);
        }
        config.force_feedback.physical_wheel_peak_nm = 12.0;
        config.force_feedback.hard_torque_limit_nm = 12.0;
        config.force_feedback.high_torque_unlocked = true;
        config.force_feedback.reviewed = true;
        let _ = config.save(&path);
        path
    }
}

/// Everything takes about as long as on a real PC.
impl Backend for Rig {
    fn scan(&self) -> Vec<Found> {
        thread::sleep(Duration::from_millis(250));
        Self::devices().to_vec()
    }

    fn open_input(&self, guid: &str, _changed: &Arc<Signal>) -> Option<Box<dyn Input>> {
        Self::devices().iter().position(|d| d.guid == guid).map(|i| Box::new(Pretend(i)) as Box<dyn Input>)
    }

    fn open_wheel(&self, _guid: &str) -> Result<Box<dyn Wheel>, String> {
        thread::sleep(Duration::from_millis(30));
        Ok(Box::new(Motor))
    }

    fn create_wheel(&self, _: &WheelSettings, _: &dyn Fn(String)) -> Result<Arc<dyn VirtualWheel>, String> {
        thread::sleep(Duration::from_millis(60));
        Ok(Arc::new(Game { begun: AtomicBool::new(false) }))
    }

    fn hide(&self, _: &[Device]) -> Result<(), String> {
        thread::sleep(Duration::from_millis(120));
        self.hidden.store(true, Release);
        Ok(())
    }

    fn take_back(&self, _: &Device) -> Result<bool, String> {
        Ok(false)
    }

    fn is_game_alive(&self, _: bool) -> bool {
        true
    }

    fn unhide(&self) -> Result<(), String> {
        self.hidden.store(false, Release);
        Ok(())
    }
}

impl Input for Pretend {
    fn read(&mut self) -> Option<Reading> {
        let (t, mut r) = (now(), Reading::default());
        let wave = |speed: f64, shift: f64| ((t * speed + shift).sin() * 1.6).clamp(-1.0, 1.0);
        match self.0 {
            0 => r.axes[0] = steering() as f32,
            1 => {
                let gas = wave(0.8, 0.0);
                r.axes[2] = gas as f32;
                r.axes[1] = (-1.0 + 1.7 * (-gas).max(0.0).powi(2)) as f32;
                r.axes[0] = if (t * 0.4).fract() > 0.93 { 0.8 } else { -1.0 };
            }
            _ => {
                let turn = (t * 1.4) as u32;
                if (t * 1.4).fract() < 0.35 {
                    r.buttons = 1 << (turn.wrapping_mul(7) % 10);
                }
            }
        }
        Some(r)
    }
}

impl Wheel for Motor {
    fn apply(&mut self, _: u8, _: &Scaled) -> Result<(), String> {
        Ok(())
    }

    fn remove(&mut self, _: u8) {}

    fn constant(&mut self, _: f64) -> Result<(), String> {
        Ok(())
    }

    fn stop_all(&mut self) {}

    fn is_alive(&mut self) -> bool {
        true
    }
}

impl VirtualWheel for Game {
    fn submit(&self, _: &[u8; REPORT_LEN]) {}

    fn receive(&self, seconds: f64, take: &mut dyn FnMut(u8, &[u8])) {
        thread::sleep(Duration::from_secs_f64(seconds.min(0.004)));
        if !self.begun.swap(true, AcqRel) {
            let effect =
                [1, Kind::Constant as u8, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 255, 0xFF, 0x04, 0x28, 0x23, 0, 0, 0, 0, 0, 0];
            take(SET_EFFECT, &effect);
            take(OPERATION, &[1, 1, 1]);
        }
        let force = (-steering() * 1.55 + 0.06 * (now() * 60.0).sin()).clamp(-1.0, 1.0);
        let [low, high] = ((force * 10_000.0) as i16).to_le_bytes();
        take(SET_CONSTANT, &[1, low, high]);
    }

    fn publish(&self, _: Playing) {}
}
