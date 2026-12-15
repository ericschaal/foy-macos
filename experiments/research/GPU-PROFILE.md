# Profiling the Mac player with Metal

Use the full checkout, a signed diagnostic player and a quicksave in its
disposable profile. Follow the [private host setup](../../diagnostics/README.md)
first. Quit the playable app. The diagnostic host uses Steam and a real private
room. Never share raw traces, shader sources, screenshots or logs.

## Capture and replay

1. Run `python experiments/player/host.py --reload --metal-frame`. Keep the
   window focused at a fixed size. This mode runs alone. It requires 10 GiB
   free for a local trace and working space. The observer brackets two
   Unity updates because the built-in renderer submits multiple command
   buffers per update. It cancels if focus or display settings change.
2. Check the host status, the `metal_frame` result and error counts by phase.
   The [known loading and shutdown errors](../../diagnostics/ERRORS.md) still
   fail the strict host check. Look in the private run directory for
   `frame.gputrace`. Verify the draw sequence, camera and complete final
   pass in Xcode. A partial frame can omit the post-processing stack.
3. With Xcode's GPU debugger selected, read an existing embedded profile.
   Set `TRACE` to the local package. Use the symbol file from the same
   conversion, or omit `--symbols` to keep anonymous pipeline labels.

```sh
python experiments/player/metal_profile.py "$TRACE" --embedded 0 \
    --symbols .build/graphics/symbols.json --shader-stats
```

Omit `--embedded 0` for a new overlapping replay on a temporary APFS clone.
The helper terminates only the session it creates. If a replay fails or
returns a zero-duration timeline, inspect the capture in Xcode. Some
multi-frame captures caused replay-service crashes in testing. A successful
load alone is insufficient to report shader costs.

The report ranks pipelines by attributed cost. `uses` counts the debugger's
invocations, not pixels. `--shader-stats` requests each stage's instruction,
texture and register counts, including spills outside the top 15 rows.
The reader checks the stage, use count and rounded cost against the original
table. Per-shader percentages are not additive durations. Never compare two
whole-replay timings without checking the workload.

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

For throughput, run the [separate frame timing probes](../../diagnostics/README.md#resolution-scaling-on-ultra)
without Metal capture or validation. Check the dimensions Unity reports,
active AA, focus, camera stability, timing coverage and restoration. Record
host and guest counts, preset and memory policy. Keep M1 measurements separate.

## Shared temporal color

The [optional preview](../../postprocessing/README.md#shared-temporal-color)
uses the game shader with a single HDR output after proving both writes
identical. Use `python experiments/renderer/temporal_readback.py` after
the full link check for a byte comparison. Add `--benchmark` for paired
timings with validation off. A 3456 × 1928 RGBA16Float target contains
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

After a full conversion, select Xcode with the Metal toolchain installed.
Run the following from the checkout when the Mac is idle. Use the same
output directory and graphics cache as the conversion.

```sh
.build/venv/bin/python -B -m experiments.renderer.metal_targets out --workers 4
```

The check uses [Apple's pipeline scripts](https://developer.apple.com/documentation/metal/compiling-binary-archives-from-a-custom-configuration-script)
and the synthetic layouts from the converter. It verifies the exported
functions and each archive's pipeline table for `applegpu_g13g`,
`applegpu_g13s` and `applegpu_g13d`. The macOS 13 archive target is
specific to this experiment. Temporary libraries stay outside the app.

The final JSON counts identical configurations once. Unpaired stages
receive an intermediate representation (AIR) check only. Interrupting
the run cancels pending work and omits the final report. A successful
run still leaves live Unity layouts, frame timings and underwater
rendering to be tested on a physical M1.
