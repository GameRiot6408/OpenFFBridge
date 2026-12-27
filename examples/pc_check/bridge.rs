//! All the way: a pretend game, the virtual MOZA, the running bridge, and a pretend OpenFFBoard.

use std::cell::Cell;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;

use openffbridge::core::assign::{Source, rule_for};
use openffbridge::core::config::{Config, Device, ForceEngine, WheelSettings};
use openffbridge::core::devices::Found;
use openffbridge::core::mapping::{Control, InputKind};
use openffbridge::core::pid::Kind;
use openffbridge::engine::{Backend, Engine, Input, Notice, Status, VirtualWheel, Wheel};
use openffbridge::rt::{Signal, now};
use openffbridge::sys::backend::Pc;
use openffbridge::sys::dinput::DirectInput;
use openffbridge::sys::{Movable, hidhide};
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::core::GUID;

use crate::board::{self, Board, Firmware};
use crate::game::{Game, create, describe};
use crate::{expect, forget, times};

/// The real thing, except that the only device plugged in is the pretend OpenFFBoard.
struct Desk {
    pc: Pc,
    controllers: DirectInput,
    game: Mutex<Movable<Game>>,
    crashed: Arc<AtomicBool>,
}

impl Backend for Desk {
    fn scan(&self) -> Vec<Found> {
        let settings = Board::settings();
        let product = u32::from(settings.product_id) << 16 | u32::from(settings.vendor_id);
        let all = self.game.lock().unwrap().0.list();
        let board = all.iter().find(|d| d.guidProduct.data1 == product);
        board.map(|d| found(&settings, &self.controllers, &d.guidInstance)).into_iter().collect()
    }

    fn open_input(&self, guid: &str, changed: &Arc<Signal>) -> Option<Box<dyn Input>> {
        self.pc.open_input(guid, changed)
    }

    fn open_wheel(&self, guid: &str) -> Result<Box<dyn Wheel>, String> {
        self.pc.open_wheel(guid)
    }

    fn create_wheel(&self, settings: &WheelSettings, log: &dyn Fn(String)) -> Result<Arc<dyn VirtualWheel>, String> {
        self.pc.create_wheel(settings, log)
    }

    fn hide(&self, devices: &[Device]) -> Result<(), String> {
        self.pc.hide(devices)
    }

    fn take_back(&self, device: &Device) -> Result<bool, String> {
        self.pc.take_back(device)
    }

    fn unhide(&self) -> Result<(), String> {
        self.pc.unhide()
    }

    fn is_game_alive(&self, sending: bool) -> bool {
        sending || !self.crashed.load(Acquire)
    }
}

fn found(settings: &WheelSettings, controllers: &DirectInput, guid: &GUID) -> Found {
    Found {
        guid: format!("{guid:?}").to_lowercase(),
        name: settings.product_string.clone(),
        path: controllers.path(guid),
        vendor_id: settings.vendor_id,
        product_id: settings.product_id,
        axis_mask: 1,
        force_feedback: true,
        ..Default::default()
    }
}

fn settings(board: &Found) -> Config {
    let mut config = Config::default();
    config.devices.push(Device {
        stable_id: "board".into(),
        name: board.name.clone(),
        instance_path: board.path.clone(),
        last_instance_guid: Some(board.guid.clone()),
        vendor_id: Some(board.vendor_id),
        product_id: Some(board.product_id),
        enabled: true,
        is_ffb_target: true,
        hide_with_hid_hide: true,
    });
    let source = Source { slot: 0, kind: InputKind::Axis, index: 0 };
    config.mappings.push(rule_for(source, "board", &board.name, Control::Steering, 0));
    config.hid_hide.enabled = hidhide::state() == hidhide::State::Ready;
    let force = &mut config.force_feedback;
    (force.physical_wheel_peak_nm, force.hard_torque_limit_nm, force.high_torque_unlocked) = (12.0, 12.0, true);
    config
}

fn within(seconds: f64, check: impl Fn() -> bool) -> Option<f64> {
    let begin = now();
    while !check() {
        if now() - begin > seconds {
            return None;
        }
        sleep(Duration::from_millis(1));
    }
    Some(now() - begin)
}

fn took(time: Option<f64>) -> String {
    time.map_or("never".into(), |t| format!("{:.0} ms", t * 1000.0))
}

pub fn check(game: &Game) -> Result<(), String> {
    println!("\nThe whole way: game, virtual wheel, bridge, OpenFFBoard");
    let log = |line: String| println!("      {line}");
    let mut board = Board::plug_in(&log)?;
    let id = game.wait_for(&Board::settings(), true).ok_or("The pretend OpenFFBoard does not show up.")?;
    let controllers = DirectInput::new()?;
    let config = settings(&found(&Board::settings(), &controllers, &id.guidInstance));
    let crashed = Arc::new(AtomicBool::new(false));
    // The bridge has a window of its own, not the one of the game.
    let own = Game::new()?;
    let desk = Desk { pc: Pc::new(own.window)?, controllers, game: Mutex::new(Movable(own)), crashed: crashed.clone() };
    let engine = Engine::new(Arc::new(desk), config.clone(), || {});
    let losses = Cell::new(0);
    let tell = || {
        for notice in engine.notices() {
            match notice {
                Notice::Log(text) if text.starts_with("Lost the wheel") => {
                    println!("      {text}");
                    losses.set(losses.get() + 1);
                }
                Notice::Log(text) | Notice::StartFailed(text) => println!("      {text}"),
                Notice::NotHidden(text) => expect("hiding", false, text),
                Notice::Connected(name) => println!("      {name} is connected."),
                Notice::Disconnected(name) => println!("      {name} was unplugged."),
                _ => {}
            }
        }
    };
    let connected = within(8.0, || engine.live().inputs[0].is_some());
    expect("it finds the wheel", connected.is_some(), took(connected));
    engine.start();
    let started = within(30.0, || engine.status() == Status::Running && engine.live().force_ready);
    tell();
    expect("it starts", started.is_some(), took(started));
    if started.is_none() {
        return Err("The bridge does not run.".into());
    }

    let moza = game.wait_for(&config.virtual_wheel, true).ok_or("The game does not see the MOZA wheel.")?;
    steering(&board, &moza.guidInstance)?;
    another_program(&board)?;

    let device = game.open(&moza)?;
    // SAFETY: the window lives as long as the game.
    unsafe {
        device.SetCooperativeLevel(game.window, DISCL_BACKGROUND | DISCL_EXCLUSIVE).map_err(|e| e.to_string())?;
        device.Acquire().map_err(|e| format!("The game cannot take the wheel: {e}"))?;
    }
    let motor = game.motors(&device).first().copied().ok_or("The MOZA wheel has no motor.")?;
    let mut pull = Pull::start(&device, motor, 6_000)?;
    let full = pull.until(3.0, || board.force() == 6_000);
    expect("the game's force arrives, unchanged", full.is_some(), format!("{} after {}", board.force(), took(full)));
    let direct = board.firmware().plays.iter().all(|p| !Firmware::is_endless(p));
    expect("a steady pull would end by itself", direct, "");

    delays(&mut pull, &board)?;
    holding(&mut pull, &board, &crashed)?;
    stopping(&mut pull, &board, &engine)?;
    shapes(&device, motor, &board)?;
    tell();
    expect("it never lost the wheel", losses.get() == 0, losses.get());

    println!("    Unplugging it while driving:");
    drop(board);
    let lost = pull.until(4.0, || !engine.live().force_ready && engine.live().inputs[0].is_none());
    expect("it is missed", lost.is_some(), took(lost));
    board = Board::plug_in(&log)?;
    engine.request_scan();
    let back = pull.until(10.0, || engine.live().inputs[0].is_some() && board.force() == 6_000);
    tell();
    expect("it reconnects and the force comes back", back.is_some(), format!("{} after {}", board.force(), took(back)));

    println!("    The PC does the mixing:");
    let mut mixing = config.clone();
    mixing.force_feedback.engine_mode = ForceEngine::Reducer;
    engine.configure(mixing);
    pull.until(1.0, || board.force() < 3_000);
    let same = pull.until(4.0, || (board.force() - 6_000).abs() <= 2);
    expect("one force that is just as strong", same.is_some(), format!("{} after {}", board.force(), took(same)));
    let least = pull.watch(3.5, &board);
    expect("it stays", (least - 6_000).abs() <= 2, least);

    drop(pull);
    engine.stop();
    let stopped = within(10.0, || engine.status() == Status::Idle);
    tell();
    expect("it stops", stopped.is_some(), took(stopped));
    expect("nothing plays on the wheel any more", !board.firmware().is_playing(), "");
    let gone = game.wait_for(&config.virtual_wheel, false).is_none();
    expect("the MOZA wheel is gone", gone, "");
    drop(engine);
    drop(board);
    forget(&Board::settings(), board::TOKEN);
    Ok(())
}

fn steering(board: &Board, moza: &GUID) -> Result<(), String> {
    let changed = Arc::new(Signal::default());
    let input = DirectInput::new()?.open_input(&format!("{moza:?}"), &changed);
    let mut input = input.ok_or("The game cannot read the MOZA wheel.")?;
    let mut worst = 0.0_f32;
    for wanted in [-1.0, -0.5, 0.0, 0.123, 1.0, 0.0] {
        board.turn(wanted);
        sleep(Duration::from_millis(30));
        let seen = input.read().map_or(f32::NAN, |r| r.axes[0]);
        worst = worst.max((seen - wanted as f32).abs());
    }
    // Three steps of a 16-bit sensor.
    expect("steering arrives exactly", worst < 3.0 / 32_767.0, format!("off by {worst:.6} at most"));

    while changed.wait(0.05) {}
    let delays: Vec<f64> = (0..400)
        .filter_map(|i| {
            let begin = now();
            board.turn(f64::from(i % 50) / 50.0);
            let told = changed.wait(0.2).then(|| now() - begin);
            sleep(Duration::from_millis(3));
            told
        })
        .collect();
    let (count, (middle, slow)) = (delays.len(), times(delays));
    expect("from your wheel to the game", count > 390 && middle < 4.0, format!("{middle:.2} ms, 99% in {slow:.2} ms"));
    Ok(())
}

/// A real game is a program of its own, and Windows shares some things about force feedback between
/// programs.
fn another_program(board: &Board) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut game = Command::new(me).arg("--game").spawn().map_err(|e| e.to_string())?;
    let mut most = 0;
    let ended = loop {
        most = most.max(board.force());
        if let Some(ended) = game.try_wait().map_err(|e| e.to_string())? {
            break ended;
        }
        sleep(Duration::from_millis(5));
    };
    expect("a game that is another program", ended.success() && most >= 3_000, format!("{ended}, up to {most}"));
    let limp = within(1.0, || !board.firmware().is_playing());
    expect("the wheel is limp when it ends", limp.is_some(), took(limp));
    Ok(())
}

/// What that other program does.
pub fn be_a_game() -> Result<(), String> {
    let game = Game::new()?;
    let id = game.wait_for(&WheelSettings::default(), true).ok_or("There is no wheel.")?;
    let device = game.open(&id)?;
    // SAFETY: the window lives as long as the game.
    unsafe {
        device.SetCooperativeLevel(game.window, DISCL_BACKGROUND | DISCL_EXCLUSIVE).map_err(|e| e.to_string())?;
        device.Acquire().map_err(|e| format!("The game cannot take the wheel: {e}"))?;
    }
    let motor = game.motors(&device).first().copied().ok_or("The wheel has no motor.")?;
    let mut pull = Pull::start(&device, motor, 0)?;
    for i in 0..300 {
        pull.set(i * 10)?;
        sleep(Duration::from_millis(5));
    }
    for _ in 0..100 {
        pull.set(3_000 + pull.now % 2 + 1)?;
        sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// A game that keeps the wheel pulling, the way most games make all their force.
struct Pull {
    effect: IDirectInputEffect,
    axes: Vec<u32>,
    now: i32,
}

impl Pull {
    fn start(device: &IDirectInputDevice8W, motor: u32, strength: i32) -> Result<Self, String> {
        let (mut axes, mut direction) = (vec![motor], vec![1]);
        let mut push = DICONSTANTFORCE { lMagnitude: strength };
        let mut description = describe(DIEFF_CARTESIAN, &mut axes, &mut direction, &mut push);
        let effect = create(device, &GUID_ConstantForce, &mut description)?;
        // SAFETY: a live effect.
        unsafe { effect.Start(1, 0) }.map_err(|e| e.to_string())?;
        Ok(Self { effect, axes, now: strength })
    }

    fn set(&mut self, strength: i32) -> Result<(), String> {
        self.now = strength;
        let mut direction = vec![1];
        let mut push = DICONSTANTFORCE { lMagnitude: strength };
        let mut description = describe(DIEFF_CARTESIAN, &mut self.axes, &mut direction, &mut push);
        // SAFETY: everything outlives the call.
        unsafe { self.effect.SetParameters(&mut description, DIEP_TYPESPECIFICPARAMS | DIEP_NORESTART) }
            .map_err(|e| e.to_string())
    }

    /// Goes on playing until something happens. A game that sends nothing counts as crashed.
    fn until(&mut self, seconds: f64, check: impl Fn() -> bool) -> Option<f64> {
        let begin = now();
        while !check() {
            if now() - begin > seconds || self.set(self.now ^ 1).and_then(|()| self.set(self.now ^ 1)).is_err() {
                return None;
            }
            sleep(Duration::from_millis(5));
        }
        Some(now() - begin)
    }

    /// The weakest force on the wheel while the game keeps sending the same.
    fn watch(&mut self, seconds: f64, board: &Board) -> i32 {
        let end = now() + seconds;
        let mut least = i32::MAX;
        while now() < end {
            let _ = self.set(self.now);
            for _ in 0..10 {
                least = least.min(board.force());
                sleep(Duration::from_millis(1));
            }
        }
        least
    }
}

fn delays(pull: &mut Pull, board: &Board) -> Result<(), String> {
    while board.updated.wait(0.05) {}
    let mut delays = Vec::new();
    let mut wrong = 0;
    for i in 0..500 {
        let strength = 6_000 + i % 100;
        let begin = now();
        pull.set(strength)?;
        if board.updated.wait(0.2) {
            delays.push(now() - begin);
        }
        wrong += i32::from(board.force() != strength);
        sleep(Duration::from_millis(2));
    }
    let (count, (middle, slow)) = (delays.len(), times(delays));
    expect("from the game to your wheel", count > 490 && middle < 4.0, format!("{middle:.2} ms, 99% in {slow:.2} ms"));
    expect("every single force is right", wrong == 0, format!("{wrong} of 500 were not"));
    Ok(())
}

fn holding(pull: &mut Pull, board: &Board, crashed: &AtomicBool) -> Result<(), String> {
    pull.set(6_000)?;
    sleep(Duration::from_millis(100));
    while board.updated.wait(0.05) {}
    pull.set(6_000)?;
    println!("      Windows sends the same force again: {}", board.updated.wait(0.1));
    let least = pull.watch(5.0, board);
    expect("a long steady pull has no gaps", least == 6_000, least);
    sleep(Duration::from_secs(4));
    expect("also when the game sends nothing", board.force() == 6_000, board.force());
    crashed.store(true, Release);
    let off = within(4.0, || board.force() == 0);
    expect("a crashed game lets go of the wheel", off.is_some(), took(off));
    crashed.store(false, Release);
    let back = pull.until(4.0, || board.force() == 6_000);
    let gentle = back.is_some_and(|t| t > 1.0);
    expect("and the force fades back in", gentle, format!("{} after {}", board.force(), took(back)));
    Ok(())
}

fn stopping(pull: &mut Pull, board: &Board, engine: &Engine) -> Result<(), String> {
    engine.emergency_stop("the check");
    let limp = pull.until(1.0, || board.force() == 0 && !board.firmware().is_playing());
    expect("an emergency stop makes the wheel limp", limp.is_some(), took(limp));
    let held = (0..20).all(|_| {
        let _ = pull.set(9_000);
        sleep(Duration::from_millis(10));
        board.force() == 0
    });
    expect("and it stays limp", held, "");
    pull.set(6_000)?;
    engine.resume();
    let back = pull.until(4.0, || board.force() == 6_000);
    let gentle = back.is_some_and(|t| t > 1.0);
    expect("then the force fades back in", gentle, format!("{} after {}", board.force(), took(back)));

    // SAFETY: plain calls on a live effect.
    unsafe {
        let _ = pull.effect.Stop();
        let off = within(1.0, || board.force() == 0);
        expect("the game stops its force", off.is_some(), took(off));
        let _ = pull.effect.Start(1, 0);
        let on = within(1.0, || board.force() == 6_000);
        expect("and starts it again", on.is_some(), took(on));
    }
    Ok(())
}

/// Everything that is more than a steady pull has to look the same on the real wheel.
fn shapes(device: &IDirectInputDevice8W, motor: u32, board: &Board) -> Result<(), String> {
    println!("    The other effects:");
    let on_the_wheel = |kind: Kind| {
        sleep(Duration::from_millis(40));
        board.firmware().numbers.effects().map(|(_, e)| *e).find(|e| e.kind == kind && e.running)
    };
    let (mut axes, mut direction) = (vec![motor], vec![1]);

    let mut wave = DIPERIODIC { dwMagnitude: 3_000, lOffset: 500, dwPhase: 9_000, dwPeriod: 40_000 };
    for (id, kind) in [(GUID_Sine, Kind::Sine), (GUID_Square, Kind::Square), (GUID_SawtoothUp, Kind::SawtoothUp)] {
        let effect = create(device, &id, &mut describe(DIEFF_CARTESIAN, &mut axes, &mut direction, &mut wave))?;
        // SAFETY: a live effect.
        unsafe { effect.Start(1, 0) }.map_err(|e| e.to_string())?;
        let seen = on_the_wheel(kind);
        let numbers = seen.map(|e| (e.magnitude, e.offset, e.phase, e.period_ms));
        let ok = numbers.is_some_and(|(m, o, p, every)| {
            (m - 3_000).abs() <= 1 && (o - 500).abs() <= 1 && (p - 9_000).abs() <= 2 && every == 40
        });
        expect(kind.label(), ok, format!("{numbers:?}"));
    }

    let mut feel = DICONDITION {
        lOffset: 500,
        lPositiveCoefficient: 6_000,
        lNegativeCoefficient: 4_000,
        dwPositiveSaturation: 7_000,
        dwNegativeSaturation: 8_000,
        lDeadBand: 300,
    };
    let feels = [
        (GUID_Damper, Kind::Damper),
        (GUID_Friction, Kind::Friction),
        (GUID_Inertia, Kind::Inertia),
        (GUID_Spring, Kind::Spring),
    ];
    for (id, kind) in feels {
        let effect = create(device, &id, &mut describe(DIEFF_CARTESIAN, &mut axes, &mut direction, &mut feel))?;
        // SAFETY: a live effect.
        unsafe { effect.Start(1, 0) }.map_err(|e| e.to_string())?;
        let seen = on_the_wheel(kind).map(|e| e.condition);
        let got = seen.map(|c| {
            [
                c.offset,
                c.positive_coefficient,
                c.negative_coefficient,
                c.positive_saturation,
                c.negative_saturation,
                c.dead_band,
            ]
        });
        let wanted = [500, 6_000, 4_000, 7_000, 8_000, 300];
        let ok = got.is_some_and(|got| got.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= 2));
        expect(kind.label(), ok, format!("{got:?}"));
    }
    Ok(())
}
