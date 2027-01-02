# Metal profiling and shader replay

Use a captured frame to find expensive programs, then measure one compiler
change at a time. The first set covers seven prepared graphics jobs from
Survival Fountain of Youth builds 27436499 and 27697416. It runs 22 offscreen draws
with deterministic synthetic inputs. Both tools work without launching the game.

## Freeze once

Run in `compiler/` on Apple silicon with the usual [build tools](../README.md).
Use trusted local files. Bundles include game bytecode and generated Metal.
Traces may also contain textures, buffers and shader source. Keep all of
them private. Each output directory must be new.

```sh
make replay-tools
tool=target/release/shader-library
mkdir -p .build
work=$(mktemp -d "$PWD/.build/metal.XXXXXXXX")
data="../game/Survival Fountain of Youth_Data"
"$tool" freeze-islands "$data" "$work/bundle"
"$tool" replay "$work/bundle" "$work/cpp"
```

Freeze reads the Windows Data directory, prepares the same jobs as the Unity
converter and saves the DXBC plus both translators' Metal. It does not fetch
the shader corpus. Replay only needs the bundle, `shader-library` and the
adjacent `shader_readback` executable. It checks the hashes, jobs and input
recipes before translating the saved bytes with the current Rust compiler.
Bundles from versions 1, 2 and 3 still run their original 11, 15 and 20
cases respectively. Freeze a version 4 bundle to time both new shadow controls.

## Test a compiler change

Keep the bundle from before the change. First run the Rust comparison on
an unchanged compiler to estimate noise. Rebuild after the edit, then run
again with a fresh output name. Leave other GPU workloads idle.

```sh
"$tool" replay "$work/bundle" "$work/control" --baseline rust
# Edit the translator, then rebuild.
make replay-tools
"$tool" replay "$work/bundle" "$work/candidate" --baseline rust
"$tool" replay "$work/bundle" "$work/detail" --case "Terrain Patches" --profile
```

The default reference is frozen C++. `--baseline rust` uses the frozen Rust
output. `--profile` collects a separate [Metal capture](https://developer.apple.com/documentation/xcode/capturing-a-metal-workload-programmatically)
for each side after all timing finishes. It requires Xcode's `gpudebug`
(tested with 1.0) and a device supporting GPU trace documents. Run
`make test-replay PLAYER_DATA="$data"` for a temporary capture test or
`make bench-islands PLAYER_DATA="$data"` for a fresh C++ comparison without
debugger profiling. Outside the timed batches the latter checks both shadow
meshes without wind and with a tilted transform and no normal bias.
Linked grass shaders run with an identity transform and both signs of zero
wind. The isolated grass fragments run in safe math and also exercise negative
zero, a negative weight, the smallest positive normal and the threshold
between one probe and two in fast math.
Neither command retains artifacts.

## Start from a frame

Choose a saved `.gputrace` from the converted app with a known camera, display
size and complete final pass. Use the same converted app, Data directory
or shader pack for Unity names. With `trace` and `metal` pointing to those
local paths, run the following in the same shell.

```sh
"$tool" profile "$trace" --metal "$metal" --bundle "$work/bundle" > "$work/frame.json"
"$tool" replay "$work/bundle" "$work/hot" --from-profile "$work/frame.json"
```

Profile uses a private, temporary copy of the trace. Keep the trace and
temporary directory on the same APFS volume for cheap cloning. A normal
run measures an overlapping replay. To read an existing embedded session,
add `--embedded 0` for the first one, or specify another known index.
If Xcode flags a new profile as inconsistent, the tool discards it and
collects counters once more. It records `recollected: true` on success.
An inconsistent embedded profile, a second unstable measurement, zero
duration, or a serial replay fails the command. No timing samples are retried.

* `shaders` ranks individual stages and pipelines. `graphics` sums sampled
  cost across pipelines sharing a packed graphics function. Compute kernels
  share an entry name and stay separate in `shaders`.
* With either `--metal` or `--bundle`, the profiler verifies the full source
  digest from retained libraries. The short symbol alone cannot identify
  the shader. Unity names can have aliases. `--bundle` lists matching cases.
  Without either option, the raw profile is useful for inspection only.
* `--from-profile` matches the stage and full source hash against **either**
  frozen translator and selects all matching stimuli, hottest job first.
  It never takes executable code or file paths from a profile. No match
  stops the run. A capture from a different compiler may have different
  sources even when the Unity material name is unchanged.

## Read the results

`report.json` identifies the measured compiler, native probe and exact
`bundle.json` by SHA-256. The bundle records the two binaries that produced
the frozen sources. A profile's `capture_sha256` identifies the `capture`
file inside its trace package. Keep the whole package to replay it.

Use `jq` to print the case, Rust and reference medians
in microseconds per pass, and the paired percentage change.

```sh
jq -r '.cases[] | [.id, .quartiles_us[0][1], .quartiles_us[1][1],
  (100 * (.paired_ratio - 1))] | @tsv' "$work/cpp/report.json"
```

Each [case](src/replay/islands.rs) uses a 320 × 320 target. The first
fifteen measure one stage with the other fixed. The last seven measure
the actual vertex and fragment shaders together. The linked draws use
the five-card mesh with four reflection settings and three shadow settings.
`Grass cards cutout` scales and translates depth. `Grass cutout identity`
removes that transform. `Grass cutout still` also sets wind speed to zero.
Compare these draws separately when measuring the cost of each path.
Both sides share the Metal allocations.
Readbacks must be finite, nonconstant and bit-identical in all four RGBA32F
channels with shader instrumentation on and off. Both isolated grass vertex cases
also check the instance owning every pixel against a CPU map. The cards
use five independent quads per instance, alongside the denser grid. The
mask sweep uses box projection and zero blend weight. At 50% coverage,
the controls disable projection for sky reflection or use boxed probes
with weights of 0.4 and 1.0. All cases retain distinct synthetic textures.

A separate process disables validation and capture, checks a full batch
for each side during warmup, then times 21 alternating ABBA/BAAB blocks.
Each sample uses GPU command-buffer time divided by the number of passes.
`paired_ratio` is the median of the 21 block ratios, each the geometric mean
of two Rust/reference ratios. Below one favors Rust. Repeat the run before
drawing conclusions. Compare `stimulus_sha256` across compiler revisions
and `fixture_sha256` when the generated sources should also be identical.

With `--profile`, each case includes trace paths and per-stage instructions,
texture reads, registers and spills. The probe checks the captured batch's
pixels, pipeline source label, device and draw count. For a linked draw,
the label hashes the concatenated vertex and fragment source digests
in that order. Timeline counters and
bandwidth describe the whole replay. Sampled cost helps choose work to
investigate. Use paired measurements for isolated changes and uncaptured
frame timings for gameplay claims.
