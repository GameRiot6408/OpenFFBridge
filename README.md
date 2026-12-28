<div align="center">

<img src="assets/icon.png" width="112" alt="">

# OpenFFBridge

**Turns a DIY sim rig into one MOZA wheel that every game understands.**

[![Release](https://img.shields.io/github/v/release/GameRiot6408/OpenFFBridge?include_prereleases&color=E8C37A&labelColor=26292F)](https://github.com/GameRiot6408/OpenFFBridge/releases)
[![Check](https://img.shields.io/github/actions/workflow/status/GameRiot6408/OpenFFBridge/check.yml?label=check&labelColor=26292F)](https://github.com/GameRiot6408/OpenFFBridge/actions/workflows/check.yml)
[![Licence: GPL v3](https://img.shields.io/badge/licence-GPL_v3-C9CDD3?labelColor=26292F)](LICENSE)

<img src="docs/drive.gif" width="860" alt="The bridge starts: three separate devices become one MOZA R5, and force feedback flows back to the wheel">

</div>

Many racing games only accept wheels they know by name, and often only one controller at a time. An
[OpenFFBoard](https://github.com/Ultrawipf/OpenFFBoard) wheel, Arduino pedals and an ESP32 button box are three
strangers to them.

OpenFFBridge merges them into one virtual MOZA wheel. The game sees a wheel it knows, with pedals and buttons on
it, and its force feedback goes straight back to your real motor.

## What it does

- **One wheel instead of a pile of devices.** Steering, pedals, handbrake, shifters and up to 128 buttons from any
  number of controllers. They sit where a real MOZA base has them, so a game's own MOZA profile fits.
- **Force feedback as if the bridge was not there.** At full strength every effect reaches your wheel exactly as the
  game sent it. If you want less, there is one slider for it.
- **Assign by moving.** Click a control, press your pedal, done. Rest position, full travel and direction are learned
  from that one movement.
- **Plug and unplug whenever you like.** Devices come back by themselves, also in another USB port and in the middle
  of a race.
- **No double controls.** The real devices are hidden from games while the bridge runs, with
  [HidHide](https://github.com/nefarius/HidHide), which the app installs for you.
- **Fast.** The bridge itself takes about 0.2 ms in each direction, measured on real Windows with every change.
- **Small.** One file, nothing to install, no .NET, no background service. Written in Rust.

<p align="center">
<img src="docs/assign.png" width="49%" alt="Tuning the brake: dead zone, a softer start and its curve">
<img src="docs/force.png" width="49%" alt="The Force page: the strongest force, what the wheel can do, and a slider for every kind of effect">
</p>

## Get started

1. Download `OpenFFBridge.exe` from the [releases](https://github.com/GameRiot6408/OpenFFBridge/releases) and start it.
   It asks for administrator rights, because only administrators may plug in a virtual device.
2. Click **Install HidHide** on the Devices page. If your PC has to restart for it, the app tells you.
3. On the Drive page, click a pedal and press yours. Do the same for the buttons. The wheel is found by itself.
4. On the Force page, tell it how strong your wheel is.
5. Press **Start bridge**, then start your game and pick the MOZA R5.

You need Windows 10 or 11 on an Intel or AMD PC, and a wheel with force feedback that Windows' game controller panel
(`joy.cpl`) shows.

> [!WARNING]
> Direct drive wheels are strong enough to hurt you. Start with a low force, keep your thumbs out of the spokes, and
> know the way out: **Ctrl + Shift + F12** stops the force from inside any game.

## Getting the force right

A game sends force as a percentage, not in newton metres. What 100% means is up to your wheel.

- **Your wheel can do** is its strongest torque at the power it is set to *now*. A 30 Nm motor with its power at 40%
  can do 12 Nm.
- **Strongest force** is what the game's 100% becomes. All the way to the right, it is the same as without the bridge.

Example: with 12 Nm available and the strongest force at 6 Nm, everything the game sends arrives at half strength.

## How it works

```mermaid
flowchart LR
    W[OpenFFBoard wheel] -->|steering| B
    P[Arduino pedals] --> B
    E[ESP32 buttons] --> B
    B{{OpenFFBridge}} -->|one input report| V[Virtual MOZA R5]
    V --> G[Your game]
    G -.->|force feedback| V
    V -.-> B
    B -.->|the same effects| W
```

Your devices are read through DirectInput the moment they change. The virtual wheel is a real USB HID device as far as
Windows can tell. It is made by [HIDMaestro](https://github.com/hifihedgehog/HIDMaestro)'s user-mode driver, with a
MOZA base's identity and layout and a standard USB force feedback (PID) interface. Effects from the game are decoded,
checked, and played on your wheel's own controller.

Three things look after your hands: force always fades in, a wheel that starts to shake by itself is calmed, and if
the game, the bridge or the whole PC hangs or crashes, the wheel stops pulling by itself within seconds.

<details>
<summary><b>What it changes on your PC, and how to undo it</b></summary>

- The first start of the bridge installs HIDMaestro's driver. Windows only accepts signed drivers, so it is signed on
  your PC with a key that is destroyed right afterwards. Its certificate, "OpenFFBridge (only on this PC)", is added to
  the trusted ones.
- Your settings are in `%LOCALAPPDATA%\OpenFFBridge`.
- HidHide is a separate program with its own entry in Windows' app list.

**Wheel › Remove from this PC** takes out the driver, the certificate and the settings. After that you can delete the
file.

</details>

## Games

The bridge does not know or care which game is running. It works with any game that supports one of the wheels it can
pose as: MOZA R3, R5, R9, R12, and R16 or R21.

Tried a game? [Tell us how it went](https://github.com/GameRiot6408/OpenFFBridge/issues/new?template=game.yml), so the
next person knows.

<details>
<summary><b>The game still sees my real devices</b></summary>

Another program, often Steam, may have had them open before the bridge started. The bridge takes them back by itself.
If it tells you that it could not, unplug the device and plug it back in.

</details>

<details>
<summary><b>The wheel pulls into the corner instead of out of it</b></summary>

Switch on **Reverse the direction** on the Force page.

</details>

<details>
<summary><b>Can I use it online?</b></summary>

It does not touch games in any way: no injection, no reading of memory. Still, some anti-cheat systems dislike virtual
controllers or HidHide. If a game complains, that is the reason, and it is the game's decision to respect.

</details>

## Build it yourself

You need [Rust](https://rustup.rs) and Visual Studio's C++ build tools.

```sh
cargo build --release                        # target/release/OpenFFBridge.exe
cargo test                                   # the logic, on any system
cargo run --features demo -- --demo          # the interface with a pretend rig
cargo run --release --example pc_check       # everything from game to wheel, as administrator
```

| Where | What |
| --- | --- |
| `src/core` | Everything that needs no Windows: mapping, the force feedback protocol, safety |
| `src/engine.rs` | The running bridge and its threads |
| `src/sys` | Windows: DirectInput, the virtual wheel, HidHide |
| `src/ui` | The interface, drawn with Direct2D |

## Thanks

To [HIDMaestro](https://github.com/hifihedgehog/HIDMaestro) by hifihedgehog for the driver,
[HidHide](https://github.com/nefarius/HidHide) by Nefarius for the hiding, and
[OpenFFBoard](https://github.com/Ultrawipf/OpenFFBoard) by Ultrawipf for the wheel this was made for.

## Licence

Copyright (C) 2026 OpenFFBridge contributors. OpenFFBridge is free software under the
[GNU General Public License](LICENSE), version 3 or any later version. You may use, change and share it. If you share a
changed version, or a program built on it, you have to share its source code under the same licence. It comes without any
warranty. The [parts made by others](THIRD-PARTY.md) keep their own MIT licence.

OpenFFBridge is not made, endorsed or supported by MOZA Racing. MOZA is a trademark of its owner and is only used here to
say what the bridge is compatible with.
