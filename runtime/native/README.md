# Steam player and settings panel

This optional runtime adds Steam startup checks, MetalFX Spatial, shader
preparation and hang reporting. The [entry builder](../src/launcher/) takes a validated
[player identity](../src/lib.rs) from the selected profile. The settings
panel and the game share one signed ARM64 executable. Both launch paths
read the same settings.

Fresh FOY installs include the panel with MetalFX Spatial and shader warmup
enabled. Local hang reports start off. Other [profiles](../../cli/README.md)
can choose their own defaults. Updates keep existing choices.

Set `launcher = false` under `[defaults]` in the title profile to omit
the panel or `launcher = true` to include it on the next build.
Sign in to Steam and open the app in Finder or run `play --launcher`
for settings. Use `play` to skip the panel. The CLI settings commands
work with either build.

* [**MetalFX Spatial**](../../integrations/packages/postprocessing/README.md#metalfx-spatial)
  renders gameplay at 75% of each selected dimension and upscales before
  the HUD. Unsupported devices use the selected resolution.
* **Warm up shaders** can move some first-use work to startup.
* **Save local hang reports** can capture a stack sample if the game stops
  responding.

Choose anti-aliasing, graphics presets, resolution and window mode in the
game. **Play** checks for the Steam client, saves your choices and starts
Unity. **Save** records them for the next launch. **Turn All Off**
unchecks all three options and saves the change.

```sh
./unity-port fixes --metalfx --prewarm
./unity-port fixes --hang-reports
./unity-port fixes --no-metalfx --no-prewarm --no-hang-reports
./unity-port fixes --reset
```

Each command preserves any choice you leave out, except `--reset` which
turns all three options off. For a fresh install, set `metalfx`, `prewarm`
and `hang_reports` in the profile's `[defaults]` table.

The panel and [CLI](../src/options.rs) share `unity-port-fixes.json` beside
the game. Both check the control list in the build manifest before updating
the file. Changes apply on the next launch, including from Finder. A missing
file has the same effect as `{"version":2}`. The optional `metalfx`, `prewarm`
and `hang_reports` fields accept only JSON booleans. For instance,
`{"version":2,"metalfx":true}` enables upscaling alone.
Omitting a flag or setting it to `false` disables it. Use a regular UTF-8 file
up to 4 KiB. The launcher never writes inside a game bundle or profile.
Reconvert version 1 players to migrate their settings before editing them.

## When Steam is closed

The panel keeps your selections on screen and leaves the settings file
alone if it cannot find the running Mac client. Choose **Open Steam**,
sign in and wait for your Library, then click **Play** again here.
**Cancel** keeps the launcher open. You can use **Save** without Steam.
If macOS cannot locate Steam, the alert explains how to proceed.

The [startup check](SteamStartup.m) looks for the running Mac application.
Steamworks handles account and license checks. The button opens the
client without asking Steam to launch the Windows game.

The player also checks Steam before starting Unity from the CLI or Finder.
If Steamworks initialization later fails, the player explains the error once before
the game's normal shutdown. Batch, no-graphics and silent-crash launches
write to standard error without showing a dialog. See the
[Steam integration notes](../../integrations/packages/steam/README.md#live-checks).

### Moving the game to another Mac

Copy the contents of the [conversion folder](../../README.md#verify-update-and-recover)
together. The launcher identifies a missing or invalid `steam_appid.txt`
by name. Restore that file from the same conversion beside the game and
click **Retry** or **Play**. The launcher leaves the file untouched.
Direct launches also check the app ID.

## One executable

The [native entry point](PlayerEntry.mm) selects the panel for launches
without arguments, including a Finder process serial number. **Play** calls
`execv` on the same executable with `--unity-port-play`. This replaces the AppKit
session, keeping the process ID and giving Unity a fresh application loop.
It also avoids asking macOS to reopen an already running bundle.

The CLI uses that flag for direct play. The entry point removes it before
calling `PlayerMain`. Explicit game arguments, including batch mode and
multiplayer launch arguments, bypass the panel. The separate progress
helper inside the bundle stays responsive while Unity prepares shaders.

## Metal presentation

The entry sets `UNITY_DISPLAYLINK_BLIT=0` before `PlayerMain` unless the
caller already set it. On the bundled Unity 2022.3.7f1 player this selects
direct rendering to the drawable. The display-link copy can present an older
image even when Unity submitted consecutive frames. On the direct path the
entry limits the main window's Metal layer to two drawables to reduce the
delay between rendering and presentation. A caller-supplied setting leaves
both the engine option and drawable count alone. The game still owns VSync,
resolution and the frame rate limit.

This is an undocumented engine setting. On any player upgrade, repeat the
[frame order check](../../experiments/renderer/pacing/) with and without
window sampling and verify pacing on a visible gameplay walk. A change in
average frame rate alone cannot demonstrate correct presentation.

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
`~/Library/Caches/<bundle-id>/UnityPortShaderPreparation`. A one-byte
record tracks the first or second attempt, then completion. Its key covers
the [signed rendering inputs](../../cli/src/convert.rs), OS build and GPU
model. It contains no account information, device serial, shader code or
driver binaries. Moving the app or changing AA, graphics quality or
resolution leaves the key alone. The folder is disposable.

Unity must accept each distinct row for the full pass to count as complete.
A repeat launch still uses the [bounded startup and scene path](../../integrations/packages/postprocessing/README.md#shader-warmup).
After two incomplete attempts the player uses that path until a manual
retry or a change to the key. If the store is unavailable the player can
still start. Run `./unity-port play --prepare-shaders` with the game closed to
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

Use **Go to Folder** in Finder and enter `~/Library/Logs/UnityPort-<bundle-id>`. The player
writes owner-only `Hang-*.sample.txt` files, retains six and limits successful
captures to three per launch with at least 30 seconds between them. Names use
UTC. Reports can include file paths, thread names and loaded library details.
They stay local. Review them before sharing. Disabling the checkbox leaves
existing files intact. Delete unneeded reports in Finder.

For a local summary run `./unity-port hangs`. Add `--json` to see longer call paths.
The [analyzer](../../cli/src/hangs/) reads the specified sample or the most
recently modified report. It checks image identifiers before resolving native
names with the Mac toolchain. The [C# resolver](../../cli/src/hangs/managed.rs)
uses method rows from the same process, then checks local assemblies against
the release checksums and embedded module IDs. It searches the Windows
input, cached Mono and Unity files, and the default installed app. Rebuilt
packages use the Mac DLL digests from the selected profile. Set
`UNITY_PORT_GAME_DIR` if you keep the original files elsewhere. All symbol
lookup runs locally, without an internet connection.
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
The [host freeze notes](../../diagnostics/ERRORS.md#host-freezes) explain the
limits of this evidence.

## Settings recovery

If the launcher reports invalid settings, it leaves the file untouched.
Correct `unity-port-fixes.json` or move it aside to use defaults, then click **Retry**.
If another writer changed the file, reopen the launcher to load its latest
contents. If an upgrade was interrupted, use the converter's recovery command
(`./unity-port recover` with the same output directory) before saving or playing.

## Developer checks

The game [entry builder](../src/launcher/) runs checks with a
[stand-in for PlayerMain](EntryFixture.mm). They cover the app folder,
missing or invalid settings, argument preservation, explicit overrides
and return codes. A [Steam fixture](SteamFixture.m) checks missing and
running clients, duplicate failure notifications and unattended modes.
App ID tests cover missing, invalid and linked files, a conflicting
working directory and an ID already supplied by the client.
The converter records a digest of the signed executable
and checks it when verifying the warmup plan.

Run the launcher tests from the project root on Apple silicon with Xcode selected.

```sh
./unity-port test
```

The [fixture suite](../src/launcher/fixtures.rs) also
checks the Rust and native settings formats in both directions. It covers
directory locking, stale updates, malformed and linked files, the progress
pipe and local hang reporting. No Steam client or installed game is needed.

In a logged-in macOS session, `make test-ui` runs the
[offscreen panel and progress tests](../src/launcher/fixtures/ui.rs).
They use synthetic bundle identifiers and temporary home folders. The panel
checks **Retry** after correcting an invalid settings file, then exercises
each checkbox, Turn All Off, Save and Play after both
a missing Steam client and a missing app ID. The test follows Play through
the same executable and checks the process ID, saved options and arguments
at a substitute Unity entry point. The progress host checks completion in
batch mode.

With the launcher enabled, run the signed executable inside the app
with `--unity-port-preview` to show a disabled panel for four seconds without
reading your settings or starting the game.

```sh
"out/<product>.app/Contents/MacOS/<executable>" --unity-port-preview
```

For manual tests of Steam sign-in, progress and settings persistence see the
[release checklist](../../RELEASE.md#repeatable-checks).
