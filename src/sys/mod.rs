//! Everything that talks to Windows.

pub mod backend;
pub mod crash;
pub mod dinput;
pub mod flatshift_addon;
pub mod hidhide;
pub mod installer;
pub mod maestro;
pub mod pnp;
pub mod reg;
pub mod telemetry;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE, OPEN_EXISTING};
use windows::core::PCWSTR;

/// Text the way Windows wants it. Keep it alive while a pointer to it is in use.
pub struct Wide(Vec<u16>);

impl Wide {
    pub fn new(text: impl AsRef<std::ffi::OsStr>) -> Self {
        use std::os::windows::ffi::OsStrExt;
        Self(text.as_ref().encode_wide().chain([0]).collect())
    }

    /// Several strings, each ended by a zero, with another zero at the end.
    pub fn list<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Self {
        let mut all: Vec<u16> = Vec::new();
        for item in items {
            all.extend(item.as_ref().encode_utf16());
            all.push(0);
        }
        if all.is_empty() {
            all.push(0);
        }
        all.push(0);
        Self(all)
    }

    pub fn ptr(&self) -> PCWSTR {
        PCWSTR(self.0.as_ptr())
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: any u16 is two valid bytes, and the slice covers exactly the vector.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast(), self.0.len() * 2) }
    }
}

/// Reads text up to its first zero.
pub fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// Splits what [`Wide::list`] builds.
pub fn split_list(buffer: &[u16]) -> Vec<String> {
    buffer.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// Such as "Windows 25H2 (26200.1234)".
pub fn windows_version() -> String {
    let key = reg::Key::open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let part = |name: &str| key.as_ref().and_then(|k| k.text(name)).unwrap_or_default();
    let update = key.as_ref().and_then(|k| k.u32("UBR")).unwrap_or_default();
    let version = format!("Windows {} ({}.{update})", part("DisplayVersion"), part("CurrentBuild"));
    // Before 2020 it had no such name.
    version.replace("  ", " ")
}

/// A handle that is closed when it goes out of scope.
#[derive(Debug)]
pub struct Handle(pub HANDLE);

// SAFETY: kernel handles may be used and closed from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: nobody else closes this handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Opens a device by its path. Without any `access` it can still be asked for its name.
fn open_device(path: &str, access: u32, share: FILE_SHARE_MODE) -> windows::core::Result<Handle> {
    let path = Wide::new(path);
    // SAFETY: the path outlives the call.
    unsafe { CreateFileW(path.ptr(), access, share, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None) }.map(Handle)
}

/// "What went wrong", with Windows' own words behind it.
pub fn explain(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| {
        let message = e.message();
        let message = message.trim().trim_end_matches('.');
        if message.is_empty() {
            format!("{what} (error {:#010X}).", e.code().0)
        } else {
            format!("{what}: {message} ({:#010X}).", e.code().0)
        }
    }
}

/// Lets a COM object move to another thread. DirectInput objects allow that: they lock themselves.
pub struct Movable<T>(pub T);

// SAFETY: only used for DirectInput interfaces, which may be called from any thread.
unsafe impl<T> Send for Movable<T> {}
unsafe impl<T> Sync for Movable<T> {}
