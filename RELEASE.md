# Local release checklist

This checklist covers the [Survival: Fountain of Youth profile](titles/foy/profile.toml)
with an owned Windows installation. The playable output is for local use. Keep the game, downloaded
packages, generated assets, signatures, test captures and private logs out of
source control. Keep the original Windows folder available for verification.

## Evidence and open checks

On 17 December 2026 the profile-driven converter built and signed the
FOY player offline on an Apple M5 Pro with 48 GB of unified memory. The
installed app passed verification against the Windows input. The shader
plan, 1,702 warmup rows, scenes and gameplay assemblies matched the prior
build. The native entry, two rebuilt bridges, shader tag and resource
names changed. This check did not launch the game.

A second synthetic Unity fixture went through conversion, signing and Metal
verification using the stock entry without Steam or package replacements.
It tests the packaging path. It provides no gameplay or multiplayer evidence.

The Rust build on 16 December 2026 passed offline conversion from an
exported source kit, starting with original vendor archives and zero shader
cache hits. The signed player rendered with Steam and Metal and exited
normally. The temporary home separated save files, but macOS still shared
[display preferences](diagnostics/README.md#isolating-display-preferences)
with the playable app. With the embedded launcher, the game window
appeared in one second on a repeat launch and the full warmup marker
completed at 43 seconds. A first signed preview took 65 seconds including
the four-second preview. A repeated preview took four seconds. The broader
gameplay measurements below are from the preceding prototype on 14–15
December and need to be repeated on the Rust-built player.

| Area | Evidence | Still to check |
| --- | --- | --- |
| Conversion | Build 26728037 passed the 228-file inventory. The signed player contains seven native binaries with ARM64 support and macOS deployment targets at or below 11. | Repeat on an 8 GB M1. |
| Compact memory | Two [720p Low host runs](diagnostics/README.md#compact-memory-measurements) with TAA and hang reports peaked at 6.85–6.86 GiB on the M5 Pro. | Measure pressure and swap during longer travel with a guest on an 8 GB M1. |
| Metal | 25,522 distinct packed programs compiled. All 27,035 requested stage pairs linked, including two shared-color layouts. 126 game and 36 Unity compute records compiled. Dispatch, Crest and FFT checks passed. | Three particle fragments have no exact vertex match. Exercise mesh instancing in live scenes. [Details](titles/foy/GRAPHICS.md#pipeline-linking) |
| Shared TAA preview | [HDR readbacks](integrations/packages/postprocessing/README.md#shared-temporal-color) matched. An M5 capture showed one color output and alternating history textures. All five preset checks, a live resize and eight underwater views passed. | Verify on a physical M1. Keep the preview opt-in. The isolated draw saving does not establish a gameplay FPS gain. |
| Shader warmup | The [first enabled host run](diagnostics/README.md#measuring-shader-warmup) submitted all 1,702 entries before multiplayer in 42.418 s. The repeat used 0.347 s. The progress helper was visible above the Unity player. The [five-launch sequence](diagnostics/VIEWER.md#measurements-with-the-complete-list) confirmed coverage across all islands. | Measure first-use frames on a new installation and a physical M1. Cache retention depends on the device. |
| Underwater | All eight [camera views](diagnostics/README.md#underwater-camera) passed at Low 720p and Ultra 1080p with Metal validation. The seabed retained scene detail before fog. | Check swimming, waterline crossings, day and night on an M1 and compare with Windows. |
| Visual checks | Both normal and low-memory viewer tours passed all 14 views. The clear-water controls passed. | The strict ocean test failed with one exposed pixel in 108 live frames and ten in 16 extreme displacement frames. No aligned line was measured. Keep the zero-gap test. [Method](diagnostics/VIEWER.md#ocean-coverage) |
| TAA | A private Mac host retained active temporal jitter, motion vectors and depth after applying Off, resizing from 1280 × 720 to 1600 × 900 and back, and restarting. The underlying AA field stayed Off. | Check more camera transitions, resolutions and fast pans on M1. [Procedure](diagnostics/README.md#verifying-the-persistent-taa-override) |
| Presets | [Paired private host runs](diagnostics/README.md#changing-presets-with-and-without-taa) matched the game’s saved choices and live graphics values across Low, High, Ultra, manual FXAA and Low again. Only the effective AA changed. | These runs used the game's settings API. Check the actual menu with mouse and controller. |
| Launcher | The signed [AppKit test](runtime/native/README.md#developer-checks) exercises the Play button through a same-process restart into a substitute Unity entry point. The signed game was tested separately with the panel in preview mode and direct play with Steam. | Repeat Finder → Play on M1. On the development Mac, a second launch retained the fullscreen mode and resolution chosen in game. |
| Multiplayer | The offline comparison checked 148 managed assemblies, six byte-identical gameplay and networking assemblies, 17 scenes and five scene streams. One private Mac host connected, saved and reloaded. | Two licensed players must join one another in both directions. No Windows peer was available. [Test matrix](diagnostics/CROSSPLAY.md) |
| Exit from menu | One integrated-player run exited with status 0 and logged a null reference in `JoinWindow.OnDisable`. The two menu frames and offsets also occur in the December 14 prototype log. | Compare the game at shutdown on Windows. The trace predates this launcher. |
| Stability | [Four traced hosts](diagnostics/ERRORS.md) exited normally with zero errors during control. The original game and Photon emitted the loading, saving and exit errors. | Strict diagnostics still fail. Compare frequency and timing on Windows. Investigate any recurrence during control. |
| Host freezes | macOS confirmed two force-quits. The [opt-in recorder](runtime/native/README.md#local-hang-reports) identified a deliberate sleep in all 148 main-thread samples on recovery and all 74 after a forced exit. The offline `foy hangs` command checks local native and C# symbols. Two further [private walks](diagnostics/README.md#walking-a-private-host) completed on Low and Ultra. | Determine the cause on a live co-op host with another player. Existing logs lack samples of the actual hangs. Check the [reproduction plan](diagnostics/ERRORS.md#host-freezes). |
| Controller | A Bluetooth DualSense operated both sticks in the private world using the game's PlayStation path. | Verify remapping through Steam Input and test a physical Xbox controller. |

## Repeatable checks

On an Apple silicon Mac, point the CLI at a supported Windows folder and
choose a new output directory for the first-install test.

```sh
export FOY_GAME_DIR="/path/to/Windows install"
./foy doctor --full --json
./foy test
make test-ui
make -C compiler test-gpu
./foy convert -o "ports/Release Test" --launcher --aa taa --memory compact
./foy verify -o "ports/Release Test" --offline --gpu --json
```

1. Inspect `foy-checks.json`. Check `crossplay`, `binaries`, `hardware`
   and `shaders`. Confirm `launcher_mode` is `embedded` and only one
   app is present at the top level. Use `./foy play --launcher` and Finder
   to open the panel. Use `./foy play` to skip it. Pass the same `-o` to
   each CLI command. Run `verify --gpu` on the target Mac too. The build
   machine’s device report only establishes results for that machine.
   The offline co-op audit should report `network_tested: false`.
2. With Steam closed on a test Mac, change a launcher option and click
   **Play**. Confirm that the prompt preserves the selection without
   writing to disk. Check a direct CLI launch too. Choose **Open Steam**,
   sign in, then retry from the launcher and confirm the game reaches the menu.
   Check [display isolation](diagnostics/README.md#isolating-display-preferences)
   before testing any screen overrides. Change a launcher setting and reopen it.
   Reconvert without new options. Confirm the previous preferences and
   launcher remain. Use `--reset --memory game --no-launcher` on another
   conversion to exercise the defaults. Run `rollback` with the same `-o`
   and check that the previous choices return.
3. In an isolated test profile, run the [private host checks](diagnostics/README.md)
   and the [Windows join matrix](diagnostics/CROSSPLAY.md). Compare water
   and foliage with the [prototype measurements](diagnostics/VIEWER.md).
   Share only sanitized outcomes. Room codes, account identifiers, save
   data and raw player logs are private.
4. On an 8 GB M1, compare the game and compact memory budgets using the same
   island, weather, camera path, resolution and frame cap. Record load time,
   peak memory, swap growth and frame-time percentiles. Include a second
   island, ocean travel and save/reload. Check the [M1 limits](cli/compatibility/README.md)
   separately from measured gameplay.
5. Check `git diff --check` and the staged file list. Rebuild from a source
   archive with the Windows input outside the checkout. The first run may
   fetch pinned dependencies. For an offline rebuild, preserve the local
   dependency cache. Preserve the previous working app until the new one
   passes manual checks.

## Developer checks

`./foy test` runs the Rust workspace checks, including tests for interrupted
installation, rollback, profile handling and input validation. Native
fixtures use temporary applications with a substitute Unity entry point.
`make test-ui` checks the same-process launcher handoff and signed rollback
between embedded and game-only layouts.
With a populated cache, `make test-app` builds an isolated, signed player
using the actual inputs and checks its contents. Set `UNITY_PORT_GAME_DIR` and
`UNITY_PORT_CACHE` to use paths outside the checkout. The defaults are
`game/` and `.build/`. Override `UNITY_PORT_PROFILE` to select another
profile. The test compares the result to the optional `expected.json`
beside the profile. It does not launch a player or need Steam.

The Git checkout keeps research and experimental source under `experiments/`.
The release kit excludes that directory. The old automated viewer and host
runners are in Git revision `fec3113`. Use the normal game menus for current
gameplay checks.

### Package the converter

```sh
git diff --check
make source
rev=$(git rev-parse --short HEAD)
(cd dist && shasum -a 256 -c "unity-mac-$rev.tar.gz.sha256" "foy-mac-$rev.tar.gz.sha256")
```

Each archive reflects committed sources only. Extract the framework kit alone
and run `make test test-native test-gpu` without a title checkout.
Extract the `foy-mac` converter kit into a separate directory
and repeat the checks above with the original Windows files outside the kit.
Verify with an empty translation cache and the pinned vendor inputs alone.
For an offline test, prepopulate Cargo and the vendor cache. No Python
interpreter, copied assemblies or previously converted app should be available.

## Supporting another build

A mismatched file is a reason to check the original installation. Never
accept a new version by changing the hash list alone. Reinspect the player
version, scripting backend, shader and compute layouts, package identities,
network version, scene inventory and Steam SDK. Reproduce the baseline
package behavior from source, then verify every intentional difference.
Review the [vendored sources](titles/foy/SOURCES.md) before updating them.

## Optional work after validation

* **Shadow transitions.** The original shader chooses a single cascade.
  A blend would change the source rendering and may soften fine shadows.
  Compare identical scenes and the extra texture samples on M1 before
  considering an opt-in shader variant.
* **Memory presets.** Keep compact selectable until hardware measurements
  establish a suitable default for smaller Macs.
* **Controller presets.** Verify Steam Input alongside native HID before
  changing mappings. Preserve the direct DualSense path.
