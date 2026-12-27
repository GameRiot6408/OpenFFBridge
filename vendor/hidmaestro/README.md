# HIDMaestro's driver

These two files are what makes Windows see a USB wheel. They are part of
[HIDMaestro](https://github.com/hifihedgehog/HIDMaestro) by hifihedgehog and are used here under
its [MIT licence](LICENSE), unchanged.

They come from the official release
[v2.4.3](https://github.com/hifihedgehog/HIDMaestro/releases/tag/v2.4.3), where they are embedded
in `HIDMaestro.Core.dll` as `HIDMaestro.Native.x64.HIDMaestro.dll` and
`HIDMaestro.Native.x64.hidmaestro.inf`.

| File | SHA-256 |
| --- | --- |
| `HIDMaestro.dll` | `8abadf8359682a6fab9cb5b1f7b4b05f16937d31bb2737ae164581d56ae28479` |
| `hidmaestro.inf` | `9e56309ca689fc9daecb33106615c6298070ee44efcefced1f35385388dfcec2` |

The driver runs in user mode, so a mistake in it cannot crash Windows' core. OpenFFBridge installs
it once, at the first start of the bridge, and removes it again with "Remove from this PC".
