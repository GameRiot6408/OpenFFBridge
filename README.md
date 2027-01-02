<div align="center">

<img src="assets/icon.png" width="112" alt="">

# OpenFFBridge

**Turns any DIY sim rig into one native MOZA wheel — with 0.2 ms force feedback passthrough, built-in zero-SimHub shifter telemetry, and an installable FlatShift Configurator addon.**

[![Release](https://img.shields.io/github/v/release/GameRiot6408/OpenFFBridge?include_prereleases&color=E8C37A&labelColor=26292F)](https://github.com/GameRiot6408/OpenFFBridge/releases)
[![Check](https://img.shields.io/github/actions/workflow/status/GameRiot6408/OpenFFBridge/check.yml?label=check&labelColor=26292F)](https://github.com/GameRiot6408/OpenFFBridge/actions)
[![Licence: GPL v3](https://img.shields.io/badge/licence-GPL_v3-C9CDD3?labelColor=26292F)](LICENSE)

<img src="docs/drive.gif" width="860" alt="The bridge starts: three separate devices become one MOZA R5, and force feedback flows back to the wheel">

</div>

Many racing games only accept wheels they know by name, and often only one controller at a time. An
[OpenFFBoard](https://github.com/Ultrawipf/OpenFFBoard) wheel, [FlatShift](https://github.com/GameRiot6408/FlatShift)
pedals, button box, and shifter are separate strangers to them.

OpenFFBridge merges your entire DIY rig into one virtual MOZA wheel with true native USB PID force feedback — and
optionally powers your Active FFB shifter with live game telemetry and an offline companion configurator, all from one
tiny **~1.4 MB** Rust executable.

## What it does

- **One wheel instead of a pile of devices.** Steering, pedals, handbrake, shifters, and up to 128 buttons from any
  number of controllers. Controls map directly to a real MOZA base layout so every game's built-in MOZA profile fits.
- **Native force feedback passthrough (~0.2 ms).** At full strength every DirectInput/PID effect reaches your wheel
  untouched. Want less torque? One clean Nm slider scales everything proportionally.
- **Assign by moving.** Click a control, press your pedal or button, done. Rest position, travel, and polarity are
  learned automatically.
- **Hot-plug safe.** Unplug or switch USB ports mid-race and devices reconnect by themselves.
- **No double inputs.** Hides your real USB controllers from games while the bridge runs via
  [HidHide](https://github.com/nefarius/HidHide), installed in one click inside the app.
- **Built-in Shifter Telemetry Bridge (zero SimHub needed).** Dormant until enabled (`0%` CPU when off). Auto-detects
  **Assetto Corsa, ACC, AC Evo, BeamNG.drive (OutGauge UDP), Project CARS 1–3, Automobilista 2, and ETS2 / ATS** and
  streams live RPM, redline, clutch, throttle, speed, and gear at 60 Hz straight to a
  [FlatShift](https://github.com/GameRiot6408/FlatShift) Active FFB shifter — with native quick controls right in the
  **Addons** tab.
- **Installable FlatShift Configurator Addon.** Keep OpenFFBridge standalone and lean, or click **Install FlatShift
  Configurator** inside **Addons** to download the full offline configurator & firmware pack. Opening it automatically
  releases the shifter's COM port so USB Web Serial connects cleanly without port conflicts.
- **Zero-bloat native Rust + Direct2D.** Single ~1.4 MB `.exe`, no .NET, no Electron, no background service.

<p align="center">
<img src="docs/assign.png" width="49%" alt="Tuning the brake: dead zone, a softer start and its curve">
<img src="docs/force.png" width="49%" alt="The Force page: the strongest force, what the wheel can do, and a slider for every kind of effect">
</p>

## Get started

1. Download `OpenFFBridge.exe` from [Releases](https://github.com/GameRiot6408/OpenFFBridge/releases) and run it
   (asks for administrator rights to attach the virtual HID wheel).
2. On **Devices**, click **Install HidHide** so games only see the single virtual wheel.
3. On **Drive**, click each pedal or button and move your physical hardware to bind it. OpenFFBoard is detected
   automatically.
4. On **Force**, set your wheel's peak torque and desired Nm limit.
5. *(Optional)* On **Addons**, enable **Shifter telemetry bridge** for your Active FFB shifter and/or install the
   offline **FlatShift Configurator** addon.
6. Press **Start bridge**, launch your game, and select the MOZA R5.

Requires Windows 10 or 11 (x64) and a DirectInput force-feedback wheel visible in `joy.cpl`.

> [!WARNING]
> Direct drive wheels are strong enough to hurt you. Start with a low force, keep your thumbs out of the spokes, and
> know the emergency stop: **Ctrl + Shift + F12** cuts force immediately from inside any game.

## How it works

```mermaid
flowchart LR
    W["OpenFFBoard Wheel"] -->|steering| B
    P["FlatShift / Arduino Pedals"] --> B
    E["FlatShift Buttons & Shifter"] --> B
    B{{"OpenFFBridge\n(~0.2 ms Rust)"}} -->|one HID report| V["Virtual MOZA R5\n(HIDMaestro)"]
    V --> G["Your Game"]
    G -.->|native PID FFB| V
    V -.-> B
    B -.->|real motor torque| W
    G -.->|"Shared Mem / OutGauge UDP\n(AC · BeamNG · PCARS · ETS2)"| T["Addons: Shifter Telemetry\n(60 Hz, dormant when off)"]
    T -.->|USB Serial| E
```

Your controllers are read via DirectInput the moment inputs change. The virtual wheel is a genuine Windows HID device
provided by [HIDMaestro](https://github.com/hifihedgehog/HIDMaestro)'s user-mode driver with a MOZA identity and
standard USB PID force feedback. Three safety layers protect your hands: soft force fade-in, automatic oscillation
damping, and instant torque cutout if the game, bridge, or PC hangs or crashes.

## Built-in Shifter Telemetry & FlatShift Addon

Open the **Addons** tab whenever you want to drive or configure [FlatShift](https://github.com/GameRiot6408/FlatShift)
hardware without leaving OpenFFBridge:

| Feature | How it works |
|---|---|
| **Assetto Corsa / ACC / AC Evo** | Reads `Local\acpmf_physics` + `Local\acpmf_static` shared memory automatically |
| **BeamNG.drive** | Listens on OutGauge UDP (`127.0.0.1:4444` — enable OutGauge in BeamNG Options › Other) |
| **Project CARS 1–3 / AMS2** | Reads `$pcars2$` shared memory (enable Shared Memory in game System settings) |
| **ETS2 / ATS** | Reads `Local\SCSTelemetry` (`scs-sdk-plugin`) for truck RPM, clutch, gear & speed |
| **Live Quick FFB Controls** | Switch **Daily / Sport / Racecar / Truck**, **H-Pattern ↔ Sequential**, **Test thonk**, and **Zero** directly over USB |
| **FlatShift Configurator Addon** | One-click install/update/uninstall into `%LOCALAPPDATA%\OpenFFBridge\addons\flatshift`; launches offline on loopback `127.0.0.1` and pauses telemetry COM automatically so Web Serial never clashes |

## Getting the force right

A game sends force as a percentage, not in newton metres. What 100% means is up to your wheel.

- **Your wheel can do** is its strongest torque at the power it is set to *now*. A 30 Nm motor set to 40% can do 12 Nm.
- **Strongest force** is what the game's 100% becomes. All the way to the right passes forces through untouched.

<details>
<summary><b>What it changes on your PC, and how to undo it</b></summary>

- First start installs HIDMaestro's user-mode driver signed locally with a one-time self-signed certificate
  (`OpenFFBridge (only on this PC)`), whose private key is destroyed immediately afterward.
- Settings, logs, and optional addons live strictly in `%LOCALAPPDATA%\OpenFFBridge`.
- **Wheel › Remove from this PC** cleanly removes the driver, certificate, settings, and addons so you can delete the
  single `.exe`.

</details>

<details>
<summary><b>Troubleshooting & online play</b></summary>

- **Game still sees real devices:** Another app (often Steam) opened them before the bridge started. OpenFFBridge
  reclaims them automatically; if it asks, unplug and replug once.
- **Wheel pulls the wrong way:** Toggle **Reverse the direction** on the **Force** page.
- **Online anti-cheat:** OpenFFBridge never injects into games or modifies game memory. Note that optional telemetry
  reads official public game shared memory / UDP only when enabled, and some anti-cheats disallow virtual controllers
  or HidHide.

</details>

## Build it yourself

Requires [Rust](https://rustup.rs) and Visual Studio C++ build tools.

```sh
cargo build --locked --release                 # target/release/OpenFFBridge.exe (~1.4 MB)
cargo test --locked                            # 92 unit tests (core, telemetry, addon server, engine)
cargo run --features demo -- --demo            # UI preview with simulated wheel, pedals & buttons
cargo run --release --example pc_check         # end-to-end virtual wheel + FFB test (admin)
```

| Where | What |
|---|---|
| `src/core` | Portable logic: mapping, USB PID FFB decoder/mixer, safety, and sim telemetry parsers (`telemetry.rs`) |
| `src/engine.rs` | Real-time bridge loop and worker threads |
| `src/sys` | Windows integration: DirectInput, HIDMaestro virtual wheel, HidHide, COM/shared-memory telemetry (`telemetry.rs`), and offline FlatShift addon server (`flatshift_addon.rs`) |
| `src/ui` | Hardware-accelerated Direct2D interface (`Drive`, `Devices`, `Force`, `Wheel`, `Addons`, `Log`) |

## Ecosystem & Credits

- Companion DIY hardware firmware & configurator: **[FlatShift](https://github.com/GameRiot6408/FlatShift)**
- Built with [HIDMaestro](https://github.com/hifihedgehog/HIDMaestro) by hifihedgehog,
  [HidHide](https://github.com/nefarius/HidHide) by Nefarius, and made for
  [OpenFFBoard](https://github.com/Ultrawipf/OpenFFBoard) by Ultrawipf.

## Licence

Copyright (C) 2026 OpenFFBridge contributors. Licensed under the [GNU General Public License v3.0 or later](LICENSE).
Third-party components in [THIRD-PARTY.md](THIRD-PARTY.md) keep their own MIT licence.

OpenFFBridge is not affiliated with or endorsed by MOZA Racing. MOZA is a trademark of its respective owner.
