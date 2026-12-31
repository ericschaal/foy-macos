# Testing the Mac player

Use the [release checks](../RELEASE.md#repeatable-checks) to verify a new
conversion. The CLI can check the player offline, run synthetic Metal draws
and read local hang reports. Gameplay checks use the normal game menus.
The Rust build does not install a test assembly or automate Steam.

## Isolating display preferences

Unity stores [macOS player preferences](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/PlayerPrefs.html)
under the app's bundle identifier. Every playable conversion uses
`local.foy.prototype`, including builds in different output folders.
On the test Mac, both Core Foundation and `NSUserDefaults` returned the
live fullscreen mode and resolution even with `HOME` and
`CFFIXED_USER_HOME` pointing to an empty directory.

For a normal launch check, leave display arguments out. To test forced
window sizes, use a separate macOS account or a dedicated test build with
its own signed bundle identifier and matching native entry. Check that the
test domain starts empty before changing display settings. Never restore
an entire preferences file over changes the player made during a session.

To check persistence, choose fullscreen and a resolution in the game,
quit normally, then start the game from the launcher again and compare
the selected mode and resolution. The launcher panel itself is windowed.

## Private Mac host

1. Use a disposable game profile or a separate macOS test account. A different
   output folder alone still uses the normal save location. Back up important
   saves before testing. Keep the Steam client running and close other copies
   of the game.
2. Open the converted app, sign in, and select Multiplayer. Create a private
   room in the intended region. Use a new world and an unused save slot.
   Record the build, selected region, graphics preset and actual pixel dimensions.
3. After spawning on the Island of Hope, check movement, camera rotation,
   vegetation and the waterline. Walk for several minutes. Quicksave, return to
   the menu and quit normally. Restart and confirm that the host character,
   island, inventory and placed objects are restored.
4. Save observations separately for loading, active play, saving and exit.
   A successful reload can coexist with [Unity errors](ERRORS.md). For a freeze,
   follow the [incident checklist](ERRORS.md#next-incident) before relaunching.
   Keep account details, room codes, saves and raw logs private.
5. Use the [two-player matrix](CROSSPLAY.md#two-player-acceptance-checklist)
   to check both host directions with a Windows peer. A private game with a
   single Mac player leaves replication and late joins untested.

## Comparing builds

Keep the save, location, weather, camera, resolution, quality and frame
cap fixed. Change one variable at a time. Run timing comparisons separately
from Metal validation, captures and shader preparation. Record whether the
window kept focus and whether the OS was under memory pressure. Verify
the active render dimensions after resizing, especially on Retina displays.

For graphics tests, compare an above-water view, a slow crossing of the
surface, a view toward the seabed and a return to air. Check for unexpected
black, magenta or multicolored pixels as well as tint and fog. Repeat with
the same preset and AA on a physical M1. Check shadows and foliage with a
stationary camera before comparing a short pan.

## MetalFX Spatial

### Selection and ambient occlusion

On 27 December 2026 an isolated Unity scene on the M5 Pro used the
gameplay camera, both outline effects, HBAO and the post stack from build
`27436499`. The scene used simple geometry and a separate player identity.
No save or live gameplay was involved.

1. Select a cylinder with a small cap in front of a transparent blue panel
   with an orange background. The outline should hug the cylinder. The panel
   must stay blue elsewhere. Deselect it, then repeat off center.
2. Look down at a uniform floor. Check for an arc near the camera. Add a
   small block and toggle HBAO to verify that contact shading still works.
3. Resize the display, cycle camera and layer activation, and switch AA.
   Check the center ray and native overlay markers. Reflection callbacks
   must still see a display camera during culling.

At 3456 × 2168 the original MetalFX path paired a screen-sized selection
mask with 2592 × 1626 scene depth. Selecting the cylinder exposed an
enlarged orange silhouette. HBAO also darkened the flat floor outside a
camera-relative arc. Unity logged 53 color and depth size mismatches.
The [corrected renderer](../integrations/packages/postprocessing/README.md#metalfx-spatial)
kept the same 75% render scale with zero mismatches in the same sequence.
Both artifacts disappeared. All 393 overlay marker pixels landed at the
expected display coordinates.

A separate 30-case run covered 1280 × 720, 1920 × 1080 and 1324 × 806,
including the rounded 993 × 605 scene. Metal API validation was enabled.
All 314 scaled frames had matching camera and target sizes. Adding an
image effect after the scaler in a separate test restored native resolution.
Repeat at a real shoreline with a selectable object before signing off on gameplay.

### MetalFX waterline

Use the gameplay camera with Crest's ocean and underwater renderers. Place
colored objects above and below the water and a floor below the camera.
Run with MetalFX off and on. Hold each height for ten frames, starting
4 m above the surface, then +1.5 m, +0.05 m, −0.36 m, −3 m, +1.5 m and +4 m.

* At +4 m the underwater pass should be inactive. In the five closer views,
  require an active pass, matching scene, mask and depth dimensions, and
  zero `Graphics.CopyTexture` errors.
* Compare the submerged objects and floor against the native frames.
  Check all four corners. A second 75% scale on the mask leaves a hard
  edge across the image even when all texture dimensions agree.

On 27 December 2026 the isolated M5 Pro test reproduced 50 failed copies
in 50 active frames at 1280 × 720. The corrected build had zero at both
1280 × 720 and 3456 × 2168. The latter used 2592 × 1626 for all three
targets. Repeating the crossing while resizing, cycling the camera and
switching anti-aliasing also kept the targets in sync.

### Earlier viewer checks

On 27 December 2026 a scene-only Unity viewer on the M5 Pro ran two
80-frame checks with Metal API validation. Its post-processing DLL and
MetalFX plug-in matched the converted player. The camera switched between
Off, FXAA and SMAA at 1280 × 720 and 1920 × 1080. The active mode followed
each switch. MetalFX kept the scene at 960 × 540 and 1440 × 810 respectively.
With MetalFX off, the scene filled the output at full resolution. Selecting
the retired temporal mode resolved to Off with zero jitter in both runs.

In an earlier check of the combined SMAA and MetalFX option, a 1180 × 702
output used Unity's rounded 885 × 527 scene. Disabling the camera or layer,
then enabling it again, restored and reapplied the scale.

A half-transparent red quad appeared for one frame over the island. Mean
red in a central 490 × 500 crop rose from 84.37 to 172.42 and returned to
84.41 on the next frame. Alternating one-pixel overlay lines stayed at
0 and 255. The camera reported zero jitter. Repeat in live gameplay with
the actual HUD, waterline and selection outlines before drawing conclusions
about all transparent shaders.

## Prototype measurements

The following measurements predate MetalFX Spatial. Both TAA modes are retired.

These results came from instrumented private hosts on an M5 Pro
with 48 GB of memory on 14–15 December 2026. They describe the earlier
prototype. The original automated host and viewer runners are available
in Git revision `fec3113`. Recheck gameplay on a new conversion before using
these values as a baseline for a release.

### Walking a private host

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
Memory headroom on an 8 GB M1 remains unmeasured.

### Underwater camera

The prototype held the character on shore and moved the camera. It checked
the water mask, depth, pass order and four half-float images per view.
Checking the scene before fog matters because a blue final image can hide
a missing input. The volume-off view was an experimental control.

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

The [conversion change](../titles/foy/GRAPHICS.md#masked-volume-effects)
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

The [five-island tour](VIEWER.md#shader-warmup-tour) separated startup
work from later island changes. The live host measured preparation before
the first multiplayer action.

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
test world twice with compact texture budgets, TAA and hang reports enabled.
Both runs used 720p Low, a 30 FPS limit and the movement check followed by
45 seconds of control. Metal validation and frame captures were off.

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

The timing windows cover a private host without a guest. An additional
720p comparison of FXAA and TAA measured 66.37 and 66.68 FPS respectively
with a 32-bit shadow experiment. Unity reported a sync interval even with
the frame limit and VSync disabled.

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

A separate 3456 × 1928 comparison averaged 57.91 FPS over 1,738 FXAA
frames and 56.83 FPS over 1,705 TAA frames. Every TAA frame advanced the
jitter sequence. The mean interval differed by 0.33 ms.

An early observer searched every scene object twice per second. Removing
this during gameplay reduced the number of frames above 25 ms from 60 to
zero in a 30-second 1080p run. The playable app never included the observer.

### Testing controller input

A Bluetooth DualSense moved the character and camera on the PlayStation
path. To test Steam Input independently, use a distinctive, reversible menu
binding, verify its effect and restore the original layout. Track direct HID,
Steam remapping and Xbox hardware separately. See the [input checks](../integrations/packages/input/README.md#steam-input-and-live-verification).

### Verifying the persistent TAA override

With temporal AA selected in the launcher, the test changed the window
from 1280 × 720 to 1600 × 900, applied Off in the game and restored the
original size. After restart the saved game preference still said Off.
The camera continued to request depth and motion vectors and advanced
temporal jitter for at least 16 consecutive intervals in each window.
The menu alone cannot establish which AA pass rendered a frame.

### Changing presets with and without TAA

The two private hosts applied these settings through the game's own API.
Repeat with the actual menu and check that other quality options still
change when an AA override is enabled.

| Selection | Game AA | Mip limit | Shadow distance | Anisotropy | Camera HBAO |
|---|---|---:|---:|---|---|
| Low | Off | 2 | 500 m | Disabled | Medium |
| High | SMAA | 0 | 700 m | Enabled | High |
| Ultra | SMAA | 0 | 700 m | Enabled | Highest |
| Ultra with manual FXAA | FXAA | 0 | 700 m | Enabled | Highest |
| Low again | Off | 2 | 500 m | Disabled | Medium |

The game saved the same choices in both runs. Under game control the
camera followed the AA column. With the override, the camera used TAA
for all five steps with 16 sampling advances per step. The shared-color
preview passed the same sequence on 15 December.

### Measuring foliage shimmer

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

### Sharp shadow boundaries

The shipped Windows and native Mac screen-space shadow programs choose
one cascade per pixel. The soft filter samples 16 times within that
map. Neither program blends the results of adjacent maps. The game uses
four [Unity shadow cascades](https://docs.unity3d.com/2022.3/Documentation/Manual/shadow-cascades.html).
The first two splits use 1.751% and 6.856% of the range. The apparent
distance also varies across the screen because Stable Fit uses spheres.
[Players reported a similar cutoff in 2024](https://steamcommunity.com/app/1967630/discussions/0/4852156862422575095/).

On the 720p Low capture, the first two cascades covered 5.79 and 22.52 mm
per shadow texel at a 500 m range. The comparison sampled a smooth slope
under a tree across 350 columns and 90 frames. Camera depth supplied the
predicted boundaries independently of the shadow image.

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

The first private host with the rebuilt text package restored the character
and measured 2.29 m of motion at 1920 × 1080. The shadow checks found all
four cascades. Both Metal validation layers were active and reported no
errors. Unity logged 11 errors before play, zero while playing and nine
at exit. The [error investigation](ERRORS.md) separates these observations
from the unresolved host freezes.
