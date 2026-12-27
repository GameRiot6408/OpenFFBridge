//! If this program ever crashes, a strong motor may be pulling at that moment. So before anything
//! else, the wheel is let go and the devices are shown to games again.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_EXECUTE_HANDLER, EXCEPTION_POINTERS, SetUnhandledExceptionFilter,
};
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows::core::PCWSTR;

use super::{dinput, hidhide, text};

/// Call this once, before anything that could go wrong.
pub fn prepare(complain: fn(&str)) {
    std::panic::set_hook(Box::new(move |info| {
        rescue(complain, &info.to_string());
        // SAFETY: ends this program.
        let _ = unsafe { TerminateProcess(GetCurrentProcess(), 101) };
    }));
    COMPLAIN.set(complain).ok();
    // SAFETY: the function lives as long as the program.
    unsafe { SetUnhandledExceptionFilter(Some(broken)) };
}

static COMPLAIN: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

/// For mistakes that Windows or a graphics driver notices, not Rust.
unsafe extern "system" fn broken(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows passes a valid record.
    let what = unsafe {
        let record = &*(*info).ExceptionRecord;
        format!("Error {:#010X} in {}", record.ExceptionCode.0, place(record.ExceptionAddress as usize))
    };
    if let Some(complain) = COMPLAIN.get() {
        rescue(*complain, &what);
    }
    EXCEPTION_EXECUTE_HANDLER
}

fn rescue(complain: fn(&str), what: &str) {
    static FIRST: AtomicBool = AtomicBool::new(true);
    if !FIRST.swap(false, SeqCst) {
        // Another thread is already doing this, and ends the program when it is done.
        loop {
            sleep(Duration::from_secs(1));
        }
    }
    dinput::let_go();
    let _ = hidhide::unhide();
    complain(&format!(
        "OpenFFBridge made a mistake and has to close. Your wheel was let go, and games can see your own devices \
         again.\n\nPlease report it at github.com/GameRiot6408/OpenFFBridge/issues (Ctrl + C copies this):\n\n\
         OpenFFBridge {}\n{what}",
        env!("CARGO_PKG_VERSION")
    ));
}

/// An address as a file and the distance from its start, which is the same on every PC.
fn place(address: usize) -> String {
    let (mut module, mut name) = (HMODULE::default(), [0u16; 260]);
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let pointer = PCWSTR(std::ptr::without_provenance(address));
    // SAFETY: with this flag the pointer is only compared, never read.
    unsafe {
        if GetModuleHandleExW(flags, pointer, &mut module).is_err() {
            return format!("{address:#x}");
        }
        GetModuleFileNameW(Some(module), &mut name);
    }
    let name = text(&name);
    format!("{}+{:#x}", name.rsplit('\\').next().unwrap_or_default(), address - module.0 as usize)
}
