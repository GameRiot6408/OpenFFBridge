//! The pretend OpenFFBoard: a second virtual wheel that plays the part of the real one. It does
//! what OpenFFBoard's firmware does with each command (`HidFFB.cpp`), including the odd bits.

use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use openffbridge::core::config::WheelSettings;
use openffbridge::core::mapping::WheelState;
use openffbridge::core::pid::*;
use openffbridge::core::wheel::report;
use openffbridge::engine::VirtualWheel as _;
use openffbridge::rt::{Signal, now};
use openffbridge::sys::maestro::VirtualWheel;

/// Its name in Windows' device tree.
pub const TOKEN: &str = "HM_0FFB0A4D0FFB0A4D";

pub struct Board {
    wheel: Arc<VirtualWheel>,
    firmware: Arc<Mutex<Firmware>>,
    /// Set whenever a new strength arrived.
    pub updated: Arc<Signal>,
    unplugged: Arc<AtomicBool>,
    usb: Option<JoinHandle<()>>,
}

impl Board {
    pub fn settings() -> WheelSettings {
        WheelSettings {
            preset_id: "test".into(),
            // Set aside for tests by pid.codes.
            vendor_id: 0x1209,
            product_id: 0x0001,
            product_string: "Pretend OpenFFBoard".into(),
            manufacturer_string: "OpenFFBridge".into(),
            ..Default::default()
        }
    }

    pub fn plug_in(log: &dyn Fn(String)) -> Result<Self, String> {
        let wheel = Arc::new(VirtualWheel::create_as(TOKEN, &Self::settings(), log)?);
        let firmware = Arc::new(Mutex::new(Firmware::default()));
        let (updated, unplugged) = (Arc::new(Signal::default()), Arc::new(AtomicBool::new(false)));
        let usb = {
            let (wheel, firmware) = (wheel.clone(), firmware.clone());
            let (updated, unplugged) = (updated.clone(), unplugged.clone());
            thread::spawn(move || {
                openffbridge::rt::raise_thread_priority();
                while !unplugged.load(Acquire) {
                    wheel.receive(0.02, &mut |id, data| {
                        firmware.lock().unwrap().command(id, data, now());
                        if id == SET_CONSTANT {
                            updated.set();
                        }
                    });
                }
            })
        };
        Ok(Self { wheel, firmware, updated, unplugged, usb: Some(usb) })
    }

    pub fn turn(&self, steering: f64) {
        self.wheel.submit(&report(&WheelState { steering, ..Default::default() }));
    }

    pub fn firmware(&self) -> MutexGuard<'_, Firmware> {
        self.firmware.lock().unwrap()
    }

    /// What its motor does right now, where 10,000 is all it has.
    pub fn force(&self) -> i32 {
        self.firmware().force(now())
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.unplugged.store(true, Release);
        if let Some(usb) = self.usb.take() {
            let _ = usb.join();
        }
    }
}

#[derive(Default)]
pub struct Firmware {
    /// Off, nothing plays. "Stop all effects" only switches this off, and setting up any effect
    /// switches it on again, together with everything that was still running.
    pub active: bool,
    pub plays: Vec<Play>,
    /// Understands the numbers. Starting and stopping is done here.
    pub numbers: Decoder,
}

#[derive(Clone, Copy)]
pub struct Play {
    pub slot: u8,
    pub duration: u16,
    running: bool,
    started: f64,
}

impl Firmware {
    fn play(&mut self, slot: u8) -> &mut Play {
        if !self.plays.iter().any(|p| p.slot == slot) {
            self.plays.push(Play { slot, duration: 0, running: false, started: 0.0 });
        }
        self.plays.iter_mut().find(|p| p.slot == slot).expect("just made")
    }

    fn command(&mut self, id: u8, data: &[u8], now: f64) {
        self.numbers.report(id, data, now);
        match (id, data) {
            (SET_EFFECT, [slot, _, low, high, ..]) => {
                self.play(*slot).duration = u16::from_le_bytes([*low, *high]);
                self.active = true;
            }
            (OPERATION, [slot, 3, ..]) => self.play(*slot).running = false,
            (OPERATION, [slot, solo, ..]) => {
                if *solo == 2 {
                    self.plays.iter_mut().for_each(|p| p.running = false);
                }
                let play = self.play(*slot);
                (play.running, play.started) = (true, now);
            }
            (BLOCK_FREE, [slot, ..]) => self.plays.retain(|p| p.slot != *slot),
            (DEVICE_CONTROL, [1 | 6, ..]) => self.active = true,
            (DEVICE_CONTROL, [command, ..]) => {
                self.active = false;
                if *command == 4 {
                    self.plays.clear();
                }
            }
            _ => {}
        }
    }

    /// Whether an effect with this duration goes on until somebody stops it.
    pub fn is_endless(play: &Play) -> bool {
        matches!(play.duration, 0 | 0x7FFF | 0xFFFF)
    }

    fn force(&self, now: f64) -> i32 {
        if !self.active {
            return 0;
        }
        let over = |p: &Play| !Self::is_endless(p) && now - p.started > f64::from(p.duration) / 1000.0;
        let steady = self.plays.iter().filter(|p| p.running && !over(p)).filter_map(|p| self.numbers.effect(p.slot));
        let sum: f64 = steady
            .filter(|e| e.kind == Kind::Constant)
            .map(|e| f64::from(e.magnitude) * e.direction * e.gain * self.numbers.device_gain())
            .sum();
        sum.round() as i32
    }

    pub fn is_playing(&self) -> bool {
        self.active && self.plays.iter().any(|p| p.running)
    }
}
