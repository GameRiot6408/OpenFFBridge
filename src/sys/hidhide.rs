//! Hiding the real devices from games, with Nefarius' HidHide. Talks to its driver directly.

use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, PWSTR, Result as Win};

use super::{Handle, Wide, open_device, pnp, reg, split_list, text};
use crate::core::config::Config;
use crate::core::hiding::{Changes, Settings};

/// `CTL_CODE(32769, function, METHOD_BUFFERED, FILE_READ_DATA)`
const fn code(function: u32) -> u32 {
    32769 << 16 | 1 << 14 | function << 2
}

const PROGRAMS: (u32, u32) = (code(2048), code(2049));
const DEVICES: (u32, u32) = (code(2050), code(2051));
const ON: (u32, u32) = (code(2052), code(2053));
const INVERSE: (u32, u32) = (code(2054), code(2055));
/// Devices on this list are visible again as soon as this program ends, however it ends. Only newer
/// versions of HidHide have it.
const ADD_FOR_NOW: u32 = code(2056);
const CLEAR_FOR_NOW: u32 = code(2057);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    /// Its driver only starts with the next start of Windows.
    RestartNeeded,
    /// Another program, usually HidHide's own window, is using it.
    Busy,
    Missing,
}

pub fn state() -> State {
    #[cfg(feature = "demo")]
    if std::env::args().any(|a| a == "--demo") {
        return State::Ready;
    }
    match Control::open() {
        Ok(_) => State::Ready,
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => State::Busy,
        Err(_) if reg::Key::open(r"SYSTEM\CurrentControlSet\Services\HidHide").is_some() => State::RestartNeeded,
        Err(_) => State::Missing,
    }
}

/// Everything the user can set in HidHide's own window.
pub fn settings() -> Result<Settings, String> {
    Control::open_politely()?.read().map_err(failed)
}

/// Hides devices, given by their instance ids, from every other program.
pub fn hide(devices: &[String]) -> Result<(), String> {
    let control = Control::open_politely()?;
    undo_last(&control).map_err(failed)?;
    for device in devices {
        // It only watches what was plugged in after it was installed. A restart counts as that.
        if !is_watched(device) && (pnp::restart(device) != Ok(true) || !is_watched(device)) {
            return Err("HidHide does not watch your devices yet. Restart your PC once.".into());
        }
    }

    let before = control.read().map_err(failed)?;
    let for_now = control.send(ADD_FOR_NOW, Wide::list(devices).bytes()).is_ok();
    let (wanted, changes) = Changes::plan(&before, &own_name().map_err(failed)?, if for_now { &[] } else { devices });
    // Written first, so a crash half way can still be undone.
    let note = serde_json::to_string(&changes).unwrap_or_default();
    fs::create_dir_all(folder()).and_then(|()| fs::write(note_file(), note)).map_err(|e| format!("HidHide: {e}"))?;

    control.write(&before, &wanted).map_err(failed)?;
    if !control.read().is_ok_and(|now| now.is_same(&wanted)) {
        undo_last(&control).map_err(failed)?;
        return Err("HidHide did not accept the change. Restart your PC and try again.".into());
    }
    Ok(())
}

/// Shows them again. Also cleans up after a crash, so it is called once at every start.
pub fn unhide() -> Result<(), String> {
    if !note_file().exists() && !old_note_file().exists() {
        return Ok(());
    }
    let control = Control::open_politely()?;
    undo_last(&control).map_err(failed)
}

fn is_watched(device: &str) -> bool {
    let drivers = pnp::Node::find(device).map(pnp::Node::drivers).unwrap_or_default();
    // Without a list, it is either not plugged in or this Windows does not tell.
    drivers.is_empty() || drivers.iter().any(|driver| driver.eq_ignore_ascii_case(r"\Driver\HidHide"))
}

fn undo_last(control: &Control) -> Win<()> {
    let _ = control.send(CLEAR_FOR_NOW, &[]);
    for (file, is_old) in [(note_file(), false), (old_note_file(), true)] {
        let Ok(note) = fs::read_to_string(&file) else { continue };
        let now = control.read()?;
        let changes =
            if is_old { Changes::from_version_1(&note, &now) } else { serde_json::from_str::<Changes>(&note).ok() };
        if let Some(changes) = changes {
            control.write(&now, &changes.undo(&now))?;
        }
        let _ = fs::remove_file(&file);
    }
    Ok(())
}

fn folder() -> PathBuf {
    Config::default_path().parent().map(PathBuf::from).unwrap_or_default()
}

fn note_file() -> PathBuf {
    folder().join("hidden.json")
}

fn old_note_file() -> PathBuf {
    folder().join("hidhide-session.json")
}

/// This program the way HidHide names programs, such as `\Device\HarddiskVolume3\…`.
fn own_name() -> Win<String> {
    let mut buffer = [0; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the length matches the buffer.
    unsafe {
        QueryFullProcessImageNameW(GetCurrentProcess(), PROCESS_NAME_NATIVE, PWSTR(buffer.as_mut_ptr()), &mut length)?;
    }
    Ok(text(&buffer))
}

fn failed(error: Error) -> String {
    super::explain("HidHide did not do what it was asked")(error)
}

/// Its driver. Only one program can have it open at a time.
struct Control(Handle);

impl Control {
    fn open() -> Win<Self> {
        open_device(r"\\.\HidHide", GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).map(Self)
    }

    /// Closes HidHide's own window if that is in the way.
    fn open_politely() -> Result<Self, String> {
        for attempt in 0..30 {
            match Self::open() {
                Ok(control) => return Ok(control),
                Err(e) if e.code() != ERROR_ACCESS_DENIED.to_hresult() => break,
                Err(_) => {}
            }
            if attempt == 2 {
                close_client();
            }
            sleep(Duration::from_millis(100));
        }
        Err(match state() {
            State::Missing => "HidHide is not installed. You can install it on the Devices page.",
            State::RestartNeeded => "HidHide's driver is not running yet. Restart your PC once.",
            _ => "Another program is using HidHide. Close its window and start the bridge again.",
        }
        .into())
    }

    fn send(&self, code: u32, input: &[u8]) -> Win<()> {
        let pointer = (!input.is_empty()).then_some(input.as_ptr().cast());
        // SAFETY: the length matches the buffer.
        unsafe { DeviceIoControl(self.0.0, code, pointer, input.len() as u32, None, 0, Some(&mut 0), None) }
    }

    fn flag(&self, code: u32) -> Win<bool> {
        let mut flag = 0u8;
        let place = std::ptr::from_mut(&mut flag).cast();
        // SAFETY: the answer is one byte.
        unsafe { DeviceIoControl(self.0.0, code, None, 0, Some(place), 1, Some(&mut 0), None)? };
        Ok(flag != 0)
    }

    fn list(&self, code: u32) -> Win<Vec<String>> {
        let mut size = 0;
        // SAFETY: first asks for the size, then fills a buffer of that size.
        unsafe {
            DeviceIoControl(self.0.0, code, None, 0, None, 0, Some(&mut size), None)?;
            let mut list = vec![0u16; size as usize / 2];
            let place = list.as_mut_ptr().cast();
            DeviceIoControl(self.0.0, code, None, 0, Some(place), size, Some(&mut size), None)?;
            Ok(split_list(&list))
        }
    }

    fn read(&self) -> Win<Settings> {
        Ok(Settings {
            on: self.flag(ON.0)?,
            inverse: self.flag(INVERSE.0)?,
            devices: self.list(DEVICES.0)?,
            programs: self.list(PROGRAMS.0)?,
        })
    }

    /// Hides last and shows first, so no game gets a glimpse of a half-made change.
    fn write(&self, now: &Settings, wanted: &Settings) -> Win<()> {
        if !wanted.on && now.on {
            self.send(ON.1, &[0])?;
        }
        if wanted.programs != now.programs {
            self.send(PROGRAMS.1, Wide::list(&wanted.programs).bytes())?;
        }
        if wanted.inverse != now.inverse {
            self.send(INVERSE.1, &[wanted.inverse.into()])?;
        }
        if wanted.devices != now.devices {
            self.send(DEVICES.1, Wide::list(&wanted.devices).bytes())?;
        }
        if wanted.on && !now.on {
            self.send(ON.1, &[1])?;
        }
        Ok(())
    }
}

/// Asks HidHide's settings window to close, the way its X does.
fn close_client() {
    unsafe extern "system" fn visit(window: HWND, _: LPARAM) -> BOOL {
        let mut process = 0;
        let mut name = [0; 520];
        let mut length = name.len() as u32;
        // SAFETY: only asks about a window and its program. The length matches the buffer.
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
            if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).map(Handle) {
                let place = PWSTR(name.as_mut_ptr());
                let known = QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, place, &mut length).is_ok();
                if known && text(&name).to_lowercase().ends_with(r"\hidhideclient.exe") {
                    let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        true.into()
    }
    // SAFETY: the callback only uses its own data.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(0)) };
}

/// Whether some program, this one included, has a device open right now. On newer versions of
/// Windows its own Explorer always does.
pub fn is_open(path: &str) -> bool {
    // Asking for it alone fails if anybody has it already. It is closed again at once.
    let alone = open_device(path, GENERIC_READ.0, FILE_SHARE_NONE);
    alone.is_err_and(|e| e.code() == ERROR_SHARING_VIOLATION.to_hresult())
}

/// Whether this program cannot open a device either. HidHide learns the name of a program when that
/// starts, so one that was open before HidHide was installed stays a stranger to it.
pub fn is_refused(path: &str) -> bool {
    let result = open_device(path, GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE);
    result.is_err_and(|e| e.code() == ERROR_ACCESS_DENIED.to_hresult())
}
