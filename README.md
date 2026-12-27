# Survival: Fountain of Youth on Apple silicon

`foy` converts a local Windows Steam installation into a native ARM64 macOS
app. The [Rust compiler and packager](compiler/README.md) run the complete
conversion without Python. The optional [settings panel](runtime/native/README.md)
shares the game's executable. It can keep temporal anti-aliasing enabled
across preset changes, prepare shaders on first launch and save local hang
reports.

**Supported input** is Steam build `27436499`, Unity `2022.3.7f1`, Photon
`Coop_1854`. The converter checks the original files and leaves them in place.
This is a local release candidate. A physical M1 and two-way Windows co-op
remain on the [release checklist](RELEASE.md).

## Convert

Use an Apple silicon Mac with a working Metal device, Xcode and its macOS SDK,
stable Rust with Cargo, CMake, Git and an ARM64 .NET runtime. The converter
runs Unity’s pinned Roslyn compiler through `dotnet`. Use `DEVELOPER_DIR` if more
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
Use the local app. Steam's Play button tries the publisher's
Windows launch configuration and reports “Invalid platform” on macOS.

If **Open Steam to play** appears, choose **Open Steam**, sign in and wait
for your Library. Click **Play** in the launcher or reopen the Mac game
in Finder. If an earlier build closes during loading, check the
[Steam startup notes](integrations/packages/steam/README.md#live-checks) before changing graphics settings.

Allow time for the first launch after conversion. Two newly signed test
builds took 45–55 seconds to reach Unity on an M5 Pro, before the optional
shader progress window could appear. With the embedded launcher, the first
panel preview took about a minute to appear. The next preview opened
immediately. Subsequent game launches reached Unity in about a second.

* The converter produces one `out/Survival Fountain of Youth.app`. With
  `--launcher`, opening it in Finder shows settings first. Click **Play**
  to start Unity. `./foy play --launcher` also shows the panel.
* `./foy play` starts the game directly, with your saved settings.
  Omit `--launcher` on a new conversion to skip the panel in Finder too.
* Add `--coop-patch` to `convert` for the experimental [co-op receive patch](integrations/packages/coop/).
  It runs in the regular app in `out/`. Start with the guest if buildings appear
  slowly on that Mac. Include the flag on each rebuild to keep it.
* With the input under `game/`, simply run `./foy convert`. Alternatively set
  `FOY_GAME_DIR`. An explicit path takes precedence.
* Use `-o "/path/to/Mac Games"` to choose another output directory. Supply the
  same `-o` to commands that operate on it. Relative paths start at your shell's
  working directory. The default is `out/` beside the CLI.
* On first use, the shell entry point builds the Rust CLI from the root `Cargo.lock`.
  Conversion also builds the native shader tools. The converter fetches
  pinned Unity archives, the player update, three Unity packages and
  Steamworks.NET. Use `--cache DIR` or `FOY_CACHE` for these inputs and the
  shader cache. The default is `.build/`. Cargo has its own registry cache.
* Use `--offline` once Cargo and the vendor inputs are cached. `./foy runtime`
  provisions just the player and compiler. Initial setup needs about 4 GB
  for temporary Unity downloads. It keeps around 121 MiB of verified runtime
  and compiler files for reuse. Installer archives you provide under
  `<cache>/runtime/` stay in place. The CLI extracts selected files directly
  without running the Unity installer or opening an editor project.
* Windows data totals 24.4 GB. The player, temporary conversion and any
  previous build need space too. APFS can share unchanged data between
  copies on the same volume. Other filesystems may store every byte again.

## Optional settings

A fresh conversion follows the game. Use its graphics menu to pick Low,
High, Ultra or another preset, change the resolution and switch window
mode. Neither the CLI nor the launcher sends screen or quality arguments.
With **Use game setting**, the selected preset also controls AA.
The playable app keeps the original native-resolution and fullscreen
defaults. You can resize the Mac window in windowed mode.

The launcher's **Play** button saves and starts the game. **Save** records
your choices for the next launch. **Restore Defaults** gives AA back to the
game and disables shader preparation and hang reports. The CLI uses the
same `unity-port-fixes.json`.

```sh
./foy fixes
./foy fixes --aa taa
./foy fixes --prewarm
./foy fixes --no-prewarm
./foy fixes --hang-reports
./foy fixes --no-hang-reports
./foy fixes --reset
```

| Option | Choices | Effect |
| --- | --- | --- |
| `--aa` | `game`, `taa`, `taa-shared`, `fxaa`, `smaa`, `off` | Applied to eligible game cameras on each render. Works when opening the game directly. |
| Shader warmup | `--prewarm`, `--no-prewarm` | Prepare all known entries with progress on first launch, then limit subsequent work. Off by default. |
| Local hang reports | `--hang-reports`, `--no-hang-reports` | Sample the game's threads during sustained stalls. Off by default. |
| `play --prepare-shaders` | One launch | Start the game and submit the full shader list. Allow several minutes the first time. |
| `convert --memory` | `game` or `compact` | Build-time texture streaming and upload budgets. Reconvert to switch. |

**For foliage shimmer**, try `./foy fixes --aa taa`. Changes take effect on the
next launch. TAA stays active through in-game graphics changes, even when the
menu shows Off. The [post-processing source](integrations/packages/postprocessing/README.md) selects
the effective mode without editing the saved game preference. Use `--aa game`
to follow the current menu selection again. `--aa off` actively disables AA.
The override leaves texture detail, shadows, foliage, ambient occlusion
and all other preset choices to the game. [Two live preset tests](diagnostics/README.md#changing-presets-with-and-without-taa)
compared the saved choices and active camera on Low, High and Ultra.

**Shared TAA is an opt-in preview.** After converting with this version,
use `./foy fixes --aa taa-shared` or **TAA (shared color, preview)** to
[avoid a duplicate HDR output](integrations/packages/postprocessing/README.md#shared-temporal-color).
Use `./foy fixes --aa taa` to return to regular TAA. Regular TAA and
**Use game setting** retain their existing render paths. The preview saved
about 0.14 ms in an isolated M5 Pro test. A gameplay FPS gain and physical
M1 behavior are unconfirmed.

TAA reduced rapid brightness variation in a stationary foliage crop by 66% at
720p and 68% at 1080p against FXAA on Low on the test M5 Pro. Sudden turns
can leave a small trail. See [measurements](diagnostics/README.md#measuring-foliage-shimmer).
The straight [shadow cascade boundary](diagnostics/README.md#sharp-shadow-boundaries)
remains visible in some scenes.

### Preparing shaders

Select **Warm up shaders** or run `./foy fixes --prewarm`. On the first
enabled launch the player submits the [full catalog](titles/foy/GRAPHICS.md#optional-startup-and-scene-warmup)
before entering multiplayer. A separate window shows the number submitted,
percentage and elapsed time. Allow a few minutes on a new Mac. The panel
stays out of the way if you switch to another application.

The player remembers completion for this rendering build, macOS build and
GPU model. On subsequent launches it starts batches for at most two seconds
at startup and 250 ms per scene. A batch in progress can take longer. Metal
manages its own disk cache. Weather, lights, effects, mesh layouts and render
targets can still produce new pipelines during play.

[Private host tests](diagnostics/README.md#measuring-shader-warmup) on an
M5 Pro submitted all 1,702 entries from 17 scenes in 42.42 seconds, then
repeated them in 0.35 seconds. These timings exclude the rest of loading.
They do not predict the first launch on another Mac.

* Use `./foy fixes --no-prewarm` to turn the option off.
* With the game closed, `./foy play --prepare-shaders` forces a full pass
  and opens the game without changing any saved option. This can refresh
  the completion record if you suspect eviction from the Metal cache.
* After two interrupted automatic passes the player uses the shorter
  schedule. The manual command lets you try again.

### Capturing a freeze

Select **Save local hang reports** or run `./foy fixes --hang-reports`
before launching. If the main queue stops responding, the player starts
a local sample after about eight seconds. If practical, give it another
few seconds before force-quitting. Use Finder's **Go to Folder** to open
`~/Library/Logs/UnityPort-local.foy.prototype`. The [recorder](runtime/native/README.md#local-hang-reports)
keeps up to six private reports containing game thread stacks, library paths,
compiled method locations and recent CPU and memory measurements. It sends nothing. Check reports
before sharing them. Turn it off with `./foy fixes --no-hang-reports`.

```sh
./foy hangs
./foy hangs "/path/to/Hang-example.sample.txt" --json
```

`hangs` reads the most recent report or one you select. It shows main-thread
and worker activity, CPU use before and during the pause and recent memory
use. With matching local files it can identify Unity, Mono, gameplay and
networking calls. Use `--json` for the longer call paths and lookup counts.
Check `sample.complete` as well as the command exit code. A force-quit
can leave a partial report with useful stacks. Both output modes omit
raw addresses, thread labels and local paths.

A report can capture a slow load. It can miss a frozen simulation while
the main queue continues responding. It skips full shader preparation.
For abrupt crashes, check macOS Diagnostic Reports separately. See the
[co-op investigation](diagnostics/ERRORS.md#host-freezes).

### Testing on an 8 GB Mac

A starting point for testing is a smaller texture budget,
a 720p window, Low or Medium and the game's 30 FPS limit. This profile still
needs testing on a physical M1.

```sh
./foy convert "/path/to/Windows install" --launcher --memory compact --aa taa
```

The compact build sets a 1536 MiB texture streaming budget and a 64 MiB
upload buffer. A fresh conversion uses the game's budgets. The compact
player still [peaked at 6.85–6.86 GiB](diagnostics/README.md#compact-memory-measurements)
on a 48 GB M5 Pro at 720p Low. Allow room for macOS and Steam.

The ARM64 executable targets macOS 11. Playing online also requires
a macOS release supported by your Steam client.

## Verify, update and recover

```sh
./foy test --offline
./foy verify "/path/to/Windows install" --offline --gpu --json
```

`doctor` checks tools, input names and sizes. Add `--full` to hash the input.
`convert` and `verify` hash all
228 supported source files. Every conversion runs the compiler, links the
matched render pipelines, signs a private candidate locally and checks
ARM64 compatibility, Metal kernels and [co-op data](diagnostics/CROSSPLAY.md).
`verify` checks the installed bundle against the Windows and runtime inventories
and the signed shader receipt. It needs no translation cache. Add `--gpu` to
compile the installed shaders, link pipelines and exercise the compute kernels.
`test` runs the Rust and native fixtures
without game files, Steam or a GPU. It requires rustfmt and Clippy.

Each command supports `--json`. Progress goes to stderr. Exit codes are 0
for success, 1 for a failed check or operation and 2 for invalid arguments.
Use `./foy COMMAND --help` for flags.

Keep the app, `steam_appid.txt`, `manifest.json`, `foy-checks.json`
and `unity-port-fixes.json` together in a writable folder. The converter signs
the app locally with an ad-hoc signature. No game files, converted apps or user data belong in Git.

* Rerun `convert` to update. The previous launcher choice, memory budget,
  AA override, shader warmup and hang reporting choices carry forward.
  Use `--no-launcher` to omit the panel and `--reset` to restore runtime
  defaults. Updating requires a complete current installation with a
  verification receipt. For an older format, choose a fresh output directory.
* The installer preserves the previous build in a hidden `.unity-port-backup-*`
  folder. `./foy rollback` swaps the last conversion and its settings back.
  If publication was interrupted, run `./foy recover` before retrying.
  Neither command restores or rewrites game saves.
* If the launcher reports an invalid `unity-port-fixes.json`, quit it and move
  that file aside. Reopen the launcher and **Save** a new choice to
  restore it before using the CLI.
* Mac saves and preferences use the `local.foy.prototype` identity.
  In Finder, choose **Go → Go to Folder** and paste
  `~/Library/Application Support/local.foy.prototype/`.
  Back up `saves/` for solo play and all of `saves_coop/` for multiplayer,
  including `saves_coop/players/`. Conversion and rollback leave them alone.

## Online play and controllers

Use Multiplayer in the game. Match the Photon region and `Coop_1854` version
on both machines. A private Mac host reached the Island of Hope, saved and
reloaded. A second licensed Windows client is needed to test joining in
both directions. The diagnostic host still logs [loading, save and exit
errors](diagnostics/ERRORS.md). Two co-op host freezes on an M5 required
force-quitting. Their cause remains open. See the [private co-op checklist](diagnostics/CROSSPLAY.md).

A Bluetooth DualSense moved the character and camera on the private host.
The game used its PlayStation input path. Steam Input remapping and physical
Xbox controllers still need [live tests](integrations/packages/input/README.md#steam-input-and-live-verification).

## How it works

The ARM64 Unity player runs the original gameplay and networking assemblies
through Mono. The converter translates Direct3D shader bytecode into Metal
source ahead of time. The compiler preserves existing scene color where a
[masked volume effect](titles/foy/GRAPHICS.md#masked-volume-effects) would leave
pixels unwritten. The [underwater checks](diagnostics/README.md#underwater-camera)
cover both sides of the waterline. The compiler and pipeline link checks run locally.
Unity still creates GPU pipelines at runtime and Metal manages its own cache.
Mono compiles managed game code for ARM64 at runtime. The game process
uses no Windows player, Wine or Rosetta.

| Area | Source and evidence |
| --- | --- |
| CLI and installation | [Commands](cli/src/main.rs), [conversion](cli/src/convert.rs), [title profile](titles/foy/profile.toml), [publication](cli/src/publish/), [release checks](RELEASE.md) |
| Platform support | [Unity packager](compiler/crates/packager/), [CPU mesh access and M1 checks](cli/compatibility/README.md), [Steamworks.NET](integrations/packages/steam/README.md) |
| Rendering | [HLSLcc and Metal translation](titles/foy/GRAPHICS.md), [TextMesh Pro](integrations/packages/text/README.md), [post-processing](integrations/packages/postprocessing/README.md) |
| Input and diagnostics | [Input System](integrations/packages/input/README.md), [co-op audit](diagnostics/CROSSPLAY.md), [hang reports](diagnostics/ERRORS.md#host-freezes) |
| Testing | [Developer checks](RELEASE.md#developer-checks), [rendering measurements](diagnostics/VIEWER.md), [private host checks](diagnostics/README.md) |

## Porting another Unity game

`./foy` selects the [FOY profile](titles/foy/README.md) for the shared
[converter](cli/README.md). To use your own profile, pass its path before
the command. Choose a separate output directory for each game.

```sh
./unity-port --profile /path/to/profile.toml doctor "/path/to/Windows install" --full
./unity-port --profile /path/to/profile.toml convert "/path/to/Windows install" -o "ports/My Game"
```

The [profile guide](cli/README.md) describes the supported Unity build,
inventory format and package requirements. A stock player needs no Steam
or launcher. A different engine version or a required native plug-in without
a Mac implementation needs additional work.

## Repository layout

| Directory | Responsibility |
| --- | --- |
| [compiler](compiler/README.md) | Independent Rust workspace for Unity data, shaders and macOS packaging |
| [cli](cli/README.md) | Profile loading, builds, verification, installation and recovery |
| [integrations](integrations/README.md) | Optional managed package recipes and shader capabilities |
| [runtime](runtime/native/README.md) | Optional native startup, embedded settings panel and hang recorder |
| [titles/foy](titles/foy/README.md) | Title profile, input hashes, expected results and notes |

Run `make source` to export the complete `foy-mac` converter and the standalone
`unity-mac` compiler from the current commit. Use `make -C compiler source`
for the compiler alone. The archives in `dist/` exclude game data, captures,
Python, experiments and generated binaries.

The Git checkout keeps earlier C# instrumentation and research in `experiments/`.
The [diagnostic notes](diagnostics/README.md) distinguish current checks from
measurements made with the private host and island viewer.
