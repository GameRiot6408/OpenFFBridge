# Changelog

## 2.0.0

Rewritten from scratch in Rust: one small program without .NET, and a new interface.

**Better in games**

- Every control sits where a real MOZA base has it: throttle on Z, brake on Rz, clutch and handbrake on the sliders,
  paddles on buttons 13 and 14. If you bound your pedals with version 1, bind them once more.
- 128 buttons instead of 32.
- Springs, dampers, friction and fades arrive the way the game made them. Before, Windows lost most of their settings
  on the way.
- Directions arrive exactly. Version 1 could make force to one side a little weaker than to the other.
- At full strength, effects are passed on completely untouched. Version 1 made the steering force weaker while other
  effects were playing.
- The game never waits for your wheel's USB connection, and the bridge itself takes about 0.2 ms in each direction.

**Easier**

- One setting for the strongest force, in place of four that all did the same.
- The dashboard shows what goes where: a line from each device to what it drives, and the force coming back.
- A new wheel steers by itself. Pedals learn their travel and direction in one press.
- HidHide works right after it is installed, also for devices that are plugged in already. If a program had one of them
  open, it is taken back.
- "Remove from this PC" undoes everything.

**Safer**

- A shaking wheel is calmed first and only stopped if it keeps shaking.
- A steady pull lets go by itself when the game, the bridge or the whole PC hangs or crashes.
- If the program ever crashes, your wheel goes limp, the virtual wheel disappears, and games can see your own devices
  again.

Settings and assignments of version 1 are carried over.

## 1.0.0

The first version, written in C#.
