//! Tries the bridge on a real PC, without touching any real device. A pretend game drives with the
//! virtual wheel, and a pretend OpenFFBoard stands in for the motor, so everything in between is
//! checked with Windows' own DirectInput: controls, force, safety, unplugging, delays.
//!
//! `cargo run --release --example pc_check`, as administrator. Ends with code 1 if anything is off.
//! `--install-hidhide` installs HidHide and checks only that. `--look` only tells what is plugged in.

#[cfg(windows)]
mod board;
#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod game;
#[cfg(windows)]
mod hiding;
#[cfg(windows)]
mod wheel;

#[cfg(not(windows))]
fn main() {
    println!("This needs Windows.");
}

#[cfg(windows)]
fn main() {
    use openffbridge::sys::{hidhide, maestro::driver};
    // Some checks need a second program, and this one plays that part as well.
    let other = |what: &str| std::env::args().any(|a| a == what);
    let end = |ok: bool| std::process::exit(i32::from(!ok));
    if other("--game") {
        let result = bridge::be_a_game();
        if let Err(problem) = &result {
            println!("      The game says: {problem}");
        }
        end(result.is_ok());
    }
    if other("--see") {
        end(hiding::see());
    }
    if other("--hold") {
        end(hiding::hold());
    }

    openffbridge::sys::crash::prepare(|text| println!("{text}"));
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(300));
        println!("\nNOT RIGHT: it hangs.");
        std::process::exit(2);
    });
    println!("OpenFFBridge {} on {}", env!("CARGO_PKG_VERSION"), openffbridge::sys::windows_version());
    println!("HidHide: {:?}", hidhide::state());
    println!("Driver installed before: {}", driver::is_installed());
    let result = game::Game::new().and_then(|game| {
        // HidHide only knows programs that were started after it, so this is a run of its own.
        if other("--install-hidhide") {
            return hiding::install(&game);
        }
        plugged_in(&game)?;
        if other("--look") {
            return Ok(());
        }
        wheel::check(&game)?;
        bridge::check(&game)?;
        hiding::check(&game)
    });
    if let Err(problem) = result {
        expect("the whole check", false, problem);
    }
    let failed = FAILED.load(std::sync::atomic::Ordering::Relaxed);
    match failed {
        0 => println!("\nEverything works."),
        n => println!("\nNOT RIGHT: {n}, see above."),
    }
    std::process::exit(i32::from(failed != 0));
}

/// Only looks, the way a game does. Helpful in reports about devices that are not found or not hidden.
#[cfg(windows)]
fn plugged_in(game: &game::Game) -> Result<(), String> {
    use openffbridge::sys::{dinput::DirectInput, hidhide, text};

    println!("\nPlugged in");
    let controllers = DirectInput::new()?;
    for d in game.list() {
        let path = controllers.path(&d.guidInstance).unwrap_or_default();
        let (product, vendor) = (d.guidProduct.data1 >> 16, d.guidProduct.data1 & 0xFFFF);
        let open = if hidhide::is_open(&path) { ", in use" } else { "" };
        let hidden = if hidhide::is_refused(&path) { ", hidden from this program" } else { "" };
        println!("      {} ({vendor:04X}:{product:04X}){open}{hidden}", text(&d.tszInstanceName));
        println!("        {path}");
    }
    println!("    Of these, the bridge uses");
    for d in controllers.scan() {
        let (axes, force) = (d.axis_mask, if d.force_feedback { "force feedback" } else { "no force" });
        println!("      {}: axes {axes:08b}, {} buttons, {} D-pads, {force}", d.name, d.buttons, d.povs);
    }
    Ok(())
}

#[cfg(windows)]
static FAILED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(windows)]
fn expect(what: &str, ok: bool, detail: impl std::fmt::Display) {
    println!("  [{}] {what}: {detail}", if ok { "ok" } else { "FAILED" });
    if !ok {
        FAILED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Windows remembers every device it ever saw. These ones will not come back.
#[cfg(windows)]
fn forget(settings: &openffbridge::core::config::WheelSettings, token: &str) {
    let id = format!(r"SWD\VID_{:04X}&PID_{:04X}\{token}", settings.vendor_id, settings.product_id);
    let _ = openffbridge::sys::pnp::remove(&id);
}

/// The middle and the slowest one in a hundred, in milliseconds.
#[cfg(windows)]
fn times(mut all: Vec<f64>) -> (f64, f64) {
    all.sort_by(f64::total_cmp);
    let at = |part: f64| all.get((all.len() as f64 * part) as usize).map_or(f64::NAN, |t| t * 1000.0);
    (at(0.5), at(0.99))
}
