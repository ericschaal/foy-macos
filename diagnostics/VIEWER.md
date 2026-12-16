# Island viewer and rendering checks

> These notes document the original instrumented builds. The experimental
> scripts require a full development checkout and their historical dependencies.
> They are excluded from the Rust source kit. Use the [current release checks](../RELEASE.md#repeatable-checks)
> for the playable app.

The viewer uses the native player and the converted Mac game's scene
resources. It leaves out gameplay, login, room, save and Steam code. It
retains the island geometry, Crest water, GPU Instancer managers and
post-processing. Camera settings, light colors, texture quality, foliage
and shadows come from the supplied data. The viewer samples clear daylight
at a fixed time with a static sky. It omits dynamic weather and some effects
that require gameplay systems. See [the controls](../README.md#explore-without-steam).

The viewer requires the full developer checkout. After conversion, run
these commands from the repository root with the build environment active.

```sh
python experiments/renderer/build.py --viewer
python experiments/renderer/run.py --viewer
python experiments/renderer/run.py --viewer --low-memory
python experiments/renderer/run.py --viewer --temporal --validate
python experiments/renderer/run.py --viewer --water --validate
```

The first command signs and verifies a self-contained app under `.build/renderlab/`.
The other commands run actual graphics windows and write new private
directories under `.build/logs/`. Each run writes a summary, measurements,
screenshots and Unity logs. Keep the tour window at the requested size.
Water measurements use a separate 1280 × 720 target and are independent of
window size. Unity disables the ocean geometry in batch mode.

For shorter iteration cycles, build a temporary lab under `.build/renderlab/`.
Omit `--island 6` on both commands to tour all five islands. The linked lab
shares read-only inputs with the assembled app. Rebuild the lab after any
change to the source assets and keep them stable while the lab is running.

```sh
python experiments/renderer/build.py --linked-test --island 6
python experiments/renderer/run.py --island 6 --validate
python experiments/renderer/run.py --water --validate
```

To reproduce a problem between scenes, build just the affected islands
in the order you want to test. Use the same order when running the lab.
Each cycle includes all views and, after the first cycle, the transition
back to the starting island. Later screenshots have a `cycle2-` or
similar prefix. The checker requires every visit and verifies its scene
index and fresh capture.

### Shader warmup tour

Build the temporary lab from a conversion with shader warmup support.
The remapper in `experiments/renderer/warmup_plan.py` checks the source plan and maps the original
game scene indices to the chosen lab order. It retains all 1,702 startup
entries and their exact shader references, including 173 entries with
no island trigger. The five islands reference 1,529 distinct entries.
Trigger counts are 699, 790, 757, 777 and 684 in the default order.
Some combinations occur on multiple islands.

```sh
python experiments/renderer/build.py --warmup-lab --linked-test
python -m experiments.renderer.run --warmup-tour off --low-memory
python -m experiments.renderer.run --warmup-tour on --low-memory
python -m experiments.renderer.run --warmup-tour prepare --offscreen --low-memory
```

These runs use only the lab's own settings file and restore the previous
choices afterward. The lab uses its own bundle identifier and a preparation
key that includes the remapped scene masks. A successful lab run cannot
mark the playable game as prepared. The camera visits 14 positions. Each collects the first
60 frame intervals, without a settling delay, PNG encoding or the separate
mesh readback test. The first island entry starts at Unity startup. Later
transitions include the scene switch. Inspect the first frames and worst
intervals after camera cuts separately from the loads. Repeat in reverse
order. Metal may already have cached programs on this device.

Use `--validate` separately to check Apple diagnostics. `--offscreen`
requests one manual camera render per view in batch mode. This only tests
execution and cannot establish interactive frame rates or visual parity.
The **prepare** mode uses the CLI's one-launch arguments with the lab's
persistent option turned off. It checks every distinct row at the first
view, before any island transition or retry. **On** also prepares the full
list automatically on a new lab configuration. On repeat runs the startup
budget can expire during catalog loading. The report flags that condition
and requires a real submission later in the tour.

```sh
python -m experiments.renderer.run --warmup-tour sweep --low-memory --validate
```

The **sweep** always runs offscreen. The lab repeats the renderer's
startup scan on each island until all available entries have been tried.
The test calls the same bounded method as the game. It does not modify
the player DLL, advance the game or force a level into the playable app.
The report separates distinct rows, additional live shader instances and
rows whose shaders were unavailable. Each run also records the time
spent submitting requests, wall time and process memory peaks. The
converter's plan is an inventory of candidates. A submission cannot
establish that a real draw used the same Metal pipeline.

#### Measurements with the complete list

On 14 December 2026, before automatic first-launch preparation was added,
the signed ARM64 viewer ran the following sequence on an M5 Pro with 48 GB
of memory. Each row is a new process using the
same bundle, low-memory settings, five islands, 14 offscreen camera
draws and Metal validation disabled. The one-time option used the same
arguments as `foy play --prepare-shaders`. The two **On** runs used the
saved setting with no job arguments supplied by the test. The native
entry selected parallel compilation.

| Launch order | Unique rows submitted | Unity warmup time | Entire route | Peak footprint |
| --- | ---: | ---: | ---: | ---: |
| Prepare | 1,702 | 117.911 s | 192.30 s | 6.25 GiB |
| Prepare again | 1,702 | 0.226 s | 36.14 s | 6.27 GiB |
| On | 1,702 | 0.358 s | 36.29 s | 6.25 GiB |
| Off | 0 | 0 s | 35.74 s | 6.14 GiB |
| On again | 1,702 | 0.235 s | 35.50 s | 6.22 GiB |

Each enabled run submitted 1,702 variants in 391 batches during startup.
In both **Prepare** runs the first camera view already had a submission
for every entry in the plan. There were no rejected batches, duplicate
submissions or further submissions on later islands. All five runs
completed all views.

Unity warmup time includes plan parsing, shader asset loading, calls into
the renderer and later scene scans. Driver work can continue afterward.
The large drop on repeat launches is consistent with cache reuse. We
did not clear system caches or count driver hits. Other work on the Mac
could affect timing. Off ran after preparation. These data cannot show
a cold comparison against Off, a gameplay frame-rate improvement, or
memory headroom on an 8 GB M1.

Four additional runs enabled both Metal API and shader validation.
On the low-memory preset, Prepare and On each submitted all 1,702
entries. Off submitted none. The fourth run repeated Prepare on the
viewer’s highest quality preset, again submitting every entry. All
four completed the 14 offscreen draws without a Metal diagnostic.
This test always uses a 320 × 180 HDR target. The presets change
texture quality, shadows and foliage. They cannot establish performance
at full display resolution.

The lab intentionally omits gameplay scripts, which Unity still mentions
in its player log. Keep validation separate from performance measurements.
With validation enabled, Prepare reached 8.18 GiB of peak footprint on
the low-memory preset and 10.36 GiB on the highest preset. These values
include the cost of the validation layers.

```sh
python experiments/renderer/build.py --linked-test --island 8 10
python experiments/renderer/run.py --island 8 10 --cycles 3 --validate
```

Unity preloads `sharedassetsN.assets` by the scene's build index. When an
island moves to a different index the fixture moves its companion with it,
retargets serialized external references and verifies the rewritten files.
Stream paths, object IDs and mesh payloads stay unchanged. Preloading the
wrong companion can bring menu cameras into an island and leave render
textures attached during a scene change. The viewer registers the cubemap
as an explicit resource and uses the island's original directional light.

## What the tests measure

* The tour checks 14 known camera positions, 512 Crest displacement,
  velocity and normal probes per frame, active GPU Instancer managers and
  the CPU mesh consumers resolved at build time. It checks for crashes,
  shader failures, missing texture streams, blank frames and error colors.
  The stripped viewer emits messages about missing gameplay components in
  prefabs. Those counts are reported separately from renderer failures.
* The viewer chooses the authored Very High and Low presets based
  on system memory. Below 15 GiB it limits the initial window to 720p,
  targets 30 FPS and uses FXAA as the fallback. Low omits two top texture
  mips, reduces detail distance to 30% and turns off detail shadows. The
  full preset uses SMAA as the fallback and targets 60 FPS.
  `--low-memory` forces the smaller preset
  on a larger Mac. It does not emulate an M1 or constrain physical memory.
* Interactive viewing starts with temporal AA when supported. Press T to
  switch between temporal AA and the preset fallback. Changing islands
  or viewpoints resets history. Automated tours use the preset unless
  `--temporal` is set. With that option each view must show motion-vector
  and depth requests and a complete eight-frame jitter sequence.
* `--validate` enables [Metal API validation](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-api-usage)
  and [shader validation](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage)
  only for the test process. Both startup banners must be present. The
  runner collects errors without interrupting the first draw and fails the
  check on missing bindings or other Metal diagnostics. Geometry checks
  log the cloth normals, transforms and light probe health after each
  measured view. Use uninstrumented
  runs for frame timing. The [metal-ai-skill workflow](https://github.com/rudybear/metal-ai-skill)
  informed these checks. No external server or agent installation is required.

## Ocean coverage

The water check records three ordinary coastal views, then isolates the
ocean in an offscreen render target. It clears to magenta, disables
post-processing and tests the pixels below the horizon. A camera-scoped
command buffer supplies controlled displacement textures and restores the
simulated texture after each transparent pass. The game and interactive
viewer never use this mode.

The 133 coverage samples comprise nine flat, ramp and layer controls,
16 alternating displacement tests and 108 live frames from nine camera
locations. A missing slice, blank image, truncated run or any exposed
pixel fails the strict test. Compare the number of affected frames,
total pixels and worst frame by group. The deliberately steep alternating
signals can expose single pixels at a tile edge due to finite sampler and
raster precision. The check reports those too.

For each affected frame the lab saves a one-bit coverage mask in
`gaps-<case>-<sample>.bin` after the sea-plane test. Bits run left to right,
most significant first. Rows and reported zero-based `[x, y]` examples start
at the PNG's top left. Unity readback starts at the bottom left, so its
row is `719 - y`. The report shows up to eight frames per group and eight
pixels per frame. Ring counts cover the 2×, 4×, 8×, 16× and 32× boundaries
within the measured 48× ocean scale radius.

`largest_component_px` counts pixels connected by sides or corners.
`aligned_components` flags possible dotted lines by counting at least three
separate component centers in a four-pixel-wide band spanning at least
32 pixels. The offline check scans angles in 0.25° steps and marks frames
with more than 512 centers as sampled for alignment. Neither measurement
changes the zero-gap rule. For legacy runs only matching first and worst
PNGs can supply shapes. `unknown_frames` counts affected frames without
verified shapes. Their gaps still contribute to the totals.

For an offline reread, pass a completed run directory to
`python experiments/renderer/check_water.py` or `python experiments/renderer/check.py --require-meshes`.
