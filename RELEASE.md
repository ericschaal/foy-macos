# Local release checklist

This converter targets one owned Windows installation of Survival: Fountain
of Youth. The playable output is for local use. Keep the game, downloaded
packages, generated assets, signatures, test captures and private logs out of
source control. Keep the original Windows folder available for verification.

## Evidence and open checks

The reference machine on 14–15 December 2026 was an Apple M5 Pro with 48 GB
of unified memory. Results below include instrumented builds from the
same source. The launcher and game checks are independent.

| Area | Evidence | Still to check |
| --- | --- | --- |
| Conversion | Build 26728037 passed the 228-file inventory. The signed player contains seven native binaries with ARM64 support and macOS deployment targets at or below 11. | Repeat on an 8 GB M1. |
| Compact memory | Two [720p Low host runs](diagnostics/README.md#compact-memory-measurements) with TAA and hang reports peaked at 6.85–6.86 GiB on the M5 Pro. | Measure pressure and swap during longer travel with a guest on an 8 GB M1. |
| Metal | 25,522 distinct packed programs compiled. All 27,035 requested stage pairs linked, including two shared-color layouts. 126 game and 36 Unity compute records compiled. Dispatch, Crest and FFT checks passed. | Three particle fragments have no exact vertex match. Exercise mesh instancing in live scenes. [Details](graphics/README.md#pipeline-linking) |
| Shared TAA preview | [HDR readbacks](postprocessing/README.md#shared-temporal-color) matched. An M5 capture showed one color output and alternating history textures. All five preset checks, a live resize and eight underwater views passed. | Verify on a physical M1. Keep the preview opt-in. The isolated draw saving does not establish a gameplay FPS gain. |
| Shader warmup | The [first enabled host run](diagnostics/README.md#measuring-shader-warmup) submitted all 1,702 entries before multiplayer in 42.418 s. The repeat used 0.347 s. The progress helper was visible above the Unity player. The [five-launch sequence](diagnostics/VIEWER.md#measurements-with-the-complete-list) confirmed coverage across all islands. | Measure first-use frames on a new installation and a physical M1. Cache retention depends on the device. |
| Underwater | All eight [camera views](diagnostics/README.md#underwater-camera) passed at Low 720p and Ultra 1080p with Metal validation. The seabed retained scene detail before fog. | Check swimming, waterline crossings, day and night on an M1 and compare with Windows. |
| Visual checks | Both normal and low-memory viewer tours passed all 14 views. The clear-water controls passed. | The strict ocean test failed with one exposed pixel in 108 live frames and ten in 16 extreme displacement frames. No aligned line was measured. Keep the zero-gap test. [Method](diagnostics/VIEWER.md#ocean-coverage) |
| TAA | A private Mac host retained active temporal jitter, motion vectors and depth after applying Off, resizing from 1280 × 720 to 1600 × 900 and back, and restarting. The underlying AA field stayed Off. | Check more camera transitions, resolutions and fast pans on M1. [Procedure](diagnostics/README.md#verifying-the-persistent-taa-override) |
| Presets | [Paired private host runs](diagnostics/README.md#changing-presets-with-and-without-taa) matched the game’s saved choices and live graphics values across Low, High, Ultra, manual FXAA and Low again. Only the effective AA changed. | These runs used the game's settings API. Check the actual menu with mouse and controller. |
| Launcher | Synthetic settings tests cover AA, shader warmup, hang reports, conflicting edits and upgrade from earlier display preferences. The [AppKit smoke test](launcher/README.md#developer-checks) exercises Restore Defaults, Save and Play. A separate native fixture checks Unity argument forwarding. | Compare saved graphics settings after reopening from both Finder and the launcher. |
| Multiplayer | The offline comparison checked 148 managed assemblies, six byte-identical gameplay and networking assemblies, 17 scenes and five scene streams. One private Mac host connected, saved and reloaded. | Two licensed players must join one another in both directions. No Windows peer was available. [Test matrix](diagnostics/CROSSPLAY.md) |
| Stability | [Four traced hosts](diagnostics/ERRORS.md) exited normally with zero errors during control. The original game and Photon emitted the loading, saving and exit errors. | Strict diagnostics still fail. Compare frequency and timing on Windows. Investigate any recurrence during control. |
| Host freezes | macOS confirmed two force-quits. The [opt-in recorder](launcher/README.md#local-hang-reports) identified a deliberate sleep in all 148 main-thread samples on recovery and all 74 after a forced exit. The offline `foy hangs` command checks local native and C# symbols. Two further [private walks](diagnostics/README.md#walking-a-private-host) completed on Low and Ultra. | Determine the cause on a live co-op host with another player. Existing logs lack samples of the actual hangs. Check the [reproduction plan](diagnostics/ERRORS.md#host-freezes). |
| Controller | A Bluetooth DualSense operated both sticks in the private world using the game's PlayStation path. | Verify remapping through Steam Input and test a physical Xbox controller. |

## Repeatable checks

From the repository on a Mac with a desktop session, set `FOY_GAME_DIR`
to a supported Windows folder. Use a new output directory for a first-install
check. Run the independent launcher smoke test only when the desktop is
available. It opens a disposable app and exits automatically.

```sh
export FOY_GAME_DIR="/path/to/Windows install"
./foy doctor --json
./foy test
./foy convert -o "out/Release Test" --launcher --aa taa --memory compact
./foy verify -o "out/Release Test" --offline --gpu --json
.build/venv/bin/python -B launcher/smoke.py --offscreen
.build/venv/bin/python -B launcher/smoke.py
.build/venv/bin/python -B launcher/progress_smoke.py
.build/venv/bin/python -B launcher/hang_smoke.py
.build/venv/bin/python -B launcher/hang_smoke.py --managed
```

1. Inspect `foy-checks.json` in the output directory. Confirm the expected
   Steam and Photon build, empty co-op failure list, successful compatibility
   result, device name and requested pipeline count. The report describes
   the build machine. Run `verify --gpu` again on the target Mac.
2. With Steam closed on a test Mac, change a launcher option and click
   **Play**. Confirm that the prompt preserves the selection without
   writing to disk. Check a direct Finder launch too. Choose **Open Steam**,
   sign in, then retry from the launcher and confirm the game reaches the menu.
   On this disposable installation, change a launcher setting and reopen it.
   Reconvert without new options. Confirm the previous preferences and
   launcher remain. Use `--reset --memory game --no-launcher` on another
   conversion to exercise the defaults. Run `rollback` with the same `-o`
   and check that the previous choices return.
3. In an isolated test profile, run the [viewer](diagnostics/VIEWER.md), the
   [private host checks](diagnostics/README.md) and the [Windows join
   matrix](diagnostics/CROSSPLAY.md). Preserve only sanitized outcomes
   outside the development machine. Room codes, account identifiers, save
   data and raw player logs are private.
4. On an 8 GB M1, compare the game and compact memory budgets using the same
   island, weather, camera path, resolution and frame cap. Record load time,
   peak memory, swap growth and frame-time percentiles. Include a second
   island, ocean travel and save/reload. Check the [M1 limits](compatibility/README.md)
   separately from measured gameplay.
5. Check `git diff --check` and the staged file list. Rebuild from a source
   archive with the Windows input outside the checkout. The first run may
   fetch pinned dependencies. For an offline rebuild, preserve the local
   dependency cache. Preserve the previous working app until the new one
   passes manual checks.

## Developer checks

The normal conversion validates the source installation, native components, managed
packages and co-op data. The optional suites also exercise the private
observer and the graphics-only viewer. Run them in a full checkout.

```sh
.build/venv/bin/python -B tools/test_source.py --experiments
.build/venv/bin/python -B -m experiments.check
```

The first command needs only the Python environment. The second requires
the Windows input and a matching conversion. Set `FOY_CANDIDATE_DIR` to
the output directory if it differs from `out/`. Neither command starts
Unity or connects to a lobby.

### Package the converter

Start from the reviewed commit. Git includes only tracked sources and
uses `.gitattributes` to omit the experimental tree. The following commands
write a local archive and a checksum that can be verified from `dist/`.

```sh
mkdir -p dist
archive="foy-macos-$(git rev-parse --short=12 HEAD).tar.gz"
git archive --format=tar.gz --prefix=foy-macos/ -o "dist/$archive" HEAD
(cd dist && shasum -a 256 "$archive" > "$archive.sha256" && shasum -a 256 -c "$archive.sha256")
```

Test the unpacked package with `./foy test --offline` when the dependency
cache is present, or use `python -B tools/test_source.py` with an existing
Python environment. Keep the game and build cache outside the archive.

## Supporting another build

A mismatched file is a reason to check the original installation. Never
accept a new version by changing the hash list alone. Reinspect the player
version, scripting backend, shader and compute layouts, package identities,
network version, scene inventory and Steam SDK. Reproduce the baseline
package behavior from source, then verify every intentional difference.
Review the [vendored sources](vendor/README.md) before updating them.

## Optional work after validation

* **Shadow transitions.** The original shader chooses a single cascade.
  A blend would change the source rendering and may soften fine shadows.
  Compare identical scenes and the extra texture samples on M1 before
  considering an opt-in shader variant.
* **Memory presets.** Keep compact selectable until hardware measurements
  establish a suitable default for smaller Macs.
* **Controller presets.** Verify Steam Input alongside native HID before
  changing mappings. Preserve the direct DualSense path.
