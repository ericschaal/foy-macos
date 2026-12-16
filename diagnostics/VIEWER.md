# Island viewer measurements

The early rendering tests used a separate Apple silicon Unity player with
island geometry, Crest water, GPU Instancer managers and post-processing.
It sampled clear daylight with a static sky. It omitted gameplay, Steam,
saves and dynamic weather. The viewer and its runner were experimental.
Git revision `fec3113` retains that setup.

For a new conversion, use the [current GPU checks](../compiler/README.md#tests)
and [private host procedure](README.md#private-mac-host). The synthetic GPU
tests exercise the compiler without launching Unity. Scene transitions and
waterline checks still require gameplay.

## What the tests measured

The tour checked 14 camera positions, 512 Crest displacement, velocity and
normal probes per frame, active GPU Instancer managers and CPU mesh consumers.
The observer checked for blank images, error colors, missing texture streams,
shader failures and crashes. It recorded geometry, cloth normals, transforms
and light probes. The renderer kept the original streaming paths and object
IDs. Missing gameplay components in this stripped viewer were counted
separately from rendering failures.

The smaller preset limited the initial window to 720p, targeted 30 FPS,
omitted two top texture mips, reduced detail distance to 30% and disabled
detail shadows. The full preset targeted 60 FPS. Low on the M5 does not
simulate the memory or performance of a physical M1.

### Shader warmup tour

The viewer mapped game scene indices to the five islands in its test order.
The startup list retained all 1,702 shader entries, including 173 without an
island trigger. The islands together referenced 1,529 distinct entries.
Individual trigger counts were 699, 790, 757, 777 and 684 with overlap.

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

## Ocean coverage

Three coastal views established a reference. The test then isolated the
ocean in an offscreen render target cleared to magenta with post-processing
disabled. A camera-scoped command buffer supplied the controlled displacement
patterns and restored the simulated texture after each transparent pass.

The 133 coverage samples included nine flat, ramp and layer controls,
16 alternating displacement tests and 108 live frames from nine camera
locations. The test rejected missing slices, blank images, truncated runs
and any exposed pixel. Steep displacement signals could expose isolated
pixels at a tile edge due to finite sampler and raster precision.

The historical run found one exposed pixel across the 108 live frames and
ten across the 16 extreme displacement frames. No aligned line was measured.
These results failed the strict zero-gap test.

The analyzer counted connected pixels using sides and corners. It flagged
a possible dotted line when at least three component centers fell within a
four-pixel-wide band spanning at least 32 pixels. It tested angles in 0.25°
steps. Reported pixel locations were measured from the top left. The Unity
readback started at the bottom left, so the corresponding row was `719 - y`.
These tests examined gaps in the water surface. The [underwater camera
results](README.md#underwater-camera) cover a separate compositing issue.
