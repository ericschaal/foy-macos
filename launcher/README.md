# FOY Launcher

Include this companion with `./foy convert "/path/to/Windows install" --launcher`.
Sign in to Steam, then open **FOY Launcher** in Finder or run
`./foy play --launcher`. Keep the launcher beside the game, `manifest.json`
and `steam_appid.txt`.

Under **Anti-aliasing**, choose **Use game setting** to follow the
in-game menu. Choose **TAA** to keep temporal
anti-aliasing active through graphics preset changes. **FXAA**, **SMAA**
and **Off** are also available. With an [override](../postprocessing/README.md)
active, the menu can still show the game's saved value.

Launcher 1.2.0 adds **TAA (shared color, preview)** when the converted
player reports support. It keeps TAA across preset changes and can reuse
the [HDR history output](../postprocessing/README.md#shared-temporal-color).
Select **TAA** for the original two-output path. Replacing the launcher
alone cannot enable shared color on an older conversion.

Both checkboxes are off by default. **Warm up shaders** can move some
first-use work to startup. **Save local hang reports** can capture a stack
sample if the game stops responding. Either can be used with any AA choice.
If an option is unavailable, update the game with the converter.

**Play** checks for the Steam client, saves your choices and opens the game
through Launch Services.
**Save** records them for the next launch. **Restore Defaults** saves
**Use game setting** and unchecks both options. The game controls graphics
presets, resolution and window mode.

```sh
./foy fixes --aa taa --prewarm
./foy fixes --hang-reports
./foy fixes --no-prewarm --no-hang-reports
./foy fixes --reset
```

Each command preserves any choice you leave out, except `--reset` which
restores the defaults. The options also work during conversion.

The launcher and [converter](../converter/settings.py) share `foy-fixes.json`
beside the game. Changes apply at the next launch, including when you
open the game directly in Finder. A missing file has the same effect as
`{"version":1,"aa":"game"}`. With shader warm-up enabled the file contains
`{"version":1,"aa":"game","prewarm":true}` for the default AA choice.
The optional `prewarm` and `hang_reports` fields accept only JSON booleans.
Omitting a flag or setting it to `false` disables it. Use a regular UTF-8 file
up to 4 KiB. Rerun the converter to migrate an older
installation. The launcher never writes inside a game bundle or profile.

## When Steam is closed

Launcher 1.1 and later keep your selections on screen and leave the settings file
alone if it cannot find the running Mac client. Choose **Open Steam**,
sign in and wait for your Library, then click **Play** again here.
**Cancel** keeps the launcher open. You can use **Save** without Steam.
If macOS cannot locate Steam, the alert explains how to proceed.

The [startup check](SteamStartup.m) looks for the running Mac application.
Steamworks handles account and license checks. The button opens the
client without asking Steam to launch the Windows game.

To upgrade an existing installation with the same settings format, close
the launcher and replace only `FOY Launcher.app` beside the game. This
adds the early warning when using the launcher. New conversions also
check before starting Unity from Finder or the CLI. If Steamworks
initialization later fails, the player explains the error once before
the game's normal shutdown. Batch, no-graphics and silent-crash launches
write to standard error without showing a dialog. See the
[Steam integration notes](../steam/README.md#live-checks).

### Moving the game to another Mac

Copy the contents of the [conversion folder](../README.md#verify-update-and-recover)
together. Launcher 1.1.1 identifies a missing or invalid `steam_appid.txt`
by name. Restore that file from the same conversion beside the game and
click **Retry** or **Play**. The launcher leaves the file untouched.
Newly converted players also explain this problem when opened directly
in Finder. Replacing just the launcher leaves an older player's own
startup behavior unchanged.

## First launch preparation

The converter builds a small [native player entry point](PlayerEntry.mm)
against the bundled Unity library. It uses the same [settings reader](ReadSettings.m)
as the launcher. With warmup enabled, it requests Unity's
[`-max-async-pso-job-count 1`](https://docs.unity3d.com/2022.3/Documentation/Manual/PlayerCommandLineArguments.html)
before entering the engine. This works from Finder and the CLI too.
Existing arguments pass through unchanged. An explicit job count takes
precedence. The renderer skips warmup if it cannot confirm a positive
count. It never falls back to running shaders on dummy geometry.

On the first enabled launch, the player submits all known entries. The
[progress window](ShaderProgress.m) shows submitted variants, elapsed time
and percentage. The game can stay busy for several minutes. The helper uses
a separate AppKit loop and a nonblocking, one-way pipe carrying counts only.
It appears after 300 ms while the game is in front, never takes focus and
exits when the game closes the pipe or exits. Batch mode skips the window.

The [completion store](PreparationStore.m) uses the user's cache under
`~/Library/Caches/local.foy.prototype/FOYShaderPreparation`. A one-byte
record tracks the first or second attempt, then completion. Its key covers
the [signed rendering inputs](../converter/preparation.py), OS build and GPU
model. It contains no account information, device serial, shader code or
driver binaries. Moving the app or changing AA, graphics quality or
resolution leaves the key alone. The folder is disposable.

Unity must accept each distinct row for the full pass to count as complete.
A repeat launch still uses the [bounded startup and scene path](../postprocessing/README.md#shader-warmup).
After two incomplete attempts the player uses that path until a manual
retry or a change to the key. If the store is unavailable the player can
still start. Run `./foy play --prepare-shaders` with the game closed to
force a full pass and open the game without changing the saved checkbox.
Metal controls the actual compiler cache.

## Local hang reports

The [recorder](HangReports.m) is active only with **Save local hang reports**.
The native game entry starts two timers. One records that the main queue
ran. A second checks the delay once per second and retains the most recent
30 measurements of process CPU time and physical memory use in memory.
The recorder writes no files during normal operation.

On opt-in startup the entry registers a listener for [Mono compilation
events](https://github.com/Unity-Technologies/mono/blob/unity-2022.3-mbe/mono/metadata/profiler-events.h)
before starting Unity. The [in-memory index](ManagedFrames.m) holds up to
65,536 code ranges in 2 MiB. Each record links an address range to a module ID
and a method row. The listener observes compilation only. It never rewrites
game code or records method arguments, return values or network messages.
The watchdog can snapshot published rows without asking a stalled runtime
for information. A domain unload or released code buffer invalidates the
index. Native sampling still works if managed tracking is unavailable.

After about eight seconds without a response, the game invokes
`/usr/bin/sample` on **its own PID** for two seconds at 10 ms intervals.
The file starts with the measurements and any available compiled method
index, followed by the macOS thread sample.
If practical, wait a few additional seconds before force-quitting. The report
can still finish after a force-quit. A very early exit can leave a partial
file. This observes the main queue, so long synchronous loads can qualify
and a frozen simulation with a responsive main queue can be missed.
The full shader preparation interval is excluded.

Use **Go to Folder** in Finder and enter `~/Library/Logs/FOY`. The player
writes owner-only `Hang-*.sample.txt` files, retains six and limits successful
captures to three per launch with at least 30 seconds between them. Names use
UTC. Reports can include file paths, thread names and loaded library details.
They stay local. Review them before sharing. Disabling the checkbox leaves
existing files intact. Delete unneeded reports in Finder.

For a local summary run `./foy hangs`. Add `--json` to see longer call paths.
The [analyzer](../diagnostics/hangs.py) reads the specified sample or the most
recently modified report. It checks image identifiers before resolving native
names with the Mac toolchain. The [C# resolver](../diagnostics/managed_symbols.py)
uses method rows from the same process, then checks local assemblies against
the release checksums and embedded module IDs. It searches the Windows
input, cached Mono and Unity files, and the default installed app. Set
`FOY_GAME_DIR` if you keep the original files elsewhere. The command can
read the converter's existing Python packages and works without internet.
Unavailable or ambiguous frames stay anonymous. Both output modes exclude
raw addresses, paths and thread labels.

In the JSON view, `sample.managed.matched` counts distinct locations in the
selected stacks that matched one method identity. `resolved` counts those
with locally verified method names. Earlier captures lack this index.
Under `sample.workers`, the graphics, Metal submission, foreground job,
background job and finalizer groups appear when recognized. Each thread
contributes its most sampled branch. The summary combines matching paths
and shows up to three groups of paths per role, ranked by thread count and
then by summed sample count. A worker waiting for new work can be normal.
A complete sample means that macOS returned thread evidence. It does
not prove that the busiest stack caused the hang.

For co-op investigation, keep the incident time and whether this Mac hosted.
The [host freeze notes](../diagnostics/ERRORS.md#host-freezes) explain the
limits of this evidence.

## Settings recovery

If another writer changed the file, reopen the launcher to load its latest
contents. If an upgrade was interrupted, use the converter's recovery command
(`./foy recover` with the same output directory) before saving or playing.

## Developer checks

The game [entry builder](entry.py) runs 38 checks with a
[stand-in for PlayerMain](EntryFixture.cpp). They cover the app folder,
missing or invalid settings, argument preservation, explicit overrides
and return codes. A [Steam fixture](SteamFixture.m) checks missing and
running clients, duplicate failure notifications and unattended modes.
App ID tests cover missing, invalid and linked files, a conflicting
working directory and an ID already supplied by the client.
The converter records a digest of the signed executable
and checks it when verifying the warmup plan.

Build in a fresh staging directory on Apple silicon with Xcode selected.

```sh
python launcher/build.py .build/launcher-example
```

The builder runs a Foundation-only test program against a disposable
fixture before signing the ARM64 bundle. It checks the Python and native
settings formats in both directions, directory locking,
conflicting edits, malformed and linked files, interrupted upgrades and
diagnostic app rejection. Neither the game nor the launcher UI opens during
the build. An optional preview shows a disabled panel for four seconds
without reading installation settings or opening a game.

```sh
".build/launcher-example/FOY Launcher.app/Contents/MacOS/FOYLauncher" --preview
```

Run `python3.13 -B launcher/smoke.py` from a logged-in Mac desktop for an
end-to-end check. A disposable launcher and a small argument recorder use
unique bundle IDs in a private directory. The test checks all five AA choices,
both checkboxes and all three buttons. It reads back the settings
and verifies that Launch Services supplied no game arguments. Only the test
panel is captured. Its PNG stays under `.build/launcher/`. The recorder
contains no game or Steam code.

Use `python3.13 -B launcher/smoke.py --offscreen` to test the controls
without ordering a window or opening another app. Both modes simulate
a missing Steam client and removal of the app ID during sign-in. They
check that Play leaves unsaved choices intact and that the retry works
with the client and app ID present.

```sh
python3.13 -B launcher/progress_smoke.py
python3.13 -B launcher/progress_smoke.py --parent-exit
python3.13 -B launcher/progress_smoke.py --fullscreen
python3.13 -B launcher/hang_smoke.py
.build/venv/bin/python -B launcher/hang_smoke.py --managed
```

The progress test opens a disposable AppKit host. It checks the real
pipe writer, progress window and focus during a busy main thread.
The hang test pauses a synthetic process twice, once until recovery
and once through a forced exit. It writes temporary reports beside
the fixture only. Neither test runs the game.

After conversion, `--managed` tests the real recorder and resolver with
the cached Mono runtime. It compiles a standalone C# loop, keeps the
main thread busy for 13 seconds, and checks for the exact method in
the sampled call paths. This test needs neither Steam nor a game profile.

To exercise detection in Unity, use the [isolated diagnostic build](../diagnostics/README.md)
with `--fixes` and `"hang_reports":true` in the test player's settings.
Give the test process an empty private `FOY_PROBE_DIR`, set
`FOY_PROBE_MENU=test-hang`, `FOY_PROBE_SCREENSHOTS=0` and
`FOY_PROBE_SECONDS=240`. At the sign-in screen the test waits seven
seconds, blocks its own main thread for 13 seconds, then exits normally.
It never requests entry to a room. Expect one report in the normal
reports folder, subject to the same retention limit as gameplay.
The released game does not include this test code.
