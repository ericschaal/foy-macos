# Optional Unity startup and co-op smoke tests

> These notes document the original instrumented builds. The experimental
> scripts require a full development checkout and their historical dependencies.
> They are excluded from the Rust source kit. Use the [current release checks](../RELEASE.md#repeatable-checks)
> for the playable app.

The following procedures use `experiments/player/` in a full developer
checkout. The [offline co-op audit](CROSSPLAY.md) and the [hang report
reader](ERRORS.md#host-freezes) remain available in the release archive.

Run `python assemble.py --diagnostic` to build a separate signed test player under
`.build/test`. The unique bundle identifier selects a dedicated Mac save root
under `~/Library/Application Support`. The Unity company and product also differ.
The normal app contains no test assembly. Without explicit menu automation the
test player only observes the existing clients and requests a normal exit at
the selected timeout.

Run the lobby check with a signed-in licensed Mac Steam client.

```sh
python assemble.py --diagnostic
python experiments/player/lobby.py
```

The second command verifies the signed bundle, runs the test in a 1280 × 720
window and writes an account-free summary to a private directory under
`.build/logs`. Its status is nonzero if the observed Steam identity, Photon
version, lobby state, game shutdown or isolation check fails. The raw Unity
log is private. Screenshots require an explicit `--capture` flag. The live
check succeeded on 14 December 2026 in the EU region with `Coop_1842`.

Set `FOY_PROBE_MENU=coop` for the optional lobby check. It requires the isolated
profile. The test sends a Submit action to the title menu and opens the game's
Multiplayer menu only after Steam reports a valid logged-in identity for the
expected app. The game performs its own networking. This check creates no room,
selects no character and opens no world. A successful lobby connection alone
cannot establish Windows gameplay compatibility.

## Private Mac host

Use the following sequence with a signed-in licensed Mac Steam client and no
other instance of the game running.

```sh
python assemble.py --diagnostic --fresh-profile
python experiments/player/host.py
python experiments/player/host.py --reload
```

For a graphics comparison on the same saved world, rebuild the diagnostic
app with `python assemble.py --diagnostic --reuse-profile`. This requires
the previous, signed diagnostic bundle. Then run
`python experiments/player/host.py --reload --validate --seconds 360` to collect
Metal API and GPU diagnostics inside the live game. This requires the
signed-in client again. Validation slows down rendering and compilation.
Keep those measurements separate from normal gameplay timing.

On the default Very High preset, `--validate` also reads the live GPU
shadow data for each active shadow-casting directional light. It checks
the record stride and requires a finite transform with three nonempty axes
for every cascade. Multiple cascades require positive finite split radii.
Both Apple validation layers must report that they are enabled.

Use `--reload --look` to exercise the camera. The observer sends a
quarter-turn through the normal HUD input handler, measures the camera's
heading after it settles and repeats until it returns to its starting
heading. The tolerance is four degrees. Add `--capture` for screenshots.

Each fresh build creates a random diagnostic bundle identifier. The host
runner checks the app signature and rejects linked paths, existing saves and
profiles outside that identifier. The observer checks the actual Unity save
root, the active profile and empty save folders again before the new-world
menu can clear any progress. Reload requires a saved co-op world. Both runs
use the game's normal menus and only accept its private setting. They stop if
another player appears. These tests use real Steam and Photon connections.

The test selects a character, checks that the sole player is the private
room's master, waits for spawning, exercises the forward action through the
HUD and measures motion. It checks 12 seconds of controllable gameplay. The
first process quicksaves to a vacant slot, checks the header and returns to
the menu. A second process checks the saved scene and the restored host
character. Rebuild with `--fresh-profile` for another new world. The scripts
leave earlier test profiles alone.

Inspect `summary.json` after each run. Its individual checks distinguish
functional progress from a clean run. Any logged Unity error, unexpected
termination or failed check makes the final status nonzero. A completed
quicksave can still be tested with `--reload` after a logged error. These
single-client observations do not test another player's ability to join,
see the same world state or restore their character. Follow the
[two-player checklist](CROSSPLAY.md) when a Windows peer is available.

### Measuring memory and frame times

The `--low-memory` option starts an isolated 1280 × 720 game with its
own Low preset, VSync off and a 30 FPS cap. The first run creates a new
graphics settings file exclusively in the disposable profile. It refuses to
overwrite an existing one. Reload checks those preferences and the observer
verifies the effective settings, including the two-mip limit. The playable
app and its preferences stay separate.

```sh
python assemble.py --diagnostic --fresh-profile
python experiments/player/host.py --low-memory --seconds 360
python experiments/player/host.py --reload --low-memory --play-seconds 45 --seconds 270
```

For comparison, repeat with another fresh profile without `--low-memory`.
The runner uses macOS `/usr/bin/time -l` around the player alone. The summary
reports peak physical footprint and resident set size in bytes when the OS
provides them. These peaks include menus, world loading and teardown. FPS
statistics use only complete five-second windows inside the final continuous
interval with character control. Captures, validation and concurrent GPU
jobs can affect the measurements. The low preset does not restrict system
memory or emulate an M1 GPU.

### Walking a private host

Use a reloaded private world with no guest. The standard test checks one
short forward movement. The longer route uses the existing HUD bindings to
walk a dry stretch of ground in both directions. It measures actual player
travel and never assigns a player transform.

```sh
python -m experiments.player.host --reload --walk --play-seconds 180 --seconds 420
```

The walker chooses a direction from the starting camera and
a ground survey. It releases the previous input before changing direction.
Blocked paths, leaving the expected lane, loss of player control or a guest
joining end the test. Choose an open location. This is a private reload,
with no save requested on exit.

The `walk` section of the summary reports total horizontal distance, furthest
outward progress, direction changes and the longest interval between host
observer ticks. It checks increasing Photon send, dispatch and byte counters
and records reliable retransmissions. The properties are passive. The test
does not poll queue lengths, which can take transport locks. It cannot
exercise guest ownership transfers or streaming to a joining client.

A 1080p Ultra run on the M5 Pro with TAA and hang reporting enabled
covered 856.7 m in 180.4 seconds, reversing 19 times on a 43.6 m stretch.
The longest gap between observer ticks was 0.616 seconds. Both Photon
send and dispatch counters advanced by 2,770. No report was created.
The game closed normally with no errors during control. The ten startup
and nine shutdown errors still failed the strict run. One host on its
own cannot reproduce the network load of the reported two-player freezes.

On 15 December two further private reloads used the managed method
recorder, TAA, 1920 × 1080 and a 30 FPS limit. Both used the same saved
test world and restored their own settings afterward.

| Preset | Time in control | Distance | Longest observation gap | Median FPS | Peak process footprint |
| --- | ---: | ---: | ---: | ---: | ---: |
| Low | 180.1 s | 856.1 m | 0.517 s | 29.22 | 7.59 GiB |
| Ultra | 180.4 s | 856.3 m | 0.519 s | 29.18 | 8.64 GiB |

Both completed 20 reversals, advanced Photon send and dispatch counters
and closed normally. Neither produced a hang report. The same ten loading
and nine exit errors persisted. The peak covers the whole process lifetime.
These M5 measurements do not measure available memory on an 8 GB M1.

### Underwater camera

Use the signed diagnostic player with its own quicksave. On a saved Low
profile, run the following from the converter root.

```sh
python assemble.py --diagnostic --reuse-profile --fixes --memory game
python -m experiments.player.host --reload --low-memory --underwater --seconds 360
python -m experiments.player.host --reload --low-memory --underwater --validate --seconds 360
```

Omit `--low-memory` for a 1080p run with the test profile's saved graphics
settings. The observer leaves the character on shore
and moves only the diagnostic camera to a raycast-selected site. It captures
a first view before attaching readbacks, air, just under the surface, a deeper
view, the seabed, a temporary volume-off control, the same view with lighting
restored, a view looking up and the return to air. The lighting control exists
only in this disposable observer. The playable app keeps both lighting and
water fog enabled.

The analyzer checks mask and depth coverage, pass order,
fog parameters, four linear half-float RGBA images per measured view, and
the difference across the underwater pass. The four images bracket the
opaque image effects and the later water pass. An image can have strong
blue contrast in the last step even after losing its entire scene input.
Inspect `underwater.views` in `summary.json`. The top-level result still
reports any Unity errors. The 32 raw planes occupy about 225 MiB at 720p
or 506 MiB at 1080p. `./foy clean --captures` previews eligible completed
runs. Local PNGs and logs stay in place.

On the M5 Pro, the old Low 720p build had the following exact RGB-black
pixel counts immediately after opaque effects. Only part of the frame
fell inside the mask in the shallow and upward views.

| View | Previous | Corrected |
| --- | ---: | ---: |
| Air | 0 | 0 |
| Just below the surface | 478,649 | 0 |
| Five metres deep | 582,427 | 0 |
| Seabed | 921,600 | 0 |
| Same view with volume disabled | 0 | 0 |
| Seabed with volume restored | 921,600 | 0 |
| Looking up | 120,232 | 0 |
| Return to air | 0 | 0 |

The [conversion change](../graphics/README.md#masked-volume-effects)
restored sand, shadows and nearby vegetation. With TAA selected, Low
1280 × 720 and Ultra 1920 × 1080 also passed with Metal API and shader
validation active. In each, all six submerged views changed across the
underwater pass, while air and return stayed identical across that pass.
The tests found no nonfinite half-floats.

With TAA, shader warmup and hang reports enabled together, all eight
views passed at each resolution. Low used the compact texture
budget and Ultra used the game budget. Both exited normally without
errors during control or a hang report. The strict checks still failed
on [10–12 loading errors and nine exit errors](ERRORS.md). The extra
Ultra messages concerned early manager access and an ocean query.
An M1 run, actual swimming transitions and direct comparisons with
Windows remain open.

### Measuring shader warmup

Start with a saved Low profile. Rebuild the isolated player with
`python assemble.py --diagnostic --reuse-profile --fixes --memory game`.
Use an ordinary `.build/test/foy-fixes.json` beside this test player to
control its settings. Keep the production settings in `out/` separate.
Run the same reload with warmup disabled, enabled, enabled, then disabled.
Keep the camera still and the same window focused in each run.

```sh
python -m experiments.player.host --reload --low-memory --warm-timing --seconds 360 --play-seconds 30
```

For the off runs use `{"version":1,"aa":"game"}`. Add `"prewarm":true`
for the on runs. On the first enabled launch for a new rendering key,
check `shader_warmup.automatic` and `prepare` are both true. They should
both be false on repeat launches after successful completion. To force a
full startup pass, use the off setting and
add `--prepare-shaders` to the timing command. Allow up to `--seconds 600`
on the first run. This requires every plan entry to have been submitted
when the observer reaches the main menu, immediately before it clicks
Multiplayer. Any earlier lobby or room entry fails this check.
`shader_warmup` in the summary reports distinct plan rows, package calls
at the title and by player control, elapsed time in Unity's warmup calls,
and whether a work limit was reached. It checks that no further work
was submitted during control. A successful request cannot establish a
Metal cache hit.

`warm_timing` separates title and lobby waits, loading after character
selection and continuous control. Check focus, time to control, the
95th and 99th percentiles, worst frame, intervals above 50 and 100 ms
and process peak footprint. A missing or zero Unity profiler marker in
the release player cannot rule out shader compilation. Apple caches can
already be populated, and network waits vary. Avoid captures, validation
and other GPU work during measurement. Run a separate validation pass
and compare the [five-island lab](VIEWER.md#shader-warmup-tour)
for a route with no network or save operations.

Two private Low 720p host reloads on the M5 Pro used the same saved profile
and shader list. Both started every requested batch before the Multiplayer
click. There were no warmup failures, no limited batches and no additional
submissions during control.

| Startup path | Rows | Calls | Unity startup work |
| --- | ---: | ---: | ---: |
| First automatic pass | 1,702 | 391 | 42.418 s |
| Bounded repeat | 1,702 | 391 | 0.347 s |

These measure submission on a development Mac with prior compiler activity.
They exclude the rest of loading. A separate Launch Services test confirmed
the progress panel appeared above the foreground Unity game and disappeared
at completion. Both host runs returned normally with ten original loading
errors and nine at exit. Their strict diagnostic result remained a failure.

### Compact memory measurements

On 15 December 2026 a single private host on the M5 Pro reloaded the same
test world twice with `--memory compact`, TAA and hang reports enabled.
Both runs used 720p Low, a 30 FPS limit and the movement check followed by
45 seconds of control. Metal validation and frame captures were off.

To reproduce the first run, use the [timing procedure](#measuring-shader-warmup)
with `--memory compact` at assembly. Set `"aa":"taa"` and
`"hang_reports":true` in the diagnostic settings. Run the host with
`--play-seconds 45 --prepare-shaders`. For the second run, enable warmup
in the test settings and omit `--prepare-shaders`.

| Startup path | Startup shader work | Peak footprint | Median FPS | 99th percentile frame |
| --- | ---: | ---: | ---: | ---: |
| Full refresh | 43.916 s | 6.86 GiB | 29.18 | 37.25 ms |
| Normal repeat | 0.366 s | 6.85 GiB | 29.24 | 36.39 ms |

Both launches submitted all 1,702 entries before multiplayer. Neither
submitted more during control. No hang report appeared. Both games
exited normally with ten loading errors, none during control and nine
at exit. The strict result remained a failure.

Peak footprint covers the whole player process from launch to exit.
The separate 720p underwater check peaked at 8.16 GiB with Metal
validation and frame captures running. Use the timing runs for memory
estimates and check swap and memory pressure on the target Mac.

### Reference frame measurements

On 14 December 2026 two saved private co-op profiles on a 48 GiB M5 Pro
completed movement, 45 seconds of control and a return to the menu.
Validation and captures were off. Each had eight full sample windows.

| Reload configuration | Median FPS | Range | Peak footprint | Peak resident set |
| --- | ---: | ---: | ---: | ---: |
| 1920 × 1080 Very High, VSync on | 57.01 | 56.70–57.32 | 7.84 GiB | 6.01 GiB |
| 1280 × 720 Low, 30 FPS cap | 29.31 | 29.18–29.37 | 6.77 GiB | 4.30 GiB |

Both runs had 11 errors before play, zero during control and nine at exit.
These are short stationary beach measurements after a movement check.
The low preset still leaves little headroom on an 8 GiB machine running
macOS and Steam. Each used its own new world, so the two starting points
may differ. Separately, an uninstrumented `--look` attempt failed on its
third turn. The observer now records each turn's measured angle, focus
state and deviation to help distinguish unexpected camera input.

For uncapped frame timing, run `python experiments/player/host.py --reload
--low-memory --performance matrix --seconds 360` on the saved Low profile.
The test temporarily removes the frame cap and disables VSync. It records
30 seconds after five seconds of warmup for each combination of two
resolutions and anti-aliasing off or FXAA. The first pair uses the original
window. The second pair requests 1080p from 720p, with a fallback to 540p
if the display cannot accommodate it. Scaled dimensions are rounded to the
nearest even pixel count before requesting a window, so they also fit
whole points on a 2× Retina display. Any other size invalidates the run.
Camera movement or a loss of focus
invalidates the run, including a single timing window. The report retains
the measurements for diagnosis and checks that settings were restored.
Use `--performance single` to retain one resolution and AA setting or
`--performance compare` to vary only resolution.

Use `--performance temporal` to compare FXAA with temporal AA at one
resolution. FXAA runs first to avoid inheriting the temporal history and
motion-vector workload. The report checks camera and display state, counts
frames with active jitter and checks that the original settings returned.

On the 48 GiB M5 Pro, a Low 720p trace with the 32-bit shadow experiment
recorded 1,992 FXAA frames at 66.37 FPS and 2,001 TAA frames at 66.68 FPS.
The 95th percentile frame times were 22.89 and 22.68 ms. Every TAA frame
advanced the jitter sequence. The camera, resolution and focus were stable.
Unity reported a sync interval on every frame despite the cap and VSync
being disabled. These runs show similar throughput under those conditions.
They do not measure unrestricted GPU throughput or first-generation M1 speed.

The timing report separates observed frame intervals
from the [Unity frame timing counters](https://docs.unity3d.com/2022.3/Documentation/Manual/frame-timing-manager.html).
On Metal, the CPU and GPU can be busy on different frames at the same time.
Do not add their durations. Check focus, sync interval, the number of GPU
samples and the 95th and 99th percentiles alongside the average frame rate.

### Resolution scaling on Ultra

On 15 December 2026 the 48 GB M5 Pro ran two paired comparisons in the
same private world. Each pair used the Ultra preset, the game's memory
budgets and TAA. The camera stayed still after a movement check. Each
measurement covered 30 seconds in focus after five seconds of warmup.
The host had no guest. Metal validation, captures, shader warmup and
hang reporting were off.

| Window in pixels | Frames | Mean FPS | 99th percentile frame |
| --- | ---: | ---: | ---: |
| 3456 × 1928 | 1,700 | 56.63 | 20.68 ms |
| 2592 × 1446 | 2,477 | 82.57 | 15.84 ms |
| 1920 × 1080 | 2,950 | 98.31 | 11.96 ms |
| 1440 × 810 | 3,023 | 100.75 | 11.63 ms |

In each pair the smaller window rendered 43.75% fewer pixels. Throughput
increased by 45.8% in the larger pair and 2.5% in the smaller one. On this
Mac the cost of rendering more pixels was significant near display
resolution. Below 1080p other work limited the benefit. The results
measure Unity update intervals. The game cap and VSync were disabled, but
Unity reported a sync interval on every measured frame. Displayed frame
rates, other islands, a connected guest and M1 performance can differ.

The larger run passed `-screen-width 3456 -screen-height 1928` to the
windowed diagnostic player with the same observer and analyzer as
`--performance compare`. Use the sizes Unity actually reports. One
earlier Retina resize rounded an odd height up by one pixel. The observer
rejected that comparison. A repeat at 3456 × 1924 reproduced the change
from 1443 to 1444. The new observer requests 1444 directly.

A separate 3456 × 1928 comparison averaged 57.91 FPS over 1,738 FXAA
frames and 56.83 FPS over 1,705 TAA frames. Every TAA frame advanced
the jitter sequence. The mean interval differed by 0.33 ms. The two
resolution pairs and the AA comparison all exited normally. Each
strict host check still failed with ten known loading errors and nine
at exit. None appeared during control.

An earlier observer searched the entire scene for a cutscene every
half second. At 1080p this coincided with 60 frame intervals above
25 ms in a 30-second test. The observer now skips that search while
the HUD owns input and the character has control. The repeat had
zero intervals above 25 ms. The playable app never included the observer.
Treat older high percentiles as potentially affected by this measurement
cost. Comparisons now reject loss of focus and retain each window's data.

### Testing controller input

Start with a signed, isolated test player and its private save.

```sh
python experiments/player/host.py --reload --low-memory --controllers --seconds 360
python experiments/player/host.py --reload --low-memory --pad-test --seconds 360
```

The first command waits for the game's own Steam login, then compares
[Steam Input's connected handles and emulated slots](https://partner.steamgames.com/doc/api/ISteamInput#GetConnectedControllers)
with the registered Unity layouts and recognized controller paths. A
successful query with zero controllers means enumeration worked. A direct
PlayStation connection can work independently of Steam Input. The probe
never changes Steam's configuration or records handles or device names.

The second command requires a person at the controller. After the initial
automated walk, focus the window and follow the prompts to move the camera
with the right stick and walk briefly with the left. The observer checks
the game's active input method and a corresponding change on screen. Only
success flags are recorded for the sticks. This check is separate from all
graphics tests. The diagnostic exits after success or a four-minute timeout.
It checks Steam Input again at the end so a device connected after the first
sample is visible in the report. See the [reported fields](../input/README.md#steam-input-and-live-verification).

### Verifying the persistent TAA override

Build with `python assemble.py --diagnostic --reuse-profile --fixes` to
include the optional post-processing package in the signed diagnostic app.
Use an existing disposable Low co-op save. Both commands connect to the private
room. They require a window that can reach 1600 × 900. Do not combine them
with other tests or captures.

Back up the **diagnostic** profile's `GraphicsSettings.json` before testing.
The first run calls the game's normal graphics settings API and leaves the
saved AA choice at Off. Put the following policy in `.build/test/foy-fixes.json`
beside the diagnostic player for both runs.

```json
{"version":1,"aa":"taa"}
```

```sh
python -m experiments.player.host --reload --low-memory --check-taa apply --seconds 270
python -m experiments.player.host --reload --low-memory --check-taa restart --seconds 270
```

The apply run observes the original 1280 × 720 view, switches to 1600 × 900
and applies Off, then restores 1280 × 720. Restart requires Off on disk and
observes the reloaded camera without issuing a settings or resize request.
Each window requires a stable, playable private world, the public AA field
matching the game's choice, active temporal processing, depth and motion
vectors, and at least 16 consecutive jitter advances. The observer never
sets the public AA field to TAA during this check.

Inspect `checks.taa_override` and `taa_override` in each `summary.json`.
The overall result also includes the existing host, shutdown and error checks.
With the diagnostic player closed, restore its backed-up preferences and
previous policy before making ordinary AA or performance comparisons.

On 14 December 2026 both runs passed every functional check. The saved AA
value stayed Off during the resize, after applying changes and after restart.
The game produced 11 loading errors on the first run and 10 on restart.
Both runs reported nine exit errors, zero gameplay errors and exit code 0.
The strict overall result remained a failure for both runs.

### Changing presets with and without TAA

Use the signed diagnostic build and backed-up disposable Low profile above.
These comparisons use a private reload at 1280 × 720 and 30 FPS. Both runs
write the entire diagnostic graphics file through the game's Apply action.
The last step reapplies the authored Low defaults, including AA Off. Restore
the backup with the player closed between runs and when finished, including
after a failed or interrupted run.

With `{"version":1,"aa":"taa"}` in `.build/test/foy-fixes.json`, run

```sh
python -m experiments.player.host --reload --low-memory --check-taa presets --seconds 270
```

For the [shared TAA preview](../postprocessing/README.md#shared-temporal-color),
use `{"version":1,"aa":"taa-shared"}` in the same disposable build and run

```sh
python -m experiments.player.host --reload --low-memory --check-taa shared --seconds 270
```

This checks effective TAA and preset changes. Confirm the attachment count
separately with a Metal capture. A compatible fallback also produces TAA.

For the control, use `{"version":1,"aa":"game"}` and run

```sh
python -m experiments.player.host --reload --low-memory --check-taa menu --seconds 270
```

Both runs use `GetPresetByIndex`, the eight public graphics settings from
`GraphicsSettingsWindow.QualityPresetChanged` and the game's `ApplySettings`.
The menu stays closed to keep the restored world playable. This exercises
the settings API and camera rendering. It does not test clicks or focus.

| Selection | Game AA | Mip limit | Shadow distance | Anisotropy | Camera HBAO |
|---|---|---:|---:|---|---|
| Low | Off | 2 | 500 m | Disabled | Medium |
| High | SMAA | 0 | 700 m | Enabled | High |
| Ultra | SMAA | 0 | 700 m | Enabled | Highest |
| Ultra with manual FXAA | FXAA | 0 | 700 m | Enabled | Highest |
| Low again | Off | 2 | 500 m | Disabled | Medium |

Inspect `taa_override.windows` in each summary. The diagnostic reads back
the saved choices after each Apply and checks the final Low file on disk.
The supplied Windows player has a single Unity quality level underneath
the five game presets. The check reports `unity_level` separately and
verifies the live texture, shadow, filtering and occlusion settings.

The diagnostic reads Unity's current post-processing context to observe
`effective_aa` independently of the public game choice. With TAA enabled,
all five steps require mode 3, motion and depth flags, and 16 consecutive
jitter advances. Under game control the context must follow the table
(0, 2, 2, 1, 0), with temporal processing inactive and no jitter advances
over the same interval. These checks do not measure image quality.

On 14 December 2026 both private host runs passed all five steps with the
game's original memory budgets. Unity's reported quality index stayed at 0.
The live settings and saved preset fields matched the table on both runs.
Under game control the camera used Off, SMAA, SMAA, FXAA and Off. With the
override it used TAA for all five steps, with 16 sampling advances per step.
Both players exited normally. Each strict run failed with ten Unity errors
while loading and nine during shutdown. Neither run logged an error during
gameplay.

On 15 December 2026 the shared-color preview also passed the five preset
windows in a signed diagnostic player. The game saved Off, SMAA, SMAA,
FXAA and Off in sequence. The camera used TAA and advanced its jitter
on all 16 intervals in every window. The other quality fields matched
the table. The private host recorded ten errors on load, none in control
and nine at shutdown.

### Measuring foliage shimmer

Use `python experiments/player/host.py --reload --low-memory --flicker --seconds 360`
on the saved Low profile. This records 90 consecutive gameplay frames for
each anti-aliasing choice exposed by the original graphics menu. The
observer uses the game's own graphics setting and checks the active camera
layer at capture time. It restores the setting in memory without saving
preferences. Metal readback writes uncompressed RGBA frames under the
private run directory. Keep them local. A run needs about 950 MiB.

Run `python experiments/player/flicker.py DIR/aa-0 --region X Y W H` with integer
pixel coordinates measured from the top left. Repeat with `aa-1` for FXAA
and `aa-2` for SMAA. The checker uses real timestamps and detects a missing
or duplicated frame. It distinguishes large flashes from smaller changes
on thin moving edges. A reduction in large changes does not guarantee
stability at lower contrast.

For the temporal comparison, keep the same private save and run

```sh
python experiments/player/host.py --reload --low-memory --temporal --seconds 360
python experiments/player/flicker.py DIR/aa-1 --expected 120 --region 114 57 148 106
python experiments/player/flicker.py DIR/aa-3 --expected 120 --region 114 57 148 106
```

The last two commands measure a 148 × 106 foliage crop in the original
720p test view. Choose the region from the current save before comparing.
The `spectrum` section reports per-pixel RMS brightness modulation in
8-bit luma units. Compare `high_rms` over 6–14 Hz only when both runs cover
the whole band. `mean_high_rms` measures changes in the region average.

The test captures 120 stationary frames and 90 frames of a small camera
pan, a hold and a quick return in each mode. It checks active temporal
sampling, motion-vector requests, camera displacement and return angle.
The stationary and pan files are separate. Allow about 1.5 GiB at 720p
or 3.3 GiB at 1080p. Keep the game window unchanged and avoid input until
the diagnostic exits. The normal player contains no capture code.

Run `python experiments/player/pan.py DIR` to compare the two recorded pans.
It uses the intersection of steady, high-contrast points in both modes.
The first returned frame is the first settled zero-yaw frame after the turn.
The signed retention estimate describes residual contrast from the previous
view after removing any global brightness offset.

The M5 Pro results below used the Low preset and a 30 FPS cap. The
captures were consecutive runs of the same view in a private host world.
Wind and weather can change between runs. Both modes stayed near 29 FPS
at this cap. These measurements do not establish maximum frame rate.

| Render size | FXAA 6–14 Hz RMS | TAA 6–14 Hz RMS | Reduction | First returned frame, TAA retention |
| --- | ---: | ---: | ---: | ---: |
| 1280 × 720 | 2.082 | 0.707 | 66.0% | 0.68% |
| 1920 × 1080 | 2.130 | 0.674 | 68.4% | 0.50% |

Both stationary segments had no measured camera displacement or rotation.
The camera rotated 7.2° and returned to its starting angle in both pans.
All 210 frames in each TAA run used active temporal sampling. The comparison
measures visible stability. The cause of any pulsing needs an independent
test with temporal filtering disabled.

For that check, `--reload --low-memory --lighting --seconds 360` captures
ten sets of 90 frames at fixed FXAA. It changes one setting at a time,
including temporary isolation of shadows, volumetric lighting and ambient
occlusion. It repeats the control at the end. Allow about 3.1 GiB for the
uncompressed frames. Settings are restored in memory on completion or exit.

The `--shadow-study` variant measures hard and soft shadows, changes to
the far distance with and without matching the three inner splits, Close
Fit, two cascades, reflection probes, cloud shadows and a control without
shadows. It checks all ten views for a stable camera and records the
light direction each frame. To test depth precision separately, assemble
with `--diagnostic --reuse-profile --shadow32`. The observer reads each
cascade in camera space after the timed interval. An unknown atlas format
means the engine's temporary texture was no longer exposed to the observer.

Use `--shadow-trace` in place of `--shadow-study` for a matched camera
depth sample, a screen-space shadow mask per frame and camera-relative
projection matrices. The trace uses Unity command buffers and asynchronous
readback. Each test folder contains the local captures. Run
`python experiments/player/shadow_trace.py DIR/reference --region X Y W H` to
measure eye-space depths, cascade membership and mask/luma correlation.
Add `--temporal` to run the same five views using TAA. This requests
90 stationary frames with verified temporal jitter for every variant.
Coordinates start at the top left. Metal returned depth and mask rows
bottom first on this player. `--top-down` supports the opposite orientation.
This test is for spatial
attribution and is unsuitable for performance measurements.

### Sharp shadow boundaries

The shipped Windows and native Mac screen-space shadow programs choose
one cascade per pixel. The soft filter samples 16 times within that
map. Neither program blends the results of adjacent maps. The game uses
four [Unity shadow cascades](https://docs.unity3d.com/2022.3/Documentation/Manual/shadow-cascades.html).
The first two splits use 1.751% and 6.856% of the range. The apparent
distance also varies across the screen because Stable Fit uses spheres.
[Players reported a similar cutoff in 2024](https://steamcommunity.com/app/1967630/discussions/0/4852156862422575095/).

On the 720p Low capture, the first two cascades covered 5.79 and 22.52 mm
per shadow texel at a 500 m range. We tested the first boundary on a
smooth slope below a tree, across 350 columns and 90 frames. Use
`python -m experiments.player.cascade_edge DIR --region 850 430 350 271` for that
view, or select a sloping surface in the current recording. The checker
predicts two possible boundaries from camera depth before measuring shadows.

| Projection | Boundary measured | Far side | Across | Near side |
|---|---|---:|---:|---:|
| Stable Fit | Sphere | 21.7 | 54.2 | 76.8 |
| Stable Fit | Plane control | 25.1 | 27.4 | 27.5 |
| Close Fit | Plane | 21.0 | 71.0 | 78.6 |
| Close Fit | Sphere control | 41.8 | 42.7 | 40.2 |

Values are mean absolute differences between adjacent rows of the 8-bit
shadow mask, counting pairs where both pixels are partially shadowed.
The jump follows the active split despite smooth ground depth. This
explains the moving line on sand. Increasing shadow distance relocates
it. Temporal AA helps with shimmer but keeps the same shadow selection.
The geometric split experiment moved distant foliage into a finer map
and darkened it, while reducing some medium-distance detail. The playable
app retains the original splits. We have no matched Windows frame.

### Interpreting errors

The summary counts reported errors separately during loading, controllable
gameplay, saving and exit. It also reports Metal diagnostics separately.
An error in any phase still fails the run. The GPU validation run on
14 December 2026 after the [text package rebuild](../text/README.md)
restored the character, measured 2.29 m of motion at 1920 × 1080 and
confirmed all four shadow cascades. Both validation layers were active
and reported no errors. Unity reported 11 errors before play, zero while
playing and nine on exit. A second run with `--look` and the structured
buffer index guard passed all 15 functional checks, including all four
turns. Both Metal layers stayed clean. Unity reported ten errors before
play, zero while playing and nine on exit.

* The shipped host first attempts to rejoin a room by name. One
  room-not-found response produced two errors before successful creation.
* The player checked ground placement before island loading. The menu
  queried the level during initialization. Ocean collision requests also
  ran before the first asynchronous GPU results were available. These
  errors stopped before control was available.
* The original island scene contains two active physics followers with
  missing rigidbodies and one with interpolation off. The scene bytes
  match in both installations.
* The game logged nine missing player-controller messages while leaving
  the island. Network cleanup destroys the player before the island
  unloads. The still-active ocean queries that controller once per frame.

The [error investigation](ERRORS.md) covers four traced Mac runs, checks
the callers against the Windows assemblies and follows unnamed child
objects across a save and reload. It includes a comparison script for a
Windows run. We still need that run to establish platform timing.

## Observer

This observer is for **disposable test copies**. Leave it out of the playable build. Run `python3 experiments/player/install.py --check` from the workspace for a compile and manifest check using the supplied game assemblies, without modifying an app. Installing a probe requires a Mac player whose data and managed directories are real directories in the copy.

1. After copying the Mac assemblies, run `python3 experiments/player/install.py "/absolute/path/Disposable.app"`. The helper compiles against the app's managed references and atomically replaces each of two registration manifests and the observer DLL. Sign the app after this step.
2. Set `FOY_PROBE_DIR` to an absolute, private, writable directory for each run. Without this variable the observer stays dormant. Use a fresh folder because `events.jsonl` is appended and PNG names restart at 01.
3. Optionally set `FOY_PROBE_SECONDS=65` to request Unity's normal quit after 65 seconds of player time. Without a timeout the game continues running. A startup hang that prevents frame updates also prevents this timeout.
4. Set `FOY_PROBE_SCREENSHOTS=0` for telemetry alone. Otherwise, when Unity is rendering interactively, it takes game-frame PNGs at roughly 5, 15, 30 and 60 seconds and three seconds after a scene change. It coalesces rapid changes and caps output at 12 images, or 16 with `--look`, at the actual render resolution. Images can include any visible game UI, such as a username or invite code. Keep them private.

Each JSON line records elapsed seconds and an event. Scene changes and five-second FPS windows show forward progress. Each error and the first warning in each category are recorded, with cumulative counts in frame reports. Raw messages, addresses, stack traces, IDs, player names and room codes are never logged by the observer. The game's own Unity log is independent and may include private data.

`steam_identity_verified` means the game has initialized callbacks and joined its platform, the local client reports app 1967630 and a logged-in valid individual identity. This checks local client state only. It does not authenticate a remote session or prove ownership. Photon state comes from the game's existing client. The active and configured version fields stay empty until the client supplies a recognized `Coop_<digits>` value. Idle main-menu state may legitimately be disconnected.
