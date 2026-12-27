//! The pretend game: it does with DirectInput what a racing game does.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::thread::sleep;
use std::time::Duration;

use openffbridge::core::config::WheelSettings;
use openffbridge::rt::now;
use openffbridge::sys::dinput::{DirectInput, is_virtual};
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, Interface, PCWSTR, w};

/// An effect the way games fill it in. What the pointers lead to has to outlive its use.
pub fn describe<T>(flags: u32, axes: &mut [u32], direction: &mut [i32], specific: &mut T) -> DIEFFECT {
    DIEFFECT {
        dwSize: size_of::<DIEFFECT>() as u32,
        dwFlags: flags | DIEFF_OBJECTIDS,
        dwDuration: u32::MAX,
        dwGain: DI_FFNOMINALMAX,
        dwTriggerButton: DIEB_NOTRIGGER,
        cAxes: axes.len() as u32,
        rgdwAxes: axes.as_mut_ptr(),
        rglDirection: direction.as_mut_ptr(),
        lpEnvelope: null_mut(),
        cbTypeSpecificParams: size_of::<T>() as u32,
        lpvTypeSpecificParams: std::ptr::from_mut(specific).cast(),
        ..Default::default()
    }
}

pub fn create(
    device: &IDirectInputDevice8W,
    id: &GUID,
    description: &mut DIEFFECT,
) -> Result<IDirectInputEffect, String> {
    let mut effect = None;
    // SAFETY: the description and what it points to outlive the call.
    unsafe { device.CreateEffect(id, description, &mut effect, None) }.map_err(|e| e.to_string())?;
    effect.ok_or("No effect came back.".into())
}

pub struct Game {
    api: IDirectInput8W,
    controllers: DirectInput,
    pub window: HWND,
}

impl Game {
    pub fn new() -> Result<Self, String> {
        let mut api: Option<IDirectInput8W> = None;
        // SAFETY: the out pointer matches the interface, and the window is a plain hidden one.
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
            let instance = HINSTANCE(module.0);
            let out = (&raw mut api).cast::<*mut c_void>();
            DirectInput8Create(instance, DIRECTINPUT_VERSION, &IDirectInput8W::IID, out, None)
                .map_err(|e| e.to_string())?;
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("A pretend game"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )
            .map_err(|e| e.to_string())?;
            Ok(Self { api: api.ok_or("DirectInput is missing.")?, controllers: DirectInput::new()?, window })
        }
    }

    pub fn list(&self) -> Vec<DIDEVICEINSTANCEW> {
        unsafe extern "system" fn each(device: *mut DIDEVICEINSTANCEW, list: *mut c_void) -> BOOL {
            // SAFETY: a valid device, and `list` is the vector below.
            unsafe { (*list.cast::<Vec<DIDEVICEINSTANCEW>>()).push(*device) };
            true.into()
        }
        let mut list: Vec<DIDEVICEINSTANCEW> = Vec::new();
        // SAFETY: the callback only runs during this call.
        let _ = unsafe {
            self.api.EnumDevices(DI8DEVCLASS_GAMECTRL, Some(each), (&raw mut list).cast(), DIEDFL_ATTACHEDONLY)
        };
        list
    }

    /// Waits until this virtual wheel is there, or until it is gone. A real one with the same name may
    /// be plugged in too, and nobody wants to have that pulled around by a check.
    pub fn wait_for(&self, wheel: &WheelSettings, there: bool) -> Option<DIDEVICEINSTANCEW> {
        let product = u32::from(wheel.product_id) << 16 | u32::from(wheel.vendor_id);
        let end = now() + 5.0;
        loop {
            let is_it = |d: &DIDEVICEINSTANCEW| {
                let path = || self.controllers.path(&d.guidInstance);
                d.guidProduct.data1 == product && path().as_deref().is_some_and(is_virtual)
            };
            let found = self.list().into_iter().find(is_it);
            if found.is_some() == there || now() > end {
                return found;
            }
            sleep(Duration::from_millis(20));
        }
    }

    pub fn open(&self, id: &DIDEVICEINSTANCEW) -> Result<IDirectInputDevice8W, String> {
        let mut device = None;
        // SAFETY: plain creation. The format is one button, a game that only wants force.
        unsafe {
            self.api.CreateDevice(&id.guidInstance, &mut device, None).map_err(|e| e.to_string())?;
            let device = device.ok_or("No device came back.")?;
            let mut object = DIOBJECTDATAFORMAT {
                pguid: std::ptr::null(),
                dwOfs: 0,
                dwType: DIDFT_BUTTON | DIDFT_ANYINSTANCE,
                dwFlags: 0,
            };
            let mut format = DIDATAFORMAT {
                dwSize: size_of::<DIDATAFORMAT>() as u32,
                dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
                dwFlags: DIDF_ABSAXIS,
                dwDataSize: 4,
                dwNumObjs: 1,
                rgodf: &mut object,
            };
            device.SetDataFormat(&mut format).map_err(|e| e.to_string())?;
            Ok(device)
        }
    }

    /// The axes that can push.
    pub fn motors(&self, device: &IDirectInputDevice8W) -> Vec<u32> {
        unsafe extern "system" fn each(object: *mut DIDEVICEOBJECTINSTANCEW, list: *mut c_void) -> BOOL {
            // SAFETY: a valid object, and `list` is the vector below.
            unsafe {
                if (*object).dwType & DIDFT_FFACTUATOR != 0 {
                    (*list.cast::<Vec<u32>>()).push((*object).dwType);
                }
            }
            true.into()
        }
        let mut list: Vec<u32> = Vec::new();
        // SAFETY: the callback only runs during this call.
        let _ = unsafe { device.EnumObjects(Some(each), (&raw mut list).cast(), DIDFT_AXIS) };
        // Steering comes first.
        list.sort_unstable();
        list
    }
}
