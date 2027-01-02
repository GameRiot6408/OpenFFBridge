# Changelog

## 2.0.0

The first public version. It merges any number of controllers into one virtual MOZA wheel, and hands the game's force feedback to your real motor.

- **Games see a MOZA R3, R5, R9, R12, or R16/R21** with every control where a real base has it: throttle on Z, brake on Rz, clutch and handbrake on the sliders, paddles on buttons 13 and 14, up to 128 buttons and a D-pad.
- **Force feedback is passed on, not imitated.** Every kind of effect is played by your wheel's own controller. At full strength nothing is changed on the way, and the bridge itself takes about 0.2 ms in each direction.
- **Assigning takes one movement.** Rest position, travel and direction of a pedal are learned from it. A new wheel steers by itself.
- **Your real devices are hidden from games** while the bridge runs, and come back afterwards. HidHide is installed with one click and works right away.
- **Everything reconnects by itself**, also in another USB port and in the middle of a race.
- **It looks after your hands.** Force fades in, a shaking wheel is calmed, and a steady pull lets go when the game, the bridge or the whole PC hangs or crashes. Ctrl + Shift + F12 stops it at any time.
- **Built-in shifter telemetry (no SimHub required).** Optional zero-overhead telemetry bridge in the new **Addons** tab auto-detects Assetto Corsa / ACC / AC Evo, BeamNG.drive (OutGauge UDP), Project CARS 1–3 / AMS2, and ETS2 / ATS, streaming live RPM, clutch, throttle, speed and gear straight to a FlatShift Active FFB shifter with live quick controls.
- **Installable FlatShift Configurator addon.** Install, update, or uninstall the full offline FlatShift Configurator & firmware pack directly inside OpenFFBridge; opening it automatically releases the shifter COM port so USB Web Serial connects cleanly.
- **Remove from this PC** undoes everything it ever changed.

### Licence

OpenFFBridge is now under the GNU General Public License, version 3 or later, so versions made from it stay open source too. The test versions 2.0.0-rc.1 and rc.2 were released under the MIT licence.

### Coming from version 1

The C# version was never published. If you have it, your settings and assignments are carried over. Bind your pedals once more in your games, because they now sit where a real MOZA base has them.
