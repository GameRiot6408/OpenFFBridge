//! Hiding a device from other programs, with the HidHide that is installed on this PC. Everything
//! is put back afterwards.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use openffbridge::core::devices::instance_id;
use openffbridge::rt::now;
use openffbridge::sys::dinput::DirectInput;
use openffbridge::sys::{hidhide, installer, pnp};

use crate::board::{self, Board};
use crate::game::Game;
use crate::{expect, forget};

/// The pretend OpenFFBoard, and what it is called.
struct Target {
    controllers: DirectInput,
    board: Board,
    guid: String,
    path: String,
    instance: String,
}

impl Target {
    fn plug_in(game: &Game) -> Result<Self, String> {
        let board = Board::plug_in(&|line| println!("      {line}"))?;
        let id = game.wait_for(&Board::settings(), true).ok_or("The pretend OpenFFBoard does not show up.")?;
        let controllers = DirectInput::new()?;
        let path = controllers.path(&id.guidInstance).ok_or("It has no path.")?;
        let instance = instance_id(&path).ok_or("It has no id.")?;
        Ok(Self { controllers, board, guid: format!("{:?}", id.guidInstance), path, instance })
    }

    fn opens(&self) -> bool {
        self.controllers.open_input(&self.guid, &Default::default()).is_some()
    }

    fn hide(&self) -> Result<(), String> {
        let begin = now();
        hidhide::hide(std::slice::from_ref(&self.instance))?;
        println!("      hidden in {:.0} ms", (now() - begin) * 1000.0);
        Ok(())
    }

    fn forget(self) {
        drop(self.board);
        forget(&Board::settings(), board::TOKEN);
    }
}

/// A second program. HidHide knows programs by their path, so it needs another name.
struct Other(PathBuf);

impl Other {
    fn new() -> Result<Self, String> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let other = me.with_file_name("pc_check_other.exe");
        std::fs::copy(me, &other).map_err(|e| e.to_string())?;
        Ok(Self(other))
    }

    fn sees_it(&self) -> bool {
        Command::new(&self.0).arg("--see").status().is_ok_and(|status| status.success())
    }

    fn hold_it(&self) -> Result<Child, String> {
        Command::new(&self.0).arg("--hold").stdout(Stdio::piped()).spawn().map_err(|e| e.to_string())
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Installs HidHide while a device is plugged in, the way it happens to people. This program is older
/// than HidHide then, so afterwards it is a stranger to it.
pub fn install(game: &Game) -> Result<(), String> {
    println!("\nInstalling HidHide");
    let (target, other) = (Target::plug_in(game)?, Other::new()?);
    let result = installer::install_hidhide(&|text, part| {
        if part == 0.0 || part == 1.0 {
            println!("      {text}");
        }
    });
    let state = hidhide::state();
    expect("it is ready", result == Ok(installer::Installed::Ready), format!("{result:?}, {state:?}"));
    if state != hidhide::State::Ready {
        return Ok(());
    }
    expect("another program sees the device", other.sees_it(), &target.instance);
    target.hide()?;
    expect("now it does not, although the device was here first", !other.sees_it(), "");
    expect("this program notices that it is refused as well", hidhide::is_refused(&target.path), "");
    hidhide::unhide()?;
    expect("and that it is let in again", !hidhide::is_refused(&target.path) && target.opens(), "");
    target.forget();
    Ok(())
}

pub fn check(game: &Game) -> Result<(), String> {
    println!("\nHiding");
    if hidhide::state() != hidhide::State::Ready {
        println!("      HidHide is {:?}, so this is left out.", hidhide::state());
        return Ok(());
    }
    let before = hidhide::settings()?;
    println!("      on: {}, {} devices, {} programs", before.on, before.devices.len(), before.programs.len());
    let (target, other) = (Target::plug_in(game)?, Other::new()?);
    expect("another program sees it", other.sees_it(), &target.instance);
    let mut holder = other.hold_it()?;
    let mut said = String::new();
    let _ = holder.stdout.take().map(|out| BufReader::new(out).read_line(&mut said));
    expect("now another program has it open", said.trim() == "open" && hidhide::is_open(&target.path), said.trim());

    target.hide()?;
    expect("another program does not see it", !other.sees_it(), "");
    expect("this one still does", !hidhide::is_refused(&target.path) && target.opens(), "");
    expect("who had it open before still has it", matches!(holder.try_wait(), Ok(None)), "");

    let begin = now();
    let restarted = pnp::restart(&target.instance);
    let took = (now() - begin) * 1000.0;
    expect("it is taken back", restarted == Ok(true), format!("{restarted:?} in {took:.0} ms"));
    let lost = holder.wait().map_err(|e| e.to_string())?;
    expect("the other program lost it, and cannot open it again", lost.success(), lost);
    let begin = now();
    while !target.opens() && now() - begin < 5.0 {
        sleep(Duration::from_millis(10));
    }
    expect("this one can use it again", target.opens(), "");

    hidhide::unhide()?;
    expect("another program sees it again", other.sees_it(), "");
    let after = hidhide::settings()?;
    expect("HidHide is as it was before", after.is_same(&before), format!("{} devices", after.devices.len()));
    target.forget();
    Ok(())
}

/// The other program: is it there? Some lists still name it, but what counts is whether it opens.
pub fn see() -> bool {
    let Some((controllers, guid)) = look() else { return false };
    controllers.open_input(&guid, &Default::default()).is_some()
}

/// The other program: opens it and holds on. Ends well once it has lost it and does not get it back.
pub fn hold() -> bool {
    let Some((controllers, guid)) = look() else { return false };
    let Some(mut input) = controllers.open_input(&guid, &Default::default()) else { return false };
    println!("open");
    let begin = now();
    while input.read().is_some() {
        if now() - begin > 30.0 {
            return false;
        }
        sleep(Duration::from_millis(5));
    }
    drop(input);
    (0..15).all(|_| {
        sleep(Duration::from_millis(100));
        controllers.open_input(&guid, &Default::default()).is_none()
    })
}

fn look() -> Option<(DirectInput, String)> {
    let game = Game::new().ok()?;
    let settings = Board::settings();
    let product = u32::from(settings.product_id) << 16 | u32::from(settings.vendor_id);
    let id = game.list().into_iter().find(|d| d.guidProduct.data1 == product)?;
    Some((DirectInput::new().ok()?, format!("{:?}", id.guidInstance)))
}
