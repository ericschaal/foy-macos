# Survival: Fountain of Youth on Apple silicon

`foy` converts a local Windows Steam installation into a native ARM64 macOS
app. The optional [Mac launcher](launcher/README.md) can keep temporal
anti-aliasing enabled across preset changes and warm shaders during loading.
Finder and the CLI can start the game directly.

**Supported input** is Steam build `26728037`, Unity `2022.3.7f1`, Photon
`Coop_1842`. The converter checks the original files and leaves them in place.
This is a local release candidate. A physical M1 and two-way Windows co-op
remain on the [release checklist](RELEASE.md).

## Convert

Use an Apple silicon Mac with a working Metal device, Xcode and its macOS SDK,
CMake, Git, ARM64 Python 3.13 and the .NET SDK. Use `DEVELOPER_DIR` if more
than one Xcode is installed. Close the game and launcher before upgrading.

Point the CLI at the **Windows installation folder**, the executable inside
it or the matching `_Data` folder. The executable alone lacks the game data.
Steam metadata and the rest of the Windows Steam library are unnecessary.

```text
Windows install/
  Survival Fountain of Youth.exe
  Survival Fountain of Youth_Data/
```

```sh
./foy doctor "/path/to/Windows install"
./foy convert "/path/to/Windows install/Survival Fountain of Youth.exe" --launcher
./foy play --launcher
```

The second command builds the game without starting it. Sign in to the Mac
Steam client with an account that owns the game before using the third command.
Use the local app or launcher. Steam's Play button tries the publisher's
Windows launch configuration and reports “Invalid platform” on macOS.

* Omit `--launcher` on a new conversion for a game-only installation. Use
  `./foy play` or open `out/Survival Fountain of Youth.app` in Finder.
* With the input under `game/`, simply run `./foy convert`. Alternatively set
  `FOY_GAME_DIR`. An explicit path takes precedence. `./build.sh` forwards
  its arguments to `./foy convert`.
* Use `-o "/path/to/Mac Games"` to choose another output directory. Supply the
  same `-o` to commands that operate on it. Relative paths start at your shell's
  working directory. The default is `out/` beside the CLI.
* The first conversion downloads pinned Python and Unity packages, the Unity
  player update and Steamworks.NET into `.build/`. It extracts the required
  components locally. A warm cache supports `--offline`. The Windows input is
  about 24.4 GB. APFS allows copy-on-write clones on the same volume. Other
  layouts may need several full copies plus room for dependencies and rollback.

## Optional settings

A fresh conversion follows the game. Use its graphics menu to pick Low,
High, Ultra or another preset, change the resolution and switch window
mode. Neither the CLI nor the launcher sends screen or quality arguments.
With **Use game setting**, the selected preset also controls AA.
The playable app keeps the original native-resolution and fullscreen
defaults. You can resize the Mac window in windowed mode.

The launcher's **Play** button saves and starts the game. **Save** records
both choices for the next launch. **Restore Defaults** gives AA back to the
game and disables shader warmup. The CLI uses the same `foy-fixes.json`.

```sh
./foy fixes
./foy fixes --aa taa
./foy fixes --prewarm
./foy fixes --no-prewarm
./foy fixes --reset
```

| Option | Choices | Effect |
| --- | --- | --- |
| `--aa` | `game`, `taa`, `fxaa`, `smaa`, `off` | Applied to eligible game cameras on each render. Works when opening the game directly. |
| Shader warmup | `--prewarm`, `--no-prewarm` | Optional. Tries to move work to startup and scene loads. Disabled by default. |
| `play --prepare-shaders` | One launch | Start the game and submit the full shader list. Allow several minutes the first time. |
| `convert --memory` | `game` or `compact` | Build-time texture streaming and upload budgets. Reconvert to switch. |

**For foliage shimmer**, try `./foy fixes --aa taa`. Changes take effect on the
next launch. TAA stays active through in-game graphics changes, even when the
menu shows Off. The [post-processing source](postprocessing/README.md) selects
the effective mode without editing the saved game preference. Use `--aa game`
to follow the current menu selection again. `--aa off` actively disables AA.
The override leaves texture detail, shadows, foliage, ambient occlusion
and all other preset choices to the game. [Two live preset tests](diagnostics/README.md#changing-presets-with-and-without-taa)
compared the saved choices and active camera on Low, High and Ultra.

TAA reduced rapid brightness variation in a stationary foliage crop by 66% at
720p and 68% at 1080p against FXAA on Low on the test M5 Pro. Sudden turns
can leave a small trail. See [measurements](diagnostics/README.md#measuring-foliage-shimmer).
The straight [shadow cascade boundary](diagnostics/README.md#sharp-shadow-boundaries)
remains visible in some scenes.

**For first-use stalls**, choose how long you want to wait.

* **Prepare the full list once.** Run `./foy play --prepare-shaders`.
  This launches the game directly. The first launch can pause for several
  minutes, so do this before joining a co-op session. It leaves the saved
  warmup and AA settings alone.
* **Limit startup work on normal launches.** Run `./foy fixes --prewarm`
  or select **Warm up shaders**. The player tries the same list and stops
  starting new batches after two seconds. A batch in progress can finish
  later. Each scene load gets a smaller budget. Use `./foy fixes --no-prewarm`
  to disable this independently of AA.

The [warmup plan](graphics/README.md#optional-startup-and-scene-warmup)
includes 1,702 combinations from all 17 scenes. Metal manages the
on-disk compiler cache. The game can still create additional pipelines
as weather, cameras, lighting, effects or render targets change.
In an [offscreen test on an M5 Pro](renderer/README.md#measurements-with-the-complete-list),
Unity spent 117.9 seconds on warmup the first time and 0.23 seconds on
the repeat. These timings exclude the rest of loading. If you're seeing
first-use stalls, try the full pass once before playing online. The
optional checkbox keeps future attempts short if the cache changes.

**For an 8 GB Mac**, a starting point for testing is a smaller texture budget,
a 720p window, Low or Medium and the game's 30 FPS limit. This profile still
needs testing on a physical M1.

```sh
./foy convert "/path/to/Windows install" --launcher --memory compact --aa taa
```

The compact build sets a 1536 MiB texture streaming budget and a 64 MiB
upload buffer. A fresh conversion uses the game's budgets. The ARM64 game
and launcher target macOS 11. Playing online also requires a macOS release
supported by your Steam client.

## Verify, update and recover

```sh
./foy test --offline
./foy verify "/path/to/Windows install" --offline --gpu --json
./foy clean
```

`doctor` checks tools, input names and sizes. `convert` and `verify` hash all
228 supported source files. Every conversion runs the compiler, links the
matched render pipelines, signs a private candidate locally and checks
ARM64 compatibility, Metal kernels and [co-op data](diagnostics/CROSSPLAY.md).
`verify` repeats the installed bundle checks. Add `--gpu` to exercise the
compute kernels. `test` runs isolated source tests without the game, Steam
or GPU. Omit `--offline` to provision missing Python packages.

Each command supports `--json`. Progress goes to stderr. Exit codes are 0
for success, 1 for a failed check or operation and 2 for invalid arguments.
Use `./foy COMMAND --help` for flags.

Keep the game, optional `FOY Launcher.app`, `steam_appid.txt`, `manifest.json`,
`foy-checks.json` and `foy-fixes.json` together in their own folder.
Keep that folder writable for the launcher. The generated apps use local
ad-hoc signatures. No game files, converted apps or user data belong in Git.

* Rerun `convert` to update. The previous launcher choice, memory budget,
  AA override and shader warmup setting carry forward unless specified.
  Use `--no-launcher` to remove the launcher on the next conversion.
  `--reset` restores the AA and shader warmup defaults.
  An upgrade from the early display launcher preserves its AA choice and
  leaves the old screen settings in the backup.
* The installer preserves the previous build in a hidden `.foy-backup-*`
  folder. `./foy rollback` swaps the last conversion and its settings back.
  If publication was interrupted, run `./foy recover` before retrying.
  Neither command restores or rewrites game saves.
* If the launcher reports an invalid `foy-fixes.json`, quit it and move
  that file aside. A missing file leaves AA to the game. Save a new choice
  using the launcher or `./foy fixes --aa taa`.
* `./foy clean` previews obsolete test copies. `--apply` removes the recognized
  copies. `--captures` also selects eligible raw diagnostic frames. Keep those
  frames if you plan to repeat visual comparisons. Rollbacks stay intact.
* Existing Mac saves and preferences keep the original `local.foy.prototype`
  identity. Back up important saves before testing. If you previously used
  `mac_settings.py`, its `--restore` command remains available for that earlier
  preference backup. The launcher does not need it.

## Online play and controllers

Use Multiplayer in the game. Match the Photon region and `Coop_1842` version
on both machines. A private Mac host reached the Island of Hope, saved and
reloaded. A second licensed Windows client is needed to test joining in
both directions. The diagnostic host still logs [loading, save and exit
errors](diagnostics/ERRORS.md). See the [private co-op checklist](diagnostics/CROSSPLAY.md).

A Bluetooth DualSense moved the character and camera on the private host.
The game used its PlayStation input path. Steam Input remapping and physical
Xbox controllers still need [live tests](input/README.md#steam-input-and-live-verification).

## How it works

The ARM64 Unity player runs the original gameplay and networking assemblies
through Mono. The converter translates Direct3D shader bytecode into Metal
source ahead of time. The compiler and pipeline link checks run locally.
Unity still creates GPU pipelines at runtime and Metal manages its own cache.
Mono compiles managed game code for ARM64 at runtime. The game process
uses no Windows player, Wine or Rosetta.

| Area | Source and evidence |
| --- | --- |
| CLI and installation | [Commands](converter/cli.py), [pipeline](converter/pipeline.py), [publication](converter/publish.py), [release checks](RELEASE.md) |
| Platform support | [Unity inputs](runtime.py), [CPU mesh access and M1 checks](compatibility/README.md), [Steamworks.NET](steam/README.md) |
| Rendering | [MetalPort and HLSLcc forks](graphics/README.md), [TextMesh Pro](text/README.md), [post-processing](postprocessing/README.md) |
| Input and diagnostics | [Input System](input/README.md), [isolated player](diagnostics/README.md), [renderer lab](renderer/README.md) |
| Earlier research | [Feasibility](research/PORTING.md), [framework survey](research/FRAMEWORKS.md), [shader experiments](research/SHADERS.md) |

## Explore without Steam

The optional island viewer is a separate graphics fixture. Build it after
a default-output conversion using `.build/venv/bin/python renderer/build.py --viewer`.
Set `FOY_GAME_DIR` first for an external Windows input. Open
`out/FOY Island Viewer.app`. Weather and some gameplay-driven effects are absent.

| Key | Action |
| --- | --- |
| 1 through 5 | Island of Hope, Copper, Iron, Sulfur or Bimini |
| Tab | Next viewpoint |
| WASD, Q / E, Shift | Fly, descend or ascend, move faster |
| Drag or arrows | Look around |
| T | Switch between temporal AA and the preset’s FXAA or SMAA |
| H, Esc | Toggle help, quit |
