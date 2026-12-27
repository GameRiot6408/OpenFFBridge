//! The virtual wheel. HIDMaestro's driver makes Windows see a USB wheel that is not there. This is
//! a small native client for it, so no helper programs and no .NET are needed.

mod claims;
pub mod driver;
mod shared;

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering::*};
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Devices::DeviceAndDriverInstallation::GUID_BUS_TYPE_USB;
use windows::Win32::Devices::Enumeration::Pnp::*;
use windows::core::{GUID, HRESULT, PCWSTR};

use super::pnp::{self, Node};
use super::{Wide, explain, reg};
use crate::core::config::WheelSettings;
use crate::core::mapping::WheelState;
use crate::core::wheel::{INPUT_REPORT_ID, Identity, REPORT_LEN, descriptor, report};
use crate::engine::{self, Playing};
use crate::rt::{Signal, now};
use claims::{Claims, Turn};
use shared::{Channel, PROTOCOL};

/// The wheel's own name in Windows' device tree. It never changes, so games recognise the wheel
/// again after every start and keep their bindings.
pub const TOKEN: &str = "HM_E434BA842D187C2C";

/// Every device made with HIDMaestro carries this id.
const MARK: &str = r"root\HIDMaestro";
const SETTINGS: &str = r"SOFTWARE\HIDMaestro";

const NOT_INSTALLED: u32 = 28;

pub struct VirtualWheel {
    token: &'static str,
    device: Option<Device>,
    channel: Channel,
    claims: Claims,
}

impl VirtualWheel {
    pub fn create(wheel: &WheelSettings, log: &dyn Fn(String)) -> Result<Self, String> {
        Self::create_as(TOKEN, wheel, log)
    }

    /// Under another name in Windows' device tree, so there can be more than one.
    pub fn create_as(token: &'static str, wheel: &WheelSettings, log: &dyn Fn(String)) -> Result<Self, String> {
        driver::ensure(log)?;
        match Self::plug_in(token, wheel, log) {
            // The driver was there, but Windows could not use it. Bring our own and try once more.
            Err(Failure::Problem(NOT_INSTALLED)) => {
                driver::install(log)?;
                Self::plug_in(token, wheel, log).map_err(Failure::explain)
            }
            result => result.map_err(Failure::explain),
        }
    }

    fn plug_in(token: &'static str, wheel: &WheelSettings, log: &dyn Fn(String)) -> Result<Self, Failure> {
        let taken = clear_leftovers(log);
        let claims = Claims::take(token, &taken)?;
        write_settings(token, wheel, claims.index).map_err(explain("Could not save the virtual wheel's settings"))?;
        let channel = Channel::create(claims.index, tag(token))
            .map_err(explain("Could not prepare the virtual wheel. Restart your PC and try again"))?;
        // The first thing a game reads has to be a wheel at rest.
        channel.submit(&report(&WheelState::default()));

        let mut wheel_device = Self { token, device: None, channel, claims };
        let id = format!("VID_{:04X}&PID_{:04X}", wheel.vendor_id, wheel.product_id);
        let instance = format!(r"SWD\{id}\{token}");
        pnp::set_parameter_if_known(&instance, "ControllerIndex", wheel_device.claims.index);
        {
            let _turn = Turn::at_devices();
            wheel_device.device = Some(Device::create(token, &id, &instance, &wheel.product_string)?);
        }
        pnp::set_parameter(&instance, "ControllerIndex", wheel_device.claims.index);
        wheel_device.claims.note_device(token, &instance);
        let child = wheel_device.wait_until_ready(&instance)?;
        if let Some(parent) = Node::find(&instance) {
            parent.set_bus(GUID_BUS_TYPE_USB);
            parent.set_name(&wheel.product_string);
        }
        child.set_name(&wheel.product_string);
        log(format!("Games now see a {} ({}).", wheel.product_string, child.instance()));
        Ok(wheel_device)
    }

    /// The device is there. Now its driver has to start, and the part that games open has to appear.
    fn wait_until_ready(&self, instance: &str) -> Result<Node, Failure> {
        let deadline = now() + 20.0;
        loop {
            let error = self.channel.driver_error();
            if error != 0 {
                return Err(format!("The virtual wheel's driver did not accept its settings (code {error}).").into());
            }
            let child = Node::find(instance).and_then(Node::child).filter(|child| child.state().0);
            if let (Some(child), Some((oldest, newest))) = (child, self.channel.driver_protocols()) {
                if !(oldest..=newest).contains(&PROTOCOL) {
                    return Err(
                        "Another program installed a newer HIDMaestro driver that this version of OpenFFBridge \
                         does not know. Look for an update of OpenFFBridge."
                            .to_string()
                            .into(),
                    );
                }
                return Ok(child);
            }
            if now() > deadline {
                let problem = Node::find(instance).map_or(0, |node| node.state().1);
                return Err(Failure::Problem(problem));
            }
            sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for VirtualWheel {
    fn drop(&mut self) {
        // The device goes first, while everything its driver reads is still there.
        if let Some(device) = self.device.take() {
            let _turn = Turn::at_devices();
            drop(device);
        }
        let _ = reg::delete(&settings_key(self.claims.index));
        let _ = reg::delete(&format!(r"{SETTINGS}\Identity\{}", self.token));
    }
}

impl engine::VirtualWheel for VirtualWheel {
    fn submit(&self, report: &[u8; REPORT_LEN]) {
        self.channel.submit(report);
    }

    fn receive(&self, seconds: f64, take: &mut dyn FnMut(u8, &[u8])) {
        self.channel.receive(seconds, take);
    }

    fn publish(&self, state: Playing) {
        // The bits of the state report: paused, motors on, safety switch, override, power, playing.
        let flags = u8::from(state.paused)
            | u8::from(state.motors_on) << 1
            | u8::from(state.motors_on) << 4
            | u8::from(state.playing) << 5;
        self.channel.publish(state.effect, flags);
    }
}

enum Failure {
    Text(String),
    /// Windows made the device but could not start it.
    Problem(u32),
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl Failure {
    fn explain(self) -> String {
        let (code, advice) = match self {
            Self::Text(text) => return text,
            Self::Problem(code) => match code {
                0 => return "The virtual wheel did not answer in time. Restart your PC and try again.".into(),
                14 | 21 | 38 | 47 => (code, "Restart your PC and try again."),
                NOT_INSTALLED | 52 => {
                    (code, "Windows did not accept its driver. Security software may have blocked it.")
                }
                _ => (code, "Restart your PC and try again. If it stays like this, please report it."),
            },
        };
        format!("Windows could not start the virtual wheel (code {code}). {advice}")
    }
}

// ------------------------------------------------------------------ The device

/// Exists as long as its handle is open. Windows closes the handle when this program ends, even
/// when it crashes, so a dead wheel is never left behind.
struct Device {
    handle: HSWDEVICE,
    instance: String,
}

// SAFETY: the handle may be closed from any thread.
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

/// What Windows calls back with. Kept for good, as the call may still come after giving up on it.
struct Answer {
    done: Signal,
    result: AtomicI32,
}

unsafe extern "system" fn created(_: HSWDEVICE, result: HRESULT, context: *const c_void, _: PCWSTR) {
    // SAFETY: `Device::create` passes an answer that is never freed.
    let answer = unsafe { &*context.cast::<Answer>() };
    answer.result.store(result.0, Release);
    answer.done.set();
}

impl Device {
    fn create(token: &str, enumerator: &str, instance: &str, name: &str) -> Result<Self, Failure> {
        let answer: &'static Answer =
            Box::leak(Box::new(Answer { done: Signal::default(), result: AtomicI32::new(0) }));
        // Groups the wheel's parts into one entry in Windows' settings.
        let container = GUID::from_u128(0x5a1f_3c0e_9d27_4b6b << 64 | u128::from(tag(token)));
        let (token, name, enumerator_name) = (Wide::new(token), Wide::new(name), Wide::new(enumerator));
        let hardware = Wide::list([&format!(r"root\{enumerator}"), MARK]);
        let info = SW_DEVICE_CREATE_INFO {
            cbSize: size_of::<SW_DEVICE_CREATE_INFO>() as u32,
            pszInstanceId: token.ptr(),
            pszzHardwareIds: hardware.ptr(),
            pContainerId: &container,
            CapabilityFlags: (SWDeviceCapabilitiesSilentInstall.0
                | SWDeviceCapabilitiesNoDisplayInUI.0
                | SWDeviceCapabilitiesDriverRequired.0) as u32,
            pszDeviceDescription: name.ptr(),
            ..Default::default()
        };
        // SAFETY: every string outlives the call and the answer lives for ever.
        let handle = unsafe {
            SwDeviceCreate(
                enumerator_name.ptr(),
                windows::core::w!(r"HTREE\ROOT\0"),
                &info,
                None,
                Some(created),
                Some(std::ptr::from_ref(answer).cast()),
            )
        }
        .map_err(explain("Windows did not make the virtual wheel"))?;
        let device = Self { handle, instance: instance.into() };

        let started = now();
        while !answer.done.wait(0.05) {
            let (works, problem) = Node::find(instance).map_or((false, 0), Node::state);
            if works {
                return Ok(device);
            }
            let waited = now() - started;
            if problem != 0 && waited > 15.0 || waited > 60.0 {
                return Err(Failure::Problem(problem));
            }
        }
        HRESULT(answer.result.load(Acquire)).ok().map_err(explain("Windows could not make the virtual wheel"))?;
        Ok(device)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: made in `create`, closed once.
        unsafe { SwDeviceClose(self.handle) };
        // Windows takes it away in the background. The next wheel can only come once it is gone.
        for _ in 0..500 {
            if Node::find(&self.instance).is_none() {
                break;
            }
            sleep(Duration::from_millis(10));
        }
    }
}

// ------------------------------------------------------------------ Its settings

fn settings_key(index: u32) -> String {
    format!(r"{SETTINGS}\Controller{index}")
}

/// What the driver reads when it starts.
fn write_settings(token: &str, wheel: &WheelSettings, index: u32) -> windows::core::Result<()> {
    reg::Key::create(&format!(r"{SETTINGS}\Identity\{token}"))?.set_u32("ControllerIndex", index)?;

    let descriptor = descriptor();
    let length = (REPORT_LEN + 1) as u32;
    let mut report_id = vec![INPUT_REPORT_ID];
    report_id.extend(length.to_le_bytes());
    report_id.extend(&descriptor);
    // Size, format, and no canned answers to feature reports.
    let no_answers: Vec<u8> = [16u32, 4, 0, 0].iter().flat_map(|n| n.to_le_bytes()).collect();

    reg::delete(&settings_key(index))?;
    let key = reg::Key::create(&settings_key(index))?;
    key.set_u32("VendorId", wheel.vendor_id.into())?;
    key.set_u32("ProductId", wheel.product_id.into())?;
    key.set_u32("VersionNumber", 0x0100)?;
    key.set_u32("FunctionMode", 0)?;
    key.set_u32("AckSignal", 0)?;
    key.set_u32("InputReportByteLength", length)?;
    key.set_bytes("ReportDescriptor", &descriptor)?;
    key.set_bytes("InputReportId", &report_id)?;
    key.set_bytes("CachedInputReportIds", &[])?;
    key.set_bytes("FeatureAnswers", &no_answers)?;
    key.set_text("ProductString", &wheel.product_string)?;
    key.set_text("ManufacturerString", &wheel.manufacturer_string)?;
    key.set_text("DeviceDescription", &wheel.product_string)
}

/// The driver only serves the settings whose owner knows its name. FNV-1a, 64 bit.
fn tag(token: &str) -> u64 {
    token
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .fold(0xCBF2_9CE4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3))
}

/// Removes wheels that version 1 of this program left behind when it crashed. Returns the places
/// that other programs' controllers use.
fn clear_leftovers(log: &dyn Fn(String)) -> Vec<u32> {
    let mut taken = Vec::new();
    for instance in ["ROOT", "SWD"].into_iter().flat_map(pnp::present) {
        let ids = Node::find(&instance).map(Node::hardware_ids).unwrap_or_default();
        if !ids.iter().any(|id| id.eq_ignore_ascii_case(MARK)) {
            continue;
        }
        let token = instance.rsplit('\\').next().unwrap_or_default();
        let is_wheel = Identity::ALL.iter().any(|identity| {
            let id = format!(r"root\VID_{:04X}&PID_{:04X}", identity.vendor_id, identity.product_id);
            ids.iter().any(|other| other.eq_ignore_ascii_case(&id))
        });
        if instance.starts_with(r"ROOT\") && is_wheel && !claims::is_owner_alive(token) {
            let _turn = Turn::at_devices();
            match pnp::remove(&instance) {
                Ok(()) => log("Removed a virtual wheel that an earlier version left behind.".into()),
                Err(problem) => log(format!("An old virtual wheel is still there. {problem}")),
            }
            if Node::find(&instance).is_none() {
                continue;
            }
        }
        taken.extend(pnp::parameter(&instance, "ControllerIndex"));
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tag_is_the_one_the_driver_computes() {
        assert_eq!(tag("HM_0000"), 0x1FD0_4891_6B8D_461F);
    }
}
