//! The virtual wheel by itself: what a game sees, and what arrives of what a game sends.

use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use openffbridge::core::config::{ForceSettings, WheelSettings};
use openffbridge::core::mapping::WheelState;
use openffbridge::core::pid::{Decoder, Effect, Kind, Motion};
use openffbridge::core::wheel::{Identity, report};
use openffbridge::engine::VirtualWheel as _;
use openffbridge::rt::{Signal, now};
use openffbridge::sys::dinput::DirectInput;
use openffbridge::sys::maestro::{TOKEN, VirtualWheel};
use openffbridge::sys::text;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::core::GUID;

use crate::game::{Game, create, describe};
use crate::{expect, forget};

pub fn check(game: &Game) -> Result<(), String> {
    let log = |line: String| println!("      {line}");
    let settings = WheelSettings::default();

    println!("\nThe virtual wheel");
    let begin = now();
    let wheel = VirtualWheel::create(&settings, &log)?;
    println!("      took {:.0} ms", (now() - begin) * 1000.0);
    let id = game.wait_for(&settings, true).ok_or("The wheel does not show up in DirectInput.")?;

    looks(game, &id, &settings)?;
    inputs(&wheel, &id)?;
    force(game, &wheel, &id)?;

    println!("\nTaking it away and bringing it back");
    let begin = now();
    drop(wheel);
    expect("it disappears", game.wait_for(&settings, false).is_none(), format!("{:.0} ms", (now() - begin) * 1000.0));
    let begin = now();
    let wheel = VirtualWheel::create(&settings, &log)?;
    let again = game.wait_for(&settings, true).ok_or("The wheel did not come back.")?;
    expect(
        "games recognise it, so bindings survive",
        again.guidInstance == id.guidInstance,
        format!("{:.0} ms", (now() - begin) * 1000.0),
    );
    drop(wheel);

    println!("\nEvery other wheel it can pose as");
    for identity in &Identity::ALL[1..] {
        let mut settings = WheelSettings::default();
        settings.apply(identity);
        let wheel = VirtualWheel::create(&settings, &log)?;
        let found = game.wait_for(&settings, true);
        expect(identity.label, found.is_some(), found.map_or("missing".into(), |d| text(&d.tszProductName)));
        drop(wheel);
        game.wait_for(&settings, false);
        forget(&settings, TOKEN);
    }
    Ok(())
}

// ------------------------------------------------------------------ What a game sees

fn looks(game: &Game, id: &DIDEVICEINSTANCEW, settings: &WheelSettings) -> Result<(), String> {
    println!("\nWhat a game sees");
    let name = text(&id.tszProductName);
    expect("its name", name == settings.product_string, &name);
    let device = game.open(id)?;
    let mut caps = DIDEVCAPS { dwSize: size_of::<DIDEVCAPS>() as u32, ..Default::default() };
    // SAFETY: the structure announces its own size.
    unsafe { device.GetCapabilities(&mut caps) }.map_err(|e| e.to_string())?;
    let shape = (caps.dwAxes, caps.dwButtons, caps.dwPOVs);
    expect("8 axes, 128 buttons, 1 D-pad", shape == (8, 128, 1), format!("{shape:?}"));
    expect("force feedback", caps.dwFlags & DIDC_FORCEFEEDBACK != 0, format!("{:#x}", caps.dwFlags));
    let kind = caps.dwDevType & 0xFF;
    println!("      DirectInput type {kind:#x} (0x16 is a wheel, 0x14 a joystick)");
    expect("our own list leaves it out", DirectInput::new()?.scan().iter().all(|d| d.name != name), "");
    Ok(())
}

fn inputs(wheel: &VirtualWheel, id: &DIDEVICEINSTANCEW) -> Result<(), String> {
    println!("\nControls");
    let changed = Arc::new(Signal::default());
    let guid = format!("{:?}", id.guidInstance);
    let mut input = DirectInput::new()?.open_input(&guid, &changed).ok_or("The wheel cannot be read.")?;
    let mut show = |state: &WheelState| {
        wheel.submit(&report(state));
        sleep(Duration::from_millis(20));
        input.read().unwrap_or_default()
    };

    let rest = show(&WheelState::default());
    let released = rest.axes[1..].iter().all(|a| *a < -0.999) && rest.axes[0].abs() < 0.001;
    expect("at rest", released && rest.buttons == 0 && rest.povs[0].is_none(), format!("{:?}", rest.axes));
    type Case = (&'static str, WheelState, usize);
    let base = WheelState::default();
    let cases: [Case; 5] = [
        ("steering is X", WheelState { steering: 1.0, ..base }, 0),
        ("throttle is Z", WheelState { accelerator: 1.0, ..base }, 2),
        ("brake is Rz", WheelState { brake: 1.0, ..base }, 5),
        ("clutch is the first slider", WheelState { clutch: 1.0, ..base }, 6),
        ("handbrake is the second (the dial)", WheelState { handbrake: 1.0, ..base }, 7),
    ];
    for (what, state, axis) in cases {
        let seen = show(&state).axes;
        let others = (1..8).filter(|i| *i != axis).all(|i| seen[i] < -0.999);
        expect(what, seen[axis] > 0.999 && others, format!("{seen:?}"));
    }
    let state = WheelState { buttons: 1 | 1 << 13 | 1 << 127, pov: Some(27_000), ..base };
    let seen = show(&state);
    expect(
        "buttons and D-pad",
        seen.buttons == state.buttons && seen.povs[0] == Some(27_000),
        format!("{:x} {:?}", seen.buttons, seen.povs[0]),
    );

    // From handing over a report until a game that waits for it is told.
    while changed.wait(0.05) {}
    let mut times: Vec<f64> = (0..500)
        .filter_map(|i| {
            let begin = now();
            wheel.submit(&report(&WheelState { steering: f64::from(i % 100) / 100.0, ..base }));
            let told = changed.wait(0.2).then(|| (now() - begin) * 1000.0);
            sleep(Duration::from_millis(1));
            told
        })
        .collect();
    times.sort_by(f64::total_cmp);
    let at = |part: f64| times.get((times.len() as f64 * part) as usize).copied().unwrap_or(f64::NAN);
    expect(
        "a movement reaches a game",
        times.len() > 490 && at(0.5) < 3.0,
        format!("{:.2} ms, 99% within {:.2} ms", at(0.5), at(0.99)),
    );
    Ok(())
}

// ------------------------------------------------------------------ Force feedback

fn force(game: &Game, wheel: &VirtualWheel, id: &DIDEVICEINSTANCEW) -> Result<(), String> {
    let device = game.open(id)?;
    // SAFETY: the window lives as long as the game.
    unsafe {
        device.SetCooperativeLevel(game.window, DISCL_BACKGROUND | DISCL_EXCLUSIVE).map_err(|e| e.to_string())?;
        device.Acquire().map_err(|e| format!("The game cannot take the wheel: {e}"))?;
    }
    let motors = game.motors(&device);
    println!("\nForce feedback, {} motor axes", motors.len());
    let mut base = Base { wheel, decoder: Decoder::default() };
    // SAFETY: plain command.
    unsafe { device.SendForceFeedbackCommand(DISFFC_RESET) }.map_err(|e| format!("Reset failed: {e}"))?;
    let _ = unsafe { device.SendForceFeedbackCommand(DISFFC_SETACTUATORSON) };
    base.listen();
    expect("motors on", base.decoder.motors_on(), "");

    directions(&device, &motors, &mut base)?;
    kinds(&device, &motors, &mut base)?;
    many(&device, &motors, &mut base)?;
    commands(&device, &motors, &mut base)?;
    Ok(())
}

/// The other end of the cable: what the bridge receives from the game.
struct Base<'a> {
    wheel: &'a VirtualWheel,
    decoder: Decoder,
}

impl Base<'_> {
    /// Takes in what is there already.
    fn take(&mut self) {
        let decoder = &mut self.decoder;
        self.wheel.receive(0.0, &mut |id, data| _ = decoder.report(id, data, now()));
    }

    /// Takes in everything until it has been quiet for a moment.
    fn listen(&mut self) -> usize {
        let mut count = 0;
        loop {
            let before = count;
            let decoder = &mut self.decoder;
            self.wheel.receive(0.06, &mut |id, data| {
                decoder.report(id, data, now());
                count += 1;
            });
            if count == before {
                return count;
            }
        }
    }

    fn newest(&self) -> Option<&Effect> {
        self.decoder.effects().filter(|(_, e)| e.used).max_by_key(|(_, e)| (e.running, e.play)).map(|(_, e)| e)
    }

    /// Force on the wheel, -10000..+10000, with nothing scaled.
    fn force(&mut self) -> f64 {
        let settings = ForceSettings { hard_torque_limit_nm: 30.0, high_torque_unlocked: true, ..Default::default() };
        self.decoder.sum(&settings, now(), Motion::default()).total * 10_000.0
    }
}

fn directions(device: &IDirectInputDevice8W, motors: &[u32], base: &mut Base) -> Result<(), String> {
    println!("    Directions, for a push of 5000:");
    let polar = DIEFF_POLAR;
    let cartesian = DIEFF_CARTESIAN;
    let mut cases: Vec<(String, u32, Vec<i32>, i32, f64)> = vec![
        ("one axis, +1".into(), cartesian, vec![1], 5_000, 5_000.0),
        // With a single axis Windows ignores the direction, with every wheel.
        ("one axis, -1".into(), cartesian, vec![-1], 5_000, 5_000.0),
        ("one axis, +1, negative push".into(), cartesian, vec![1], -5_000, -5_000.0),
        ("one axis, 0".into(), cartesian, vec![0], 5_000, 5_000.0),
    ];
    if motors.len() > 1 {
        for degrees in [90, 270, 45, 315, 60, 300] {
            let part = f64::from(degrees).to_radians().sin();
            cases.push((format!("compass {degrees}°"), polar, vec![degrees * 100, 0], 5_000, 5_000.0 * part));
        }
        cases.push(("two axes, (1, 0)".into(), cartesian, vec![1, 0], 5_000, 5_000.0));
        cases.push(("two axes, (-1, 0)".into(), cartesian, vec![-1, 0], 5_000, -5_000.0));
    }
    for (what, flags, mut direction, push, expected) in cases {
        let mut axes = motors[..direction.len()].to_vec();
        let mut magnitude = DICONSTANTFORCE { lMagnitude: push };
        let mut description = describe(flags, &mut axes, &mut direction, &mut magnitude);
        let effect = create(device, &GUID_ConstantForce, &mut description).map_err(|e| format!("{what}: {e}"))?;
        // SAFETY: a live effect.
        unsafe { effect.Start(1, 0) }.map_err(|e| format!("{what}: {e}"))?;
        base.listen();
        let seen = base.newest().map_or(f64::NAN, |e| e.direction);
        let force = base.force();
        expect(&what, (force - expected).abs() < 25.0, format!("{force:.0}, wanted {expected:.0} (sine {seen:.4})"));
        drop(effect);
        base.listen();
    }
    Ok(())
}

fn kinds(device: &IDirectInputDevice8W, motors: &[u32], base: &mut Base) -> Result<(), String> {
    println!("    Kinds of effects:");
    let mut axes = motors[..1].to_vec();
    let mut direction = vec![1];
    let mut play = |base: &mut Base, id: &GUID, description: &mut DIEFFECT| -> Result<Effect, String> {
        description.cAxes = 1;
        description.rgdwAxes = axes.as_mut_ptr();
        description.rglDirection = direction.as_mut_ptr();
        let effect = create(device, id, description)?;
        // SAFETY: a live effect.
        unsafe { effect.Start(1, 0) }.map_err(|e| e.to_string())?;
        base.listen();
        let seen = base.newest().copied().ok_or("Nothing arrived.")?;
        drop(effect);
        base.listen();
        Ok(seen)
    };

    let waves = [
        (GUID_Sine, Kind::Sine),
        (GUID_Square, Kind::Square),
        (GUID_Triangle, Kind::Triangle),
        (GUID_SawtoothUp, Kind::SawtoothUp),
        (GUID_SawtoothDown, Kind::SawtoothDown),
    ];
    for (id, kind) in waves {
        let mut wave = DIPERIODIC { dwMagnitude: 3_000, lOffset: -1_000, dwPhase: 9_000, dwPeriod: 40_000 };
        let (mut none, mut nothing) = (vec![], vec![]);
        let seen = play(base, &id, &mut describe(DIEFF_CARTESIAN, &mut none, &mut nothing, &mut wave))?;
        let ok = seen.kind == kind
            && (seen.magnitude - 3_000).abs() <= 1
            && (seen.offset + 1_000).abs() <= 1
            && (seen.phase - 9_000).abs() <= 2
            && seen.period_ms == 40;
        expect(
            kind.label(),
            ok,
            format!("{} {} {}° every {} ms", seen.magnitude, seen.offset, seen.phase / 100, seen.period_ms),
        );
    }

    let feels = [
        (GUID_Spring, Kind::Spring),
        (GUID_Damper, Kind::Damper),
        (GUID_Friction, Kind::Friction),
        (GUID_Inertia, Kind::Inertia),
    ];
    for (id, kind) in feels {
        let mut feel = DICONDITION {
            lOffset: 500,
            lPositiveCoefficient: 6_000,
            lNegativeCoefficient: -4_000,
            dwPositiveSaturation: 7_000,
            dwNegativeSaturation: 8_000,
            lDeadBand: 300,
        };
        let (mut none, mut nothing) = (vec![], vec![]);
        let seen = play(base, &id, &mut describe(DIEFF_CARTESIAN, &mut none, &mut nothing, &mut feel))?;
        let c = seen.condition;
        let got = [
            c.offset,
            c.positive_coefficient,
            c.negative_coefficient,
            c.positive_saturation,
            c.negative_saturation,
            c.dead_band,
        ];
        let wanted = [500, 6_000, -4_000, 7_000, 8_000, 300];
        let ok = seen.kind == kind && got.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= 2);
        expect(kind.label(), ok, format!("{got:?}"));
    }

    let mut ramp = DIRAMPFORCE { lStart: -2_000, lEnd: 8_000 };
    let (mut none, mut nothing) = (vec![], vec![]);
    let mut description = describe(DIEFF_CARTESIAN, &mut none, &mut nothing, &mut ramp);
    description.dwDuration = 1_500_000;
    let seen = play(base, &GUID_RampForce, &mut description)?;
    let ok = (seen.ramp_start + 2_000).abs() <= 1 && (seen.ramp_end - 8_000).abs() <= 1 && seen.duration_ms == 1_500;
    expect("ramp", ok, format!("{} to {} in {} ms", seen.ramp_start, seen.ramp_end, seen.duration_ms));

    let mut push = DICONSTANTFORCE { lMagnitude: 10_000 };
    let mut shape = DIENVELOPE {
        dwSize: size_of::<DIENVELOPE>() as u32,
        dwAttackLevel: 1_000,
        dwAttackTime: 200_000,
        dwFadeLevel: 2_000,
        dwFadeTime: 300_000,
    };
    let (mut none, mut nothing) = (vec![], vec![]);
    let mut description = describe(DIEFF_CARTESIAN, &mut none, &mut nothing, &mut push);
    description.lpEnvelope = &mut shape;
    description.dwDuration = 2_000_000;
    description.dwGain = 5_000;
    let seen = play(base, &GUID_ConstantForce, &mut description)?;
    let e = seen.envelope.unwrap_or_default();
    let ok = (e.attack_level - 1_000).abs() <= 1
        && (e.fade_level - 2_000).abs() <= 1
        && (e.attack_ms, e.fade_ms) == (200, 300);
    expect("envelope", ok, format!("{e:?}"));
    expect("gain of 50%", (seen.gain - 0.5).abs() < 0.005, format!("{:.4}", seen.gain));
    Ok(())
}

fn many(device: &IDirectInputDevice8W, motors: &[u32], base: &mut Base) -> Result<(), String> {
    println!("    A lot at once:");
    let (mut axes, mut direction) = (motors[..1].to_vec(), vec![1]);
    let mut make = |strength: i32| {
        let mut push = DICONSTANTFORCE { lMagnitude: strength };
        create(device, &GUID_ConstantForce, &mut describe(DIEFF_CARTESIAN, &mut axes, &mut direction, &mut push))
    };
    // A game may make a new effect for every bump.
    let mut bumps = 0;
    for i in 0..200 {
        if make(i).is_err() {
            break;
        }
        bumps += 1;
        base.take();
    }
    base.listen();
    expect("one new effect after the other", bumps == 200, bumps);
    let mut effects = Vec::new();
    for i in 0..40 {
        // With more than 32 at once, the idle ones lose their place.
        effects.extend(make(i * 10));
        base.take();
    }
    base.listen();
    expect("effects at the same time", effects.len() == 40, effects.len());
    let Some(effect) = effects.last() else { return Ok(()) };
    // SAFETY: a live effect.
    unsafe { effect.Start(1, 0) }.map_err(|e| e.to_string())?;
    base.listen();
    let (mut axes, mut direction) = (motors[..1].to_vec(), vec![1]);

    // A game changes the strength up to a thousand times a second.
    let begin = now();
    const CHANGES: i32 = 2_000;
    for i in 1..=CHANGES {
        let mut push = DICONSTANTFORCE { lMagnitude: i };
        let mut description = describe(DIEFF_CARTESIAN, &mut axes, &mut direction, &mut push);
        // SAFETY: everything outlives the call.
        unsafe { effect.SetParameters(&mut description, DIEP_TYPESPECIFICPARAMS | DIEP_NORESTART) }
            .map_err(|e| e.to_string())?;
        base.take();
    }
    let each = (now() - begin) * 1e6 / f64::from(CHANGES);
    base.listen();
    let last = base.newest().map_or(0, |e| e.magnitude);
    expect("the newest strength wins", last == CHANGES, last);
    expect("one change takes", each < 900.0, format!("{each:.0} µs"));
    Ok(())
}

fn commands(device: &IDirectInputDevice8W, motors: &[u32], base: &mut Base) -> Result<(), String> {
    println!("    Commands to the whole wheel:");
    let (mut axes, mut direction) = (motors[..1].to_vec(), vec![1]);
    let mut push = DICONSTANTFORCE { lMagnitude: 4_000 };
    let mut description = describe(DIEFF_CARTESIAN, &mut axes, &mut direction, &mut push);
    let effect = create(device, &GUID_ConstantForce, &mut description)?;
    // SAFETY: a live effect and plain commands.
    let send = |base: &mut Base, command: u32| {
        let sent = unsafe { device.SendForceFeedbackCommand(command) };
        base.listen();
        sent.is_ok()
    };
    unsafe { effect.Start(1, 0) }.map_err(|e| e.to_string())?;
    base.listen();
    let ok = send(base, DISFFC_PAUSE) && base.decoder.paused() && base.force() == 0.0;
    expect("pause", ok, base.force());
    let ok = send(base, DISFFC_CONTINUE) && !base.decoder.paused() && (base.force() - 4_000.0).abs() < 25.0;
    expect("continue", ok, base.force());
    let ok = send(base, DISFFC_SETACTUATORSOFF) && !base.decoder.motors_on() && base.force() == 0.0;
    expect("motors off", ok, base.force());
    let ok = send(base, DISFFC_SETACTUATORSON) && base.decoder.motors_on() && (base.force() - 4_000.0).abs() < 25.0;
    expect("motors on", ok, base.force());
    let ok = send(base, DISFFC_STOPALL) && base.decoder.running() == 0;
    expect("stop everything", ok, base.decoder.running());
    let mut gain = DIPROPDWORD {
        diph: DIPROPHEADER {
            dwSize: size_of::<DIPROPDWORD>() as u32,
            dwHeaderSize: size_of::<DIPROPHEADER>() as u32,
            dwObj: 0,
            dwHow: DIPH_DEVICE,
        },
        dwData: 5_000,
    };
    // SAFETY: property 7 is the overall strength, a single number.
    let set = unsafe { device.SetProperty(std::ptr::without_provenance(7), &mut gain.diph) };
    base.listen();
    let seen = base.decoder.device_gain();
    expect("overall strength of 50%", set.is_ok() && (seen - 0.5).abs() < 0.005, format!("{seen:.4}"));
    gain.dwData = 10_000;
    let _ = unsafe { device.SetProperty(std::ptr::without_provenance(7), &mut gain.diph) };
    let ok = send(base, DISFFC_RESET) && base.decoder.running() == 0;
    expect("reset", ok, "");
    Ok(())
}
