//! Windows' device tree: finding devices, restarting them, naming them.

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::GUID;

use super::{Wide, explain, reg, split_list, text};

/// A device that is present right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node(u32);

impl Node {
    pub fn find(instance: &str) -> Option<Self> {
        let name = Wide::new(instance);
        let mut node = 0;
        // SAFETY: `node` and `name` outlive the call.
        let result = unsafe { CM_Locate_DevNodeW(&mut node, name.ptr(), CM_LOCATE_DEVNODE_NORMAL) };
        (result == CR_SUCCESS).then_some(Self(node))
    }

    pub fn child(self) -> Option<Self> {
        let mut node = 0;
        // SAFETY: `node` outlives the call.
        (unsafe { CM_Get_Child(&mut node, self.0, 0) } == CR_SUCCESS).then_some(Self(node))
    }

    pub fn parent(self) -> Option<Self> {
        let mut node = 0;
        // SAFETY: `node` outlives the call.
        (unsafe { CM_Get_Parent(&mut node, self.0, 0) } == CR_SUCCESS).then_some(Self(node))
    }

    pub fn instance(self) -> String {
        let mut name = [0; 256];
        // SAFETY: the buffer is longer than any instance id.
        unsafe { CM_Get_Device_IDW(self.0, &mut name, 0) };
        text(&name)
    }

    /// Whether it works, and Windows' problem code if it does not.
    pub fn state(self) -> (bool, u32) {
        let (mut status, mut problem) = (Default::default(), Default::default());
        // SAFETY: both outlive the call.
        let result = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, self.0, 0) };
        if result == CR_SUCCESS { (status.0 & DN_STARTED.0 != 0, problem.0) } else { (false, 0) }
    }

    /// The drivers that take part in it, such as `\Driver\HidUsb`.
    pub fn drivers(self) -> Vec<String> {
        let mut buffer = [0u16; 1024];
        let mut size = size_of_val(&buffer) as u32;
        let place = buffer.as_mut_ptr().cast();
        // SAFETY: the size matches the buffer.
        let result = unsafe {
            CM_Get_DevNode_PropertyW(self.0, &DEVPKEY_Device_Stack, &mut Default::default(), Some(place), &mut size, 0)
        };
        if result == CR_SUCCESS { split_list(&buffer[..size as usize / 2]) } else { Vec::new() }
    }

    pub fn hardware_ids(self) -> Vec<String> {
        let mut buffer = [0u16; 1024];
        let mut size = size_of_val(&buffer) as u32;
        // SAFETY: the size matches the buffer.
        let result = unsafe {
            CM_Get_DevNode_Registry_PropertyW(
                self.0,
                CM_DRP_HARDWAREID,
                None,
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
                0,
            )
        };
        if result == CR_SUCCESS { split_list(&buffer[..size as usize / 2]) } else { Vec::new() }
    }

    pub fn set_name(self, name: &str) {
        let name = Wide::new(name);
        for key in [DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_DeviceDesc] {
            self.set(&key, DEVPROP_TYPE_STRING, name.bytes());
        }
    }

    pub fn set_bus(self, bus: GUID) {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&bus.data1.to_le_bytes());
        bytes[4..6].copy_from_slice(&bus.data2.to_le_bytes());
        bytes[6..8].copy_from_slice(&bus.data3.to_le_bytes());
        bytes[8..].copy_from_slice(&bus.data4);
        self.set(&DEVPKEY_Device_BusTypeGuid, DEVPROP_TYPE_GUID, &bytes);
    }

    /// Only for looks, so a refusal does not matter.
    fn set(self, key: &DEVPROPKEY, kind: DEVPROPTYPE, value: &[u8]) {
        // SAFETY: the value outlives the call.
        unsafe { CM_Set_DevNode_PropertyW(self.0, key, kind, Some(value), 0) };
    }
}

/// The instance ids of all present devices below one enumerator, such as `HID` or `ROOT`.
pub fn present(enumerator: &str) -> Vec<String> {
    let filter = Wide::new(enumerator);
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut length = 0;
    // SAFETY: first asks for the length, then fills a buffer of that length.
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut length, filter.ptr(), flags) != CR_SUCCESS {
            return Vec::new();
        }
        // Something may be plugged in between the two calls.
        let mut buffer = vec![0u16; length as usize + 1024];
        if CM_Get_Device_ID_ListW(filter.ptr(), &mut buffer, flags) != CR_SUCCESS {
            return Vec::new();
        }
        split_list(&buffer)
    }
}

/// A setting below a device's own "Device Parameters".
pub fn parameter(instance: &str, name: &str) -> Option<u32> {
    reg::Key::open(&parameters(instance))?.u32(name)
}

pub fn set_parameter(instance: &str, name: &str, value: u32) {
    if let Ok(key) = reg::Key::create(&parameters(instance)) {
        let _ = key.set_u32(name, value);
    }
}

/// The same, but never makes a record for a device that Windows has not met yet.
pub fn set_parameter_if_known(instance: &str, name: &str, value: u32) {
    if reg::Key::open(&parameters(instance)).is_some() {
        set_parameter(instance, name, value);
    }
}

fn parameters(instance: &str) -> String {
    format!(r"SYSTEM\CurrentControlSet\Enum\{instance}\Device Parameters")
}

/// A set with one device in it, the way the older setup functions want it.
struct Selection {
    set: HDEVINFO,
    device: SP_DEVINFO_DATA,
}

impl Selection {
    fn new(instance: &str) -> windows::core::Result<Self> {
        let name = Wide::new(instance);
        // SAFETY: the set is destroyed by `Drop`, also if opening the device fails.
        unsafe {
            let mut selection = Self {
                set: SetupDiCreateDeviceInfoList(None, None)?,
                device: SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() },
            };
            SetupDiOpenDeviceInfoW(selection.set, name.ptr(), None, 0, Some(&mut selection.device))?;
            Ok(selection)
        }
    }
}

impl Drop for Selection {
    fn drop(&mut self) {
        // SAFETY: made in `new`, destroyed once.
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.set) };
    }
}

/// Unplugs a device and plugs it back in, in software. Every program that has it open loses it.
///
/// `Ok(false)` means that something refused to let go and Windows wants a restart instead.
pub fn restart(instance: &str) -> Result<bool, String> {
    let failed = explain("Windows could not restart it");
    let selection = Selection::new(instance).map_err(&failed)?;
    let change = SP_PROPCHANGE_PARAMS {
        ClassInstallHeader: SP_CLASSINSTALL_HEADER {
            cbSize: size_of::<SP_CLASSINSTALL_HEADER>() as u32,
            InstallFunction: DIF_PROPERTYCHANGE,
        },
        StateChange: DICS_PROPCHANGE,
        Scope: DICS_FLAG_CONFIGSPECIFIC,
        HwProfile: 0,
    };
    let mut answer =
        SP_DEVINSTALL_PARAMS_W { cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32, ..Default::default() };
    // SAFETY: every structure is of the size it says and outlives the calls.
    unsafe {
        SetupDiSetClassInstallParamsW(
            selection.set,
            Some(&selection.device),
            Some(&change.ClassInstallHeader),
            size_of::<SP_PROPCHANGE_PARAMS>() as u32,
        )
        .map_err(&failed)?;
        SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, selection.set, Some(&selection.device)).map_err(&failed)?;
        SetupDiGetDeviceInstallParamsW(selection.set, Some(&selection.device), &mut answer).map_err(&failed)?;
    }
    Ok(answer.Flags.0 & (DI_NEEDREBOOT.0 | DI_NEEDRESTART.0) == 0)
}

/// Removes a device for good. Only for virtual ones that a crashed program left behind.
pub fn remove(instance: &str) -> Result<(), String> {
    let failed = explain("Windows could not remove it");
    let selection = Selection::new(instance).map_err(&failed)?;
    // SAFETY: the selection outlives the call.
    unsafe { SetupDiCallClassInstaller(DIF_REMOVE, selection.set, Some(&selection.device)) }.map_err(&failed)
}
