//! The real devices, through DirectInput: reading them, and playing force on the wheel.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND};
use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::core::{BOOL, GUID, Interface, PCWSTR};

use super::{Movable, explain, open_device, text};
use crate::core::devices::Found;
use crate::core::mapping::{AXES, POVS, Reading};
use crate::core::mixer::Scaled;
use crate::core::pid::{Kind, SLOTS};
use crate::engine::{Input, Wheel};
use crate::rt::{Signal, now};

/// Every HIDMaestro wheel has a serial number that starts like this. Reading our own wheel, or
/// sending force to it, would be a feedback loop.
const VIRTUAL_SERIAL: &str = "HM-CTL-";

/// Raw axes run from minus to plus this: 16-bit sensors stay exact, finer ones keep their detail.
const SPAN: i32 = 32_767 * 256;
const OPTIONAL: u32 = 0x8000_0000;
const DIENVELOPE_SIZE: u32 = size_of::<DIENVELOPE>() as u32;

/// The wheel that is open for force right now, for [`let_go`].
static IN_USE: Mutex<Option<Movable<IDirectInputDevice8W>>> = Mutex::new(None);
static LET_GO: AtomicBool = AtomicBool::new(false);

fn in_use() -> MutexGuard<'static, Option<Movable<IDirectInputDevice8W>>> {
    IN_USE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Makes the wheel limp until this program ends, whatever its other threads are still up to. For
/// crashes, when nothing else can be relied on any more.
pub fn let_go() {
    LET_GO.store(true, SeqCst);
    // Twice, as another thread may be in the middle of sending something.
    for _ in 0..2 {
        if let Ok(wheel) = IN_USE.try_lock()
            && let Some(device) = &*wheel
        {
            // SAFETY: plain commands. DirectInput does its own locking.
            unsafe {
                let _ = device.0.SendForceFeedbackCommand(DISFFC_STOPALL);
                let _ = device.0.SendForceFeedbackCommand(DISFFC_RESET);
            }
        }
        sleep(Duration::from_millis(5));
    }
}

pub struct DirectInput {
    api: Movable<IDirectInput8W>,
    known: Mutex<HashMap<GUID, Option<Found>>>,
}

impl DirectInput {
    pub fn new() -> Result<Self, String> {
        let mut api: Option<IDirectInput8W> = None;
        // SAFETY: the out pointer matches the interface id.
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null()).map_err(explain("Could not start DirectInput"))?;
            let out = (&raw mut api).cast::<*mut c_void>();
            DirectInput8Create(HINSTANCE(module.0), DIRECTINPUT_VERSION, &IDirectInput8W::IID, out, None)
                .map_err(explain("Could not start DirectInput"))?;
        }
        Ok(Self { api: Movable(api.ok_or("DirectInput is missing.")?), known: Mutex::default() })
    }

    fn attached(&self) -> Vec<DIDEVICEINSTANCEW> {
        unsafe extern "system" fn each(device: *mut DIDEVICEINSTANCEW, list: *mut c_void) -> BOOL {
            // SAFETY: DirectInput passes a valid device, and `list` is the vector below.
            unsafe { (*list.cast::<Vec<DIDEVICEINSTANCEW>>()).push(*device) };
            true.into()
        }
        let mut attached: Vec<DIDEVICEINSTANCEW> = Vec::new();
        // SAFETY: the callback only runs during this call.
        let _ = unsafe {
            self.api.0.EnumDevices(DI8DEVCLASS_GAMECTRL, Some(each), (&raw mut attached).cast(), DIEDFL_ATTACHEDONLY)
        };
        attached
    }

    /// Lists what is plugged in. Details are only read once for each device.
    pub fn scan(&self) -> Vec<Found> {
        let attached = self.attached();
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        known.retain(|guid, _| attached.iter().any(|d| d.guidInstance == *guid));
        attached
            .iter()
            .filter_map(|d| known.entry(d.guidInstance).or_insert_with(|| self.describe(d)).clone())
            .collect()
    }

    /// Where Windows' own functions find a device.
    pub fn path(&self, guid: &GUID) -> Option<String> {
        interface_path(&self.create(guid).ok()?)
    }

    fn create(&self, guid: &GUID) -> windows::core::Result<IDirectInputDevice8W> {
        let mut device = None;
        // SAFETY: plain creation, the out pointer is valid.
        unsafe { self.api.0.CreateDevice(guid, &mut device, None)? };
        device.ok_or_else(windows::core::Error::empty)
    }

    /// Windows numbers all controllers. Two wheels with the same number take the force feedback away
    /// from each other, even in different programs, and that happens to wheels that were never
    /// plugged in together before. Windows only notices and changes it when it lists both.
    fn create_apart(&self, guid: &GUID) -> windows::core::Result<IDirectInputDevice8W> {
        let mut device = self.create(guid)?;
        for _ in 0..50 {
            let attached = self.attached();
            let others = attached.iter().filter(|d| d.guidInstance != *guid);
            let virtual_wheels = others.filter_map(|d| self.create(&d.guidInstance).ok()).filter(|device| {
                // Reading its path needs no rights, and takes less time than anything else about it.
                interface_path(device).as_deref().is_some_and(is_virtual)
            });
            let taken: Vec<Option<u32>> = virtual_wheels.map(|device| number(&device)).collect();
            // What it was before the listing may have changed by it.
            device = self.create(guid)?;
            if !taken.contains(&number(&device)) {
                break;
            }
            sleep(Duration::from_millis(20));
        }
        Ok(device)
    }

    /// `None` for our own virtual wheel.
    fn describe(&self, instance: &DIDEVICEINSTANCEW) -> Option<Found> {
        let product = instance.guidProduct.data1;
        let mut found = Found {
            guid: format!("{:?}", instance.guidInstance).to_lowercase(),
            name: text(&instance.tszInstanceName).trim().to_string(),
            vendor_id: product as u16,
            product_id: (product >> 16) as u16,
            ..Default::default()
        };
        // A device can be busy or half asleep. It is still worth listing by name.
        let Ok(device) = self.create(&instance.guidInstance) else { return Some(found) };
        found.path = interface_path(&device);
        if found.path.as_deref().is_some_and(is_virtual) {
            return None;
        }
        let mut caps = DIDEVCAPS { dwSize: size_of::<DIDEVCAPS>() as u32, ..Default::default() };
        // SAFETY: the structure announces its own size.
        if unsafe { device.GetCapabilities(&mut caps) }.is_ok() {
            found.buttons = caps.dwButtons as usize;
            found.povs = caps.dwPOVs as usize;
            found.force_feedback = caps.dwFlags & DIDC_FORCEFEEDBACK != 0;
        }
        found.axis_mask = axis_mask(&device);
        Some(found)
    }

    pub fn open_input(&self, guid: &str, changed: &Arc<Signal>) -> Option<Box<dyn Input>> {
        let device = self.create(&parse_guid(guid)?).ok()?;
        let axis_mask = axis_mask(&device);
        prepare(&device).ok()?;
        // SAFETY: the signal is kept alive by `RealInput`, which clears the notification first.
        unsafe {
            device.SetCooperativeLevel(HWND::default(), DISCL_BACKGROUND | DISCL_NONEXCLUSIVE).ok()?;
            let _ = device.SetEventNotification(changed.handle());
            device.Acquire().ok()?;
        }
        let mut input = RealInput { device: Movable(device), axis_mask, _changed: changed.clone() };
        // Bluetooth devices can be listed long before they answer.
        input.read()?;
        Some(Box::new(input))
    }

    pub fn open_wheel(&self, guid: &str, window: HWND) -> Result<Box<dyn Wheel>, String> {
        let guid = parse_guid(guid).filter(|_| !LET_GO.load(SeqCst)).ok_or("Your wheel is not connected.")?;
        let device = self.create_apart(&guid).map_err(|_| "Your wheel is not connected.")?;
        prepare(&device).map_err(explain("Could not prepare your wheel"))?;
        // SAFETY: `window` belongs to this process and outlives the wheel.
        unsafe {
            // Windows only allows force feedback to the one program that has the wheel for itself.
            device
                .SetCooperativeLevel(window, DISCL_BACKGROUND | DISCL_EXCLUSIVE)
                .map_err(explain("Could not reserve your wheel for force feedback"))?;
            let _ = set_number(&device, 9 /* auto centre */, 0);
            device.Acquire().map_err(|e| {
                if e.code().0 == DIERR_OTHERAPPHASPRIO {
                    "Another program is using your wheel's force feedback. Close it, or switch on hiding, and it \
                     connects by itself."
                        .to_string()
                } else {
                    explain("Could not take over your wheel")(e)
                }
            })?;
        }
        let axis = force_axis(&device).ok_or("This device has no force feedback motor. Choose your wheel instead.")?;
        // SAFETY: the device is acquired exclusively. Every effect is scaled here, so the wheel's
        // own gain stays at 100%.
        unsafe {
            let _ = set_number(&device, 7 /* force feedback gain */, DI_FFNOMINALMAX);
            let _ = device.SendForceFeedbackCommand(DISFFC_RESET);
            let _ = device.SendForceFeedbackCommand(DISFFC_SETACTUATORSON);
        }
        *in_use() = Some(Movable(device.clone()));
        Ok(Box::new(RealWheel { device: Movable(device), axis, effects: [const { None }; SLOTS + 1], lost: false }))
    }
}

// ------------------------------------------------------------------ Reading

/// What DirectInput fills in for one read, as described by [`prepare`].
#[repr(C)]
#[derive(Clone, Copy)]
struct State {
    axes: [i32; AXES],
    povs: [u32; POVS],
    buttons: [u8; 128],
}

fn prepare(device: &IDirectInputDevice8W) -> windows::core::Result<()> {
    static SLOTS: [GUID; AXES] =
        [GUID_XAxis, GUID_YAxis, GUID_ZAxis, GUID_RxAxis, GUID_RyAxis, GUID_RzAxis, GUID_Slider, GUID_Slider];
    static POV: GUID = GUID_POV;
    let object = |kind: *const GUID, offset: usize, flags: u32| DIOBJECTDATAFORMAT {
        pguid: kind,
        dwOfs: offset as u32,
        dwType: flags | DIDFT_ANYINSTANCE | OPTIONAL,
        dwFlags: 0,
    };
    let axes = (0..AXES).map(|i| object(&SLOTS[i], offset_of!(State, axes) + i * 4, DIDFT_AXIS));
    let povs = (0..POVS).map(|i| object(&POV, offset_of!(State, povs) + i * 4, DIDFT_POV));
    let buttons = (0..128).map(|i| object(std::ptr::null(), offset_of!(State, buttons) + i, DIDFT_BUTTON));
    let mut objects: Vec<DIOBJECTDATAFORMAT> = axes.chain(povs).chain(buttons).collect();
    let mut format = DIDATAFORMAT {
        dwSize: size_of::<DIDATAFORMAT>() as u32,
        dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
        dwFlags: DIDF_ABSAXIS,
        dwDataSize: size_of::<State>() as u32,
        dwNumObjs: objects.len() as u32,
        rgodf: objects.as_mut_ptr(),
    };
    let mut range = DIPROPRANGE { diph: header::<DIPROPRANGE>(), lMin: -SPAN, lMax: SPAN };
    // SAFETY: the format and everything it points to outlive the call, and it matches `State`.
    unsafe {
        device.SetDataFormat(&mut format)?;
        // Not every device has axes, so this may fail.
        let _ = device.SetProperty(property(4 /* range */), &mut range.diph);
    }
    Ok(())
}

struct RealInput {
    device: Movable<IDirectInputDevice8W>,
    axis_mask: u8,
    _changed: Arc<Signal>,
}

impl Input for RealInput {
    fn read(&mut self) -> Option<Reading> {
        let device = &self.device.0;
        let mut state = State { axes: [0; AXES], povs: [u32::MAX; POVS], buttons: [0; 128] };
        // SAFETY: the size and layout are the ones given to SetDataFormat.
        unsafe {
            let _ = device.Poll();
            let mut get = || device.GetDeviceState(size_of::<State>() as u32, (&raw mut state).cast());
            if get().is_err() {
                device.Acquire().ok()?;
                get().ok()?;
            }
        }

        let mut reading = Reading::default();
        for (i, axis) in reading.axes.iter_mut().enumerate() {
            if self.axis_mask >> i & 1 == 1 {
                *axis = (f64::from(state.axes[i]) / f64::from(SPAN)) as f32;
            }
        }
        for (i, button) in state.buttons.iter().enumerate() {
            reading.buttons |= u128::from(button >> 7) << i;
        }
        for (pov, raw) in reading.povs.iter_mut().zip(state.povs) {
            *pov = Some(raw as u16).filter(|angle| *angle != u16::MAX);
        }
        Some(reading)
    }
}

impl Drop for RealInput {
    fn drop(&mut self) {
        // SAFETY: the notification is cleared while the signal is still alive.
        unsafe {
            let _ = self.device.0.Unacquire();
            let _ = self.device.0.SetEventNotification(HANDLE::default());
        }
    }
}

// ------------------------------------------------------------------ Force

struct RealWheel {
    device: Movable<IDirectInputDevice8W>,
    axis: u32,
    /// The game's own, and a last one for the single force when the PC does the mixing.
    effects: [Option<Loaded>; SLOTS + 1],
    lost: bool,
}

struct Loaded {
    effect: Movable<IDirectInputEffect>,
    now: Scaled,
    /// Which "play" is running on the wheel, 0 for none.
    playing: u32,
}

/// The numbers an effect is made of. Boxed together, because `DIEFFECT` only holds pointers.
struct Parameters {
    axis: u32,
    direction: i32,
    envelope: DIENVELOPE,
    constant: DICONSTANTFORCE,
    ramp: DIRAMPFORCE,
    wave: DIPERIODIC,
    condition: DICONDITION,
}

impl Parameters {
    fn new(axis: u32, e: &Scaled) -> Self {
        let micros = |ms: u32| u32::try_from(u64::from(ms) * 1000).unwrap_or(u32::MAX - 1);
        let c = e.condition;
        let env = e.envelope;
        Self {
            axis,
            direction: 1,
            envelope: DIENVELOPE {
                dwSize: DIENVELOPE_SIZE,
                dwAttackLevel: env.map_or(0, |v| v.attack_level as u32),
                dwAttackTime: env.map_or(0, |v| micros(v.attack_ms)),
                dwFadeLevel: env.map_or(0, |v| v.fade_level as u32),
                dwFadeTime: env.map_or(0, |v| micros(v.fade_ms)),
            },
            constant: DICONSTANTFORCE { lMagnitude: e.magnitude },
            ramp: DIRAMPFORCE { lStart: e.ramp_start, lEnd: e.ramp_end },
            wave: DIPERIODIC {
                dwMagnitude: e.magnitude.unsigned_abs(),
                lOffset: e.offset,
                dwPhase: e.phase as u32,
                dwPeriod: micros(e.period_ms).max(1000),
            },
            condition: DICONDITION {
                lOffset: c.offset,
                lPositiveCoefficient: c.positive_coefficient,
                lNegativeCoefficient: c.negative_coefficient,
                dwPositiveSaturation: c.positive_saturation as u32,
                dwNegativeSaturation: c.negative_saturation as u32,
                lDeadBand: c.dead_band,
            },
        }
    }

    /// The result points into `self`.
    fn describe(&mut self, e: &Scaled) -> DIEFFECT {
        let endless = e.duration_ms == 0;
        let (specific, size): (*mut c_void, usize) = if e.kind.is_condition() {
            ((&raw mut self.condition).cast(), size_of::<DICONDITION>())
        } else if e.kind.is_periodic() {
            ((&raw mut self.wave).cast(), size_of::<DIPERIODIC>())
        } else if e.kind == Kind::Ramp {
            ((&raw mut self.ramp).cast(), size_of::<DIRAMPFORCE>())
        } else {
            ((&raw mut self.constant).cast(), size_of::<DICONSTANTFORCE>())
        };
        DIEFFECT {
            dwSize: size_of::<DIEFFECT>() as u32,
            dwFlags: DIEFF_CARTESIAN | DIEFF_OBJECTIDS,
            dwDuration: if endless { u32::MAX } else { e.duration_ms.saturating_mul(1000).min(u32::MAX - 1) },
            dwGain: DI_FFNOMINALMAX,
            dwTriggerButton: DIEB_NOTRIGGER,
            cAxes: 1,
            rgdwAxes: &raw mut self.axis,
            rglDirection: &raw mut self.direction,
            lpEnvelope: if e.envelope.is_some() { &raw mut self.envelope } else { null_mut() },
            cbTypeSpecificParams: size as u32,
            lpvTypeSpecificParams: specific,
            dwStartDelay: e.delay_ms.saturating_mul(1000),
            ..Default::default()
        }
    }
}

/// Which parts of an effect have to go over USB again. A game sends the strength hundreds of times
/// a second and almost never anything else, so this saves every second transfer.
fn changes(old: &Scaled, new: &Scaled) -> u32 {
    let mut flags = 0;
    if old.duration_ms != new.duration_ms {
        flags |= DIEP_DURATION;
    }
    if old.delay_ms != new.delay_ms {
        flags |= DIEP_STARTDELAY;
    }
    if old.envelope != new.envelope {
        flags |= DIEP_ENVELOPE;
    }
    let specific = |e: &Scaled| (e.magnitude, e.offset, e.ramp_start, e.ramp_end, e.phase, e.period_ms, e.condition);
    if old.updates != new.updates || specific(old) != specific(new) {
        flags |= DIEP_TYPESPECIFICPARAMS;
    }
    flags
}

fn effect_id(kind: Kind) -> Option<GUID> {
    Some(match kind {
        Kind::None => return None,
        Kind::Constant => GUID_ConstantForce,
        Kind::Ramp => GUID_RampForce,
        Kind::Square => GUID_Square,
        Kind::Sine => GUID_Sine,
        Kind::Triangle => GUID_Triangle,
        Kind::SawtoothUp => GUID_SawtoothUp,
        Kind::SawtoothDown => GUID_SawtoothDown,
        Kind::Spring => GUID_Spring,
        Kind::Damper => GUID_Damper,
        Kind::Inertia => GUID_Inertia,
        Kind::Friction => GUID_Friction,
    })
}

impl RealWheel {
    fn play(&mut self, slot: usize, e: &Scaled) -> Result<(), String> {
        let Some(id) = effect_id(e.kind).filter(|_| !LET_GO.load(SeqCst)) else { return Ok(()) };
        let result = self.update(slot, &id, e);
        self.check(e.kind.label(), result)
    }

    /// Turns an error into words, and remembers if the wheel is gone.
    fn check(&mut self, what: &str, result: windows::core::Result<()>) -> Result<(), String> {
        const NOT_ACQUIRED: i32 = 0x8007_000C_u32 as i32;
        const NOT_EXCLUSIVE: i32 = 0x8004_0205_u32 as i32;
        result.map_err(|e| {
            self.lost |= e.code() == DIERR_INPUTLOST || matches!(e.code().0, NOT_ACQUIRED | NOT_EXCLUSIVE);
            explain(&format!("The wheel refused a {what} effect"))(e)
        })
    }

    fn update(&mut self, slot: usize, id: &GUID, e: &Scaled) -> windows::core::Result<()> {
        if self.effects[slot].as_ref().is_some_and(|l| l.now.kind != e.kind) {
            self.effects[slot] = None;
        }
        match &mut self.effects[slot] {
            Some(loaded) => {
                let flags = changes(&loaded.now, e);
                if flags != 0 {
                    let mut parameters = Parameters::new(self.axis, e);
                    let mut description = parameters.describe(e);
                    // SAFETY: `parameters` outlives the call.
                    unsafe { loaded.effect.0.SetParameters(&mut description, flags | DIEP_NORESTART)? };
                }
                loaded.now = *e;
            }
            empty @ None => {
                // A stopped effect does not need to be on the wheel yet.
                if !e.running {
                    return Ok(());
                }
                let mut parameters = Parameters::new(self.axis, e);
                let mut description = parameters.describe(e);
                let mut effect = None;
                // SAFETY: `parameters` outlives the call.
                unsafe { self.device.0.CreateEffect(id, &mut description, &mut effect, None)? };
                let effect = Movable(effect.ok_or_else(windows::core::Error::empty)?);
                *empty = Some(Loaded { effect, now: *e, playing: 0 });
            }
        }

        let Some(loaded) = &mut self.effects[slot] else { return Ok(()) };
        // SAFETY: plain calls on a live effect.
        unsafe {
            if !e.running {
                if loaded.playing != 0 {
                    loaded.playing = 0;
                    loaded.effect.0.Stop()?;
                }
            } else if loaded.playing != e.play {
                let times = if e.loops == 255 { u32::MAX } else { u32::from(e.loops.max(1)) };
                loaded.effect.0.Start(times, 0)?;
                loaded.playing = e.play;
            }
        }
        Ok(())
    }
}

impl Wheel for RealWheel {
    fn apply(&mut self, slot: u8, effect: &Scaled) -> Result<(), String> {
        self.play(usize::from(slot), effect)
    }

    fn remove(&mut self, slot: u8) {
        self.effects[usize::from(slot)] = None;
    }

    fn constant(&mut self, force: f64) -> Result<(), String> {
        let magnitude = (force.clamp(-1.0, 1.0) * f64::from(DI_FFNOMINALMAX)).round() as i32;
        self.play(SLOTS, &Scaled::steady(magnitude, now()))
    }

    /// OpenFFBoard takes "stop everything" as "motors off". The effects go on in silence, and new
    /// ones stay silent too, until the motors are on again. Other wheels really stop the effects.
    /// So each one is stopped by itself as well, and then the motors come back on.
    fn stop_all(&mut self) {
        // SAFETY: plain calls on a live device and its effects.
        unsafe {
            let _ = self.device.0.SendForceFeedbackCommand(DISFFC_STOPALL);
            for loaded in self.effects.iter_mut().flatten().filter(|l| l.playing != 0) {
                loaded.playing = 0;
                let _ = loaded.effect.0.Stop();
            }
            let _ = self.device.0.SendForceFeedbackCommand(DISFFC_SETACTUATORSON);
        }
    }

    fn is_alive(&mut self) -> bool {
        let mut state = State { axes: [0; AXES], povs: [0; POVS], buttons: [0; 128] };
        // Acquiring can succeed on an unplugged device, so only a real read counts.
        // SAFETY: the size and layout are the ones given to SetDataFormat.
        let answers = unsafe {
            let _ = self.device.0.Poll();
            self.device.0.GetDeviceState(size_of::<State>() as u32, (&raw mut state).cast()).is_ok()
        };
        answers && !self.lost
    }
}

impl Drop for RealWheel {
    fn drop(&mut self) {
        self.stop_all();
        self.effects = [const { None }; SLOTS + 1];
        *in_use() = None;
        // SAFETY: plain calls on a live device. It is left the way a game leaves it, so the wheel's
        // own centring works again.
        unsafe {
            let _ = self.device.0.SendForceFeedbackCommand(DISFFC_RESET);
            let _ = self.device.0.Unacquire();
        }
    }
}

// ------------------------------------------------------------------ Looking things up

/// DirectInput names its properties by a small number in place of a pointer.
fn property(number: usize) -> *const GUID {
    std::ptr::without_provenance(number)
}

fn header<T>() -> DIPROPHEADER {
    DIPROPHEADER {
        dwSize: size_of::<T>() as u32,
        dwHeaderSize: size_of::<DIPROPHEADER>() as u32,
        dwObj: 0,
        dwHow: DIPH_DEVICE,
    }
}

/// # Safety
/// `number` has to be a property that holds a single number.
unsafe fn set_number(device: &IDirectInputDevice8W, number: usize, value: u32) -> windows::core::Result<()> {
    let mut data = DIPROPDWORD { diph: header::<DIPROPDWORD>(), dwData: value };
    // SAFETY: the structure announces its own size.
    unsafe { device.SetProperty(property(number), &mut data.diph) }
}

fn number(device: &IDirectInputDevice8W) -> Option<u32> {
    let mut data = DIPROPDWORD { diph: header::<DIPROPDWORD>(), dwData: 0 };
    // SAFETY: the structure announces its own size.
    unsafe {
        device.GetProperty(property(15 /* joystick id */), &mut data.diph)
    }
    .ok()
    .map(|()| data.dwData)
}

fn interface_path(device: &IDirectInputDevice8W) -> Option<String> {
    let mut data =
        DIPROPGUIDANDPATH { diph: header::<DIPROPGUIDANDPATH>(), guidClass: GUID::zeroed(), wszPath: [0; 260] };
    // SAFETY: the structure announces its own size.
    unsafe {
        device.GetProperty(property(12 /* path */), &mut data.diph)
    }
    .ok()?;
    Some(text(&data.wszPath)).filter(|path| !path.is_empty())
}

/// Whether a device is made by HIDMaestro's driver.
pub fn is_virtual(path: &str) -> bool {
    let Ok(file) = open_device(path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE) else { return false };
    let mut serial = [0u16; 64];
    // SAFETY: the size matches the buffer.
    let known =
        unsafe { HidD_GetSerialNumberString(file.0, serial.as_mut_ptr().cast(), size_of_val(&serial) as u32) } != 0;
    known && text(&serial).starts_with(VIRTUAL_SERIAL)
}

fn objects(device: &IDirectInputDevice8W, kind: u32) -> Vec<DIDEVICEOBJECTINSTANCEW> {
    unsafe extern "system" fn each(object: *mut DIDEVICEOBJECTINSTANCEW, list: *mut c_void) -> BOOL {
        // SAFETY: DirectInput passes a valid object, and `list` is the vector below.
        unsafe { (*list.cast::<Vec<DIDEVICEOBJECTINSTANCEW>>()).push(*object) };
        true.into()
    }
    let mut list: Vec<DIDEVICEOBJECTINSTANCEW> = Vec::new();
    // SAFETY: the callback only runs during this call.
    let _ = unsafe { device.EnumObjects(Some(each), (&raw mut list).cast(), kind) };
    list
}

/// One bit for each axis slot of a [`Reading`] that the device really has.
fn axis_mask(device: &IDirectInputDevice8W) -> u8 {
    const PLACES: [GUID; 6] = [GUID_XAxis, GUID_YAxis, GUID_ZAxis, GUID_RxAxis, GUID_RyAxis, GUID_RzAxis];
    let mut mask = 0;
    let mut sliders = 0;
    for object in objects(device, DIDFT_AXIS) {
        if let Some(place) = PLACES.iter().position(|p| *p == object.guidType) {
            mask |= 1 << place;
        } else if object.guidType == GUID_Slider && sliders < 2 {
            mask |= 1 << (6 + sliders);
            sliders += 1;
        }
    }
    mask
}

/// The motor to drive. Steering is X, but some wheels only offer another axis.
fn force_axis(device: &IDirectInputDevice8W) -> Option<u32> {
    // Asked for motors only, Windows finds none. They are axes that can push.
    let mut motors = objects(device, DIDFT_AXIS);
    motors.retain(|axis| axis.dwType & DIDFT_FFACTUATOR != 0);
    let steering = motors.iter().find(|m| m.guidType == GUID_XAxis).or(motors.first())?;
    Some(steering.dwType)
}

fn parse_guid(text: &str) -> Option<GUID> {
    let digits: String = text.chars().filter(char::is_ascii_hexdigit).collect();
    (digits.len() == 32).then(|| u128::from_str_radix(&digits, 16).ok().map(GUID::from_u128))?
}
