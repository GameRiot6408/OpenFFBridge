#![windows_subsystem = "windows"]

#[cfg(not(windows))]
fn main() {
    println!("OpenFFBridge is a Windows program.");
}

#[cfg(windows)]
fn main() {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;
    use std::sync::Arc;

    use openffbridge::app::HIDHIDE_IS_NEW;
    use openffbridge::sys::{Handle, backend::Pc, crash};
    use openffbridge::ui;
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;

    // SAFETY: a mutex of our own. It is held until the program ends.
    let (only, runs_already) = unsafe {
        // Never look for libraries in the folder the program was started from.
        let _ = SetDllDirectoryW(w!(""));
        let mutex = CreateMutexW(None, false, w!(r"Local\OpenFFBridge")).map(Handle);
        (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if runs_already && ui::show_running() {
        return;
    }
    crash::prepare(ui::complain);
    // As long as this file is open, no other program can put something else in its place.
    let me = std::env::current_exe().unwrap_or_default();
    let _held = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&me);

    let real = || ui::run(|window| Pc::new(window).map(|pc| Arc::new(pc) as _), ui::settings());
    #[cfg(not(feature = "demo"))]
    let result = real();
    #[cfg(feature = "demo")]
    let result = if std::env::args().any(|a| a == "--demo") {
        use openffbridge::demo::Rig;
        ui::run(|_| Ok(Arc::new(Rig::default())), Rig::settings())
    } else {
        real()
    };

    match result {
        Ok(false) => {}
        Ok(true) => {
            // Otherwise the next one thinks that this one is still there.
            drop(only);
            if Command::new(me).args(std::env::args_os().skip(1)).arg(HIDHIDE_IS_NEW).spawn().is_err() {
                ui::complain("HidHide is installed. Please open OpenFFBridge again.");
            }
        }
        Err(problem) => ui::complain(&format!("OpenFFBridge could not start.\n\n{problem}")),
    }
}
