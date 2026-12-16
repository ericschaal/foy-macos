# Profiling the Mac player with Metal

The measurements here came from the private diagnostic player on an
M5 Pro. The prototype capture and replay drivers are in Git revision
`fec3113`. The current converter runs [Metal validation and draw tests](../../compiler/README.md#tests).
For gameplay, follow the [private host checks](../../diagnostics/README.md).
Keep traces, shader sources, screenshots and logs private.

## Reading a capture

Use a fixed camera, display size and focused window. The diagnostic host
bracketed two Unity updates because the built-in renderer submits multiple
command buffers per update. Verify the draw sequence, camera and complete
final pass in Xcode. A partial frame can omit the post-processing stack.
If replay fails or the timeline has zero duration, discard its timings.

The report ranked pipelines by attributed cost. The debugger’s invocation
count differs from pixel count. Check register spills and the instruction
and texture counts for each stage. Per-shader percentages do not add up
to a duration. Compare whole-replay timings only for equivalent workloads.

## M5 Pro, 15 December 2026

One 3456 × 1928 Ultra replay took 15.7967 ms with 3 of 20 cores sampled.
It covered 333 encoders, 1,866 commands and 228 shader entries. Xcode
reported 62.53 GiB/s read and 44.15 GiB/s write bandwidth.

| Pipeline group | Sampled cost | Busiest program |
| --- | ---: | --- |
| Ambient occlusion | 35.76% | 23.77% across 16 draws, 51 texture reads, 98 temporary registers |
| Selection distance | 8.28% | 3 compute dispatches, 9 reads and one write |
| Temporal AA | 4.90% | 10 reads and 27 temporary registers |
| Combined post effects | 3.64% | 9 reads and 29 temporary registers |

Only one shader reported spills in this frame, an exposure kernel with
320 spilled bytes and 0.09% attributed cost. A different scene had a
terrain fragment with 64 spilled bytes. Profile the scene of interest.

An experiment returned early when a whole SIMD group would be discarded.
It preserved the tested pixels but ran 0.5–3.3% slower across six coverage
patterns with 40 interleaved pairs each. The converter keeps the original
discard semantics. No precision, sampling rate or quality setting changed.

For throughput, compare [uncaptured frame intervals](../../diagnostics/README.md#resolution-scaling-on-ultra)
without Metal capture or validation. Check the dimensions Unity reports,
active AA, focus, camera stability, timing coverage and restoration. Record
host and guest counts, preset and memory policy. Keep M1 measurements separate.

## Shared temporal color

The [optional preview](../../compiler/titles/foy/packages/postprocessing/README.md#shared-temporal-color)
uses the game shader with a single HDR output after proving both writes
identical. The [native readback](../renderer/temporal_readback.m) compared
the two targets byte for byte and timed pairs with validation disabled.
A 3456 × 1928 RGBA16Float target contains
50.84 MiB of logical pixels. This is not a measurement of memory traffic
or peak process memory.

The signed preview host reloaded a private save on Ultra. After the
initial movement check, the camera stayed still. The 3456 × 1924 sample
covered 1,431 focused frames, then 2592 × 1444 covered another 2,106.
Both lasted 30 seconds. The observer restored the original window and
frame pacing. No gameplay errors appeared. The existing ten loading
and nine exit errors still failed the strict error check.

An independent 1280 × 720 capture contained two consecutive temporal
draws. Each bound only `color0` as RGBA16Float. The allocation IDs
for previous and next history differed and swapped on the next frame.
Bloom and the combined post-processing pass both sampled the allocation
just written. Check these bindings before attributing a result to sharing.

Focused control runs at 3456 × 1924 varied from 47.52 to 55.79 FPS.
Discard any comparison window that loses focus. The isolated perspective
draw saved about 0.14 ms, but these runs cannot establish a repeatable
change to whole-game FPS.

## Offline compilation for G13 GPUs

The prototype used [Apple's pipeline scripts](https://developer.apple.com/documentation/metal/compiling-binary-archives-from-a-custom-configuration-script)
and the synthetic layouts from the converter. It verified the exported
functions and each archive's pipeline table for `applegpu_g13g`,
`applegpu_g13s` and `applegpu_g13d`. The macOS 13 archive target is
specific to this experiment. Temporary libraries stay outside the app.

The report counted identical configurations once. Unpaired stages received
an intermediate representation (AIR) check only. These results leave live
Unity layouts, frame timings and underwater rendering to be tested on a
physical M1.
