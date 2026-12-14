# Survival: Fountain of Youth on Apple silicon

This local prototype runs the supplied Steam build 26728037 with an ARM64
Unity 2022.3.7f1 Mac player. The shader conversion runs ahead of time. Unity
Mono compiles gameplay IL for ARM64 at runtime. The original gameplay and
Photon assemblies stay intact. The game, viewer and generated assets stay
under ignored directories.

## Play

Sign in to the Mac Steam client with an account that owns the game. Open
the app directly from Finder or run the command below from this folder.

```sh
open "out/Survival Fountain of Youth.app"
```

Keep `out/steam_appid.txt` beside the app. Steam's Play button still uses
the publisher's Windows launch configuration and reports “Invalid platform”
on macOS. The local app opens a resizable Retina window. It requests
1920 × 1080 initially and respects the game's own graphics preferences.
For a smaller unified memory budget, try 1280 × 720, Low or Medium and a
30 FPS limit. You can also launch a smaller window explicitly.

```sh
open "out/Survival Fountain of Youth.app" --args -screen-fullscreen 0 -screen-width 1280 -screen-height 720
```

### Temporal anti-aliasing

The game includes temporal anti-aliasing (TAA), but the original graphics
menu offers only Off, FXAA and SMAA. With the game closed, use the local
settings command from this folder to check or change the selection.

```sh
python3 mac_settings.py --status
python3 mac_settings.py --aa taa
```

Only the saved `Antialiasing` setting changes. Use `python3 mac_settings.py
--restore` to return to the original setting. While TAA is active the menu
displays Off. Applying graphics changes there can reset TAA. If that
happens, quit the game and run the TAA command again.

On the M5 Pro, TAA reduced rapid brightness variation in a stationary
foliage crop by 66% at 720p and 68% at 1080p compared with FXAA on Low.
It left a small trail after a sudden camera turn. See the [measurements
and limitations](diagnostics/README.md#measuring-foliage-shimmer).

### Controller input

The port builds [Unity Input System 1.6.3 for macOS](input/README.md)
with the Mac Xbox HID layouts and the game's existing controller paths.
On a private Mac co-op host, a Bluetooth DualSense moved the character and
turned the camera. The game used its PlayStation input path. Steam Input
reported zero emulated gamepads at the initial check. Steam remapping and
physical Xbox controllers still need live tests. See the [controller
checks](diagnostics/README.md#testing-controller-input).

### Online co-op

Use the in-game Multiplayer menu with the same region and game version on
both computers. The matching Photon version is `Coop_1842`. A private Mac
host has connected to the online service, entered the Island of Hope, saved
and reloaded. Two-way co-op with a separate licensed Windows player still
needs a live test. Host diagnostics recorded errors even when the game
completed the save and reload. Back up important saves before using a
prototype for ongoing play.

## Explore without Steam

```sh
open "out/FOY Island Viewer.app"
```

The viewer isolates graphics from gameplay and networking. It uses a fixed
daylight environment and the game camera's post-processing. It omits
gameplay-driven weather, volumetric scattering and some atmospheric effects.
Use the playable app to assess gameplay fidelity.

| Key | Action |
| --- | --- |
| 1 through 5 | Island of Hope, Copper, Iron, Sulfur or Bimini |
| Tab | Next viewpoint |
| WASD, Q / E, Shift | Fly, descend or ascend, move faster |
| Drag or arrows | Look around |
| T | Switch between temporal AA and the preset’s FXAA or SMAA |
| H, Esc | Toggle help, quit |

## Build from a local installation

Use an Apple silicon Mac, a selected Xcode installation with the macOS SDK,
CMake, Git, Python 3.13 and the .NET SDK. The local test machine uses Xcode
26.6. A working Metal device is required. Online play also needs a version of
macOS supported by the current Steam client. The ARM64 runtime targets macOS
11 or later. Compatibility checks on an M5 Pro cannot establish performance
or stability on an actual M1.

1. Put the original Windows installation under `game/`. The executable and
   `Survival Fountain of Youth_Data` should be directly inside that folder.
2. Select the matching Xcode with `DEVELOPER_DIR` if needed. Run the build
   below. The first run downloads pinned Unity packages, TextMesh Pro,
   Steamworks.NET and Python dependencies. It extracts the required runtime
   and C# compiler locally. The build never launches the game or signs in.
3. Optionally build the standalone viewer after the game is assembled.

```sh
RUN_METAL_TESTS=1 sh build.sh
.build/venv/bin/python renderer/build.py --viewer
```

For an existing environment with the packages in `requirements.txt`, set
`PYTHON` to the absolute interpreter path and use that interpreter for
follow-up commands. The build writes to `.build/` and `out/`. The apps are
locally signed. APFS allows copy-on-write data clones. Other file systems
may require several full copies of the game.

## Verification

* [Graphics](graphics/README.md) covers the source forks of MetalPort and
  HLSLcc, shader binding checks and optional full pipeline linking.
* [Compatibility](compatibility/README.md) covers mesh access, GPU Instancer,
  M1 resource limits and hardware compute tests.
* [Renderer](renderer/README.md) covers water seams, Metal validation,
  memory profiles and the five-island tour.
* [Steam](steam/README.md) describes the source-built Mac wrapper and
  native callback layout checks.
* [TextMesh Pro](text/README.md) covers the verified Unity package rebuild
  and why it submits only active glyph and decoration triangles to Metal.
* [Diagnostics](diagnostics/README.md) covers the optional signed test
  player, login, private room, save and reload checks.
  The [Windows co-op checklist](diagnostics/CROSSPLAY.md) separates the
  evidence from a single host from the remaining two-player tests.

[Initial feasibility study](research/PORTING.md), [framework survey](research/FRAMEWORKS.md)
and [early shader experiments](research/SHADERS.md) describe the research phase. The
current build and test commands above supersede the early prototypes.
