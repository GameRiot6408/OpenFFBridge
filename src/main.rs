#![windows_subsystem = "windows"]

#[cfg(not(windows))]
fn main() {
    println!("OpenFFBridge is a Windows program.");
}

#[cfg(windows)]
fn main() {
    use std::sync::Arc;

    use openffbridge::sys::{Handle, backend::Pc, crash};
    use openffbridge::ui;
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;

    // SAFETY: a mutex of our own. It is held until the program ends.
    let (_only, runs_already) = unsafe {
        // Never look for libraries in the folder the program was started from.
        let _ = SetDllDirectoryW(w!(""));
        let mutex = CreateMutexW(None, false, w!(r"Local\OpenFFBridge")).map(Handle);
        (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if runs_already && ui::show_running() {
        return;
    }
    crash::prepare(ui::complain);

    #[cfg(feature = "demo")]
    if std::env::args().any(|a| a == "--demo") {
        let rig = openffbridge::demo::Rig::default();
        if let Err(problem) = ui::run(|_| Ok(Arc::new(rig)), openffbridge::demo::Rig::settings()) {
            ui::complain(&problem);
        }
        return;
    }

    let result = ui::run(|window| Pc::new(window).map(|pc| Arc::new(pc) as _), ui::settings());
    if let Err(problem) = result {
        ui::complain(&format!("OpenFFBridge could not start.\n\n{problem}"));
    }
}
