//! What the engine needs, done with real devices.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsHungAppWindow};

use super::dinput::DirectInput;
use super::maestro::VirtualWheel;
use super::{Movable, hidhide, pnp};
use crate::core::config::{Device, WheelSettings};
use crate::core::devices::{Found, instance_id};
use crate::engine::{self, Input, Wheel};
use crate::rt::Signal;

pub struct Pc {
    controllers: DirectInput,
    window: Movable<HWND>,
    /// The window that was in front while force came in.
    game: AtomicUsize,
}

impl Pc {
    /// Windows gives force feedback only to a program with a window, so one is needed here.
    pub fn new(window: HWND) -> Result<Self, String> {
        Ok(Self { controllers: DirectInput::new()?, window: Movable(window), game: AtomicUsize::new(0) })
    }
}

impl engine::Backend for Pc {
    fn scan(&self) -> Vec<Found> {
        self.controllers.scan()
    }

    fn open_input(&self, guid: &str, changed: &Arc<Signal>) -> Option<Box<dyn Input>> {
        self.controllers.open_input(guid, changed)
    }

    fn open_wheel(&self, guid: &str) -> Result<Box<dyn Wheel>, String> {
        self.controllers.open_wheel(guid, self.window.0)
    }

    fn create_wheel(
        &self,
        settings: &WheelSettings,
        log: &dyn Fn(String),
    ) -> Result<Arc<dyn engine::VirtualWheel>, String> {
        VirtualWheel::create(settings, log).map(|wheel| Arc::new(wheel) as Arc<dyn engine::VirtualWheel>)
    }

    fn hide(&self, devices: &[Device]) -> Result<(), String> {
        let instances: Vec<String> = devices.iter().filter_map(instance).collect();
        hidhide::hide(&instances)?;
        if devices.iter().filter_map(|d| d.instance_path.as_deref()).any(hidhide::is_refused) {
            hidhide::unhide()?;
            return Err("Nothing is hidden, because HidHide does not know OpenFFBridge yet. Close OpenFFBridge and \
                        open it again."
                .into());
        }
        Ok(())
    }

    fn take_back(&self, device: &Device) -> Result<bool, String> {
        let (Some(path), Some(instance)) = (&device.instance_path, instance(device)) else { return Ok(false) };
        if !hidhide::is_open(path) {
            return Ok(false);
        }
        // The same as pulling the plug, so whoever has it open loses it and cannot open it again.
        if pnp::restart(&instance)? { Ok(true) } else { Err("another program does not let go of it.".into()) }
    }

    fn unhide(&self) -> Result<(), String> {
        hidhide::unhide()
    }

    fn is_game_alive(&self, sending: bool) -> bool {
        // SAFETY: only asks. When a game crashes or is left, another window comes to the front.
        let (front, hangs) = unsafe {
            let front = GetForegroundWindow();
            (front.0.addr(), IsHungAppWindow(front).as_bool())
        };
        if sending {
            self.game.store(front, Relaxed);
            return true;
        }
        front != 0 && front == self.game.load(Relaxed) && !hangs
    }
}

fn instance(device: &Device) -> Option<String> {
    device.instance_path.as_deref().and_then(instance_id)
}
