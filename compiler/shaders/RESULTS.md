# Rust and C++ HLSLcc on Apple M5 Pro

Measured on 18 December 2026 on macOS 27.2.1 using the macOS 26.5 SDK,
Apple Clang 21 and Rust 1.100.1. Rust commit `cd731d4` and the bundled
C++ worker received the same verified DXBC. These are standalone
offscreen workloads. The Unity converter still uses C++.

**Rust used 16.89% less GPU time across 14 workloads without the selection
outline.** The nine runs ranged from 16.80% to 16.96% less. Excluding both
foveation kernels as well leaves an 8.90% saving across 12 workloads.
Each workload has equal weight in the geometric mean of paired time ratios.

| Group | Workloads | Rust GPU time vs C++ |
| --- | ---: | ---: |
| Distance field, both 3D interpolations and Gerstner | 4 | -18.97% |
| Compute | 8 | -26.78% |
| Draws without the outline | 6 | -1.61% |
| All draws | 7 | -7.35% |
| All workloads including the outline | 15 | -18.28% |

All 15 matched the CPU expectations in every round. Five were within 2%
of C++. The [alternate inputs](#sensitivity-to-the-inputs) include cases
where C++ wins, especially 16³ volumes and mixed ray hits.

## What changed

The initial baseline used 1.58% more GPU time than C++ without the
outline. At Rust commit `250aa8b` this had become 14.31% less. The latest
work brought that to 16.89% less. On the four requested workloads the
three results were +4.76%, -16.66% and -18.97%.

Nine workloads changed since `250aa8b`. A separate set of nine rounds
paired the two Rust outputs directly, rotating the order of the workloads.
Fixture digests matched after replacing only the Rust source and its
hash. This comparison checks the effect of the compiler changes despite
differences in device speed between runs.

| Workload | `250aa8b` vs C++ | `cd731d4` vs C++ | New vs prior Rust, paired directly |
| --- | ---: | ---: | ---: |
| Foveation, array | -52.72% | -52.86% | -0.48% |
| Foveation, single texture | -50.14% | -51.32% | -2.30% |
| Interpolate two volumes | -25.45% | -26.46% | -1.39% |
| Interpolate volume to color | -14.69% | -15.31% | -0.73% |
| Downsample, R | -0.02% | -13.86% | -13.83% |
| Downsample, RG | +0.06% | -6.50% | -6.50% |
| Gerstner waves | -21.88% | -28.23% | -7.82% |
| 3D distance field | -2.89% | -3.57% | -0.48% |
| 3D slices | +1.42% | -5.96% | -7.02% |

* [Volume interpolation and downsampling](../crates/hlslcc/src/metal/dispatch.rs)
  rearrange independent threads for neighboring reads or to reduce divergent
  branches. The volume pass checks only the two axes that can leave the grid.
* [Gerstner waves](../crates/hlslcc/src/metal/ir/ranges.rs) check a
  unit-stride record range once at loop entry. Negative or out-of-view
  ranges use the original checked loop.
* [Ray marching](../crates/hlslcc/src/metal/loops.rs) removes a redundant
  quad vote when the loop's first vote already guards all samples.
* [Slice decoding](../crates/hlslcc/src/metal/ir/branch.rs) moves expensive
  arithmetic behind a shared uniform condition. Values needed by both
  paths remain available.
* [Foveation](../crates/hlslcc/src/metal/lookup.rs) replaces rounded square
  root and multiply tests with equivalent binary32 thresholds. The
  [optimizer](../crates/hlslcc/src/metal/ir/optimize.rs) removes the unused
  computations after rewriting.

See the [compiler map](../crates/hlslcc/README.md) and [optimization
experiments](RESEARCH.md) for proof conditions and rejected alternatives.

## What the late pass contributes

A separate experiment paired Rust with itself at `cd731d4`. In an isolated
build, returning immediately from [`Block::optimize`](../crates/hlslcc/src/metal/ir/optimize.rs)
disabled the late passes while keeping the same decoding, control-flow
plan, gradient placement, loop versioning and dispatch layout. Enabling
the passes again reproduced the recorded Metal hashes.

The late passes alone saved **10.80%** across the 14 non-outline workloads.
Excluding both foveation kernels as well reduced that saving to **0.93%**.
Four workloads changed. The other ten had identical Metal and contribute a
ratio of one. Each changed pair passed the CPU checks and ran nine rounds.

| Workload | Late passes on vs off | Range across rounds |
| --- | ---: | ---: |
| Foveation, array | -53.06% | -53.07% to -53.06% |
| Foveation, single texture | -51.86% | -52.02% to -51.84% |
| 3D distance field | -3.83% | -4.25% to -3.66% |
| 3D slices | -7.05% | -7.08% to -7.02% |

Disabling just division refinement cost the two foveation kernels most
of their speedup. With the other passes held constant, enabling refinement
saved 46.00% and 40.71%. Enabling lookup folding separately saved 12.38%
and 5.19%. These effects interact and cannot be added.

Five rounds on the alternate inputs showed why the pass should be checked
on more than the default scene. It saved 4.09% on immediate hits, 1.63% on
mixed hits and 0.14% on a far surface. It cost 0.58% on long marches and
3.28% on all misses. The slice shader with normal decoding enabled used
1.17% less time. The Gerstner and 3D interpolation gains come from
other phases of the compiler.

## GPU measurements

Both backends matched the CPU expectations on all 15 timing fixtures
in all nine runs. Times are microseconds per dispatch or single-draw
render pass. **Negative deltas favor Rust.** The range shows the smallest
and largest paired delta across the nine runs. Use the paired deltas to
compare backends. The two time columns are independent medians, which
can move differently as GPU speed varies.

| Workload | Unit | Rust µs | C++ µs | Paired delta | Run range |
| --- | --- | ---: | ---: | ---: | ---: |
| Foveation, array | dispatch | 5.195 | 11.013 | -52.86% | -52.94% to -52.81% |
| Foveation, single texture | dispatch | 4.038 | 8.290 | -51.32% | -51.34% to -51.27% |
| Interpolate two volumes | dispatch | 5.666 | 7.699 | -26.46% | -26.61% to -26.36% |
| Interpolate volume to color | dispatch | 4.810 | 5.679 | -15.31% | -15.90% to -15.24% |
| Downsample, R | dispatch | 4.547 | 5.276 | -13.86% | -14.09% to -13.80% |
| Downsample, RG | dispatch | 5.844 | 6.245 | -6.50% | -6.61% to -6.36% |
| Clear texture array | dispatch | 4.003 | 4.003 | 0.00% | -0.03% to +0.02% |
| Gerstner waves | dispatch | 5.164 | 7.194 | -28.23% | -28.25% to -28.19% |
| Unlit color | pass | 8.598 | 8.599 | +0.05% | -1.39% to +0.60% |
| Copy | pass | 9.054 | 9.041 | -0.22% | -1.76% to +0.13% |
| Copy with NaN handling | pass | 8.979 | 9.028 | +0.23% | -0.49% to +2.01% |
| Selection outline | pass | 13.219 | 20.471 | -35.42% | -35.50% to -35.38% |
| Whirlpool | pass | 8.460 | 8.649 | +0.01% | -0.66% to +2.17% |
| 3D distance field | pass | 10.593 | 10.960 | -3.57% | -3.71% to -3.40% |
| 3D slices | pass | 14.089 | 14.984 | -5.96% | -6.01% to -5.91% |

### Sensitivity to the inputs

Each of the 17 controls used three extra runs with the same paired
probe and CPU checks. These inputs are excluded from the main averages.

| Input volume | Two volumes vs C++ | Volume to color vs C++ |
| --- | ---: | ---: |
| 16³ | +9.68% | +10.98% |
| 25 × 33 × 23 | -8.11% | -0.58% |
| 32³ | -18.45% | -1.25% |
| 64³ | +1.29% | -20.76% |

| Alternate input | Rust GPU time vs C++ |
| --- | ---: |
| Gerstner, alternating crests and troughs | -32.91% |
| Gerstner, 6 records per slice | -36.61% |
| Gerstner, 32 records per slice | -39.56% |
| 3D slices with normal decoding | 0.00% |
| Ray march, immediate hits | -3.71% |
| Ray march, mixed early hits, later hits and misses | +11.28% |
| Ray march, surface on the left half of the third layer | +2.93% |
| Ray march, full surface on the last layer | +1.60% |
| Ray march, all misses | +3.80% |

All-miss fields were especially noisy, ranging from +2.76% to +8.22%.
The [stepped mip fixture](RESEARCH.md#quad-derivatives-and-ray-marching)
separately checks how Rust handles divergent gradients. C++ differed at
four pixels there. This is outside the paired workloads.

### Why the outline matters

The selection shader returns early for a zero object ID. Rust can evaluate
the texture reads across a four-pixel quad and preserve the early result
for background pixels. A separate test on 17 December changed only the object IDs in the 512 × 512 input. Both backends
passed bitwise CPU checks on each input. Five rounds rotated the order of
the images. These controls are excluded from the 15-workload mean.

| Background | Layout | Rust µs | C++ µs | Paired delta |
| ---: | --- | ---: | ---: | ---: |
| 52,429 pixels | First 52,429 in row order | 11.938 | 11.897 | +0.33% |
| 52,429 pixels | Every fifth pixel, staggered by row | 13.213 | 20.464 | -35.39% |
| 131,072 pixels | Left half | 10.511 | 10.528 | -0.12% |
| 131,072 pixels | Checkerboard | 13.211 | 20.450 | -35.43% |

Foreground IDs were all one. The staggered case sets the ID to zero when
`(x + 3*y) % 5 == 0`. The main benchmark uses the same background pattern
and chooses one or two for the foreground according to `x < y`.
The large advantage occurs with neighboring background and foreground
pixels. Images with only background or only foreground were within 1%.

### How to read the numbers

* The [fixtures](src/gpu/fxc.rs) use 512 × 512 foveation and downsampling,
  48³ interpolation, a 256 × 256 × 4 clear, and 128 × 128 × 3 Gerstner
  dispatches. Foveation uses one or two layers. Draws use 512 × 512,
  except the two volume previews at 256 × 256. The cases use deterministic
  inputs, including zero-phase waves and a synthetic distance field.
* The [Metal probe](../graphics/tests/shader_readback.m) compiles both
  programs with Metal 2.3 and fast math disabled. It initializes the same
  physical allocations separately for each backend and verifies all output
  words before timing. The measured buffers contain 128 dispatches or 64
  render passes. Each draw uses a fresh render pass with a clear and store.
* The probe uses Metal command buffer GPU start and end times. These include
  GPU scheduling and pass costs. CPU translation, pipeline creation, command
  encoding, readback and shader instrumentation are outside the measurement.
* Each workload starts with one untimed four-buffer block, then alternates
  Rust/C++/C++/Rust and C++/Rust/Rust/C++ for 21 measured blocks. Nine
  runs yielded 378 samples per backend per workload, or 11,340 measured
  command buffers. Each block gives a ratio
  `sqrt((rust1 × rust2) / (cpp1 × cpp2))`. The table takes the median of
  21 block ratios in each run, then the median of nine runs. The absolute
  times independently take the median of 42 samples per backend, then
  the median across runs. Dividing those columns can differ from the
  paired delta when both backends speed up or slow down together.
* These are offscreen workloads on one machine. They give no frame-rate
  estimate for a game or another GPU. The range is descriptive and does
  not imply statistical significance. The selection outline has an outsized
  effect on the aggregate.

## FXC coverage

The [source library](README.md) contains 515 pinned files. The index hash
was `66261f72bef4715a2a1a8d504863e626b187d3e7aeac351e3fd5300ed4018ca7`.
The x64 Microsoft Windows SDK 10.0.26100.3916 frontend used `/O3 /Gec`.
The sweep covered 1,151 base jobs and 1,466 additional keyword jobs.

| Check | Rust | Bundled C++ |
| --- | ---: | ---: |
| Distinct vertex DXBC compiled by Metal | 404 / 404 | 404 / 404 |
| Distinct fragment DXBC compiled by Metal | 782 / 782 | 782 / 782 |
| Distinct compute DXBC with Metal pipelines | 104 / 104 | 90 / 104 |
| All distinct DXBC | 1,290 / 1,290 | 1,276 / 1,290 |
| Successful stage jobs including duplicate DXBC | 2,615 / 2,615 | 2,601 / 2,615 |
| Linked vertex/fragment pairs | 1,253 / 1,253 | 1,253 / 1,253 |

FXC produced 1,804 Unity built-in, 395 Post Processing and 416 Crest stage
jobs. Two no-keyword probes in Crest's `Masked.shader` failed in FXC before
bytecode generation. Two complete vertex/fragment pairs also require
geometry stages and are excluded from linking. Four earlier C++ link
errors came from the harness forcing RGBA attachments on one scalar and
three two-channel outputs. The corrected harness checks matching formats
on all shared pairs.

All nine previously missing distinct Rust inputs now compile, link and
have GPU readback coverage. These cover 11 jobs across MeshPreviewShader,
Preview3DSDF, Preview3DSliced, UpdateShadow, UnderwaterEffect and
UnderwaterCurtain. The curtain fragment uses a controlled vertex fixture for
readback. The real pair also passes the pipeline check.

The C++ worker emitted an incompatible four-component `bitReverse` result
for a two-component destination in all 14 Crest FFT kernels. Rust's results
matched a direct CPU Fourier transform at every tested size and direction.
Metal shader instrumentation raised the two 512-point kernels' threadgroup
allocation from 24 to 48 KiB, above the 32 KiB device limit. Both passed
with Metal API validation and the same bitwise checks. The other 70 FXC
cases also used shader validation. See [Apple's shader validation guide](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage).

On the 1,276 shared successes the Rust backend emitted 3,984,473 bytes of
Metal source versus 6,239,212 for C++, a 36.14% reduction. This counts
each distinct DXBC once. Source length alone says nothing about GPU time.

## CPU translation speed

On the 1,276 common FXC successes, the current Rust build translated
**8.93 times as many stages per second** as bundled C++. It spent
4.311 ms more per sweep than the previous Rust build (13.89%).
This is a cost of the new compiler pipeline. GPU performance is the
optimization target.

| Translator | Median per sweep | Range of medians | Stages/s |
| --- | ---: | ---: | ---: |
| Rust 250aa8b | 31.030 ms | 30.640–31.305 ms | 41,121 |
| Rust cd731d4 | 35.341 ms | 35.128–35.631 ms | 36,105 |
| Bundled C++ | 315.553 ms | 314.339–326.890 ms | 4,044 |

Each of nine rounds rotated the backend order. Each invocation warmed
up once, verified emitted source against the saved survey and timed
11 single-threaded sweeps in DXBC digest order. The table shows the
median of those nine medians. The [Rust benchmark](src/bench.rs) used
a manifest restricted to shared successes. A local C++ harness called
`TranslateHLSLFromMem` with the [worker's flags and reflection callbacks](../graphics/translate.cpp).
The timing includes each backend's own reflection work. It excludes
process startup, disk access, final serialization, Metal compilation
and GPU execution. This measures the translation step only.

## Separate coverage checks

| Frontend | Stage jobs | Frontend errors | Distinct DXBC | Rust compiled | C++ compiled | Rust linked | C++ linked |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| vkd3d 1.19 base | 1,151 | 118 | 659 | 641 | 434 | 489 | 269 |
| vkd3d 1.19 with variants | 2,617 | 332 | 1,107 | 1,079 | 633 | 1,100 | 480 |

The vkd3d source regressions translated 35 stages (34 distinct bytecodes)
and passed 18 compute and 17 graphics readbacks. The independent vkd3d
`d3d12.c` set compiled 48 of 50 SM4 inputs and 157 of 193 SM5 inputs through
Rust. Its 27 selected GPU readbacks all passed.

Including FXC and Proton, 182 shader readbacks passed. Four additional
native GPU tests passed separately. The readbacks check a subset of the
inputs that compile.

The vkd3d non-array foveation input produced 7 instead of 11 for the
first C++ output texel and was excluded from that separate timing run.
Both FXC foveation workloads passed. No vkd3d timing enters the FXC table.

Follow the [reproduction commands](README.md#fxc-and-replay). The main
table used nine invocations of `make bench-fxc` on one saved survey.
The alternate table used three invocations of `make bench-fxc-controls`.
Each run retranslated its bytecode and emitted individual `GPU_RESULT`
records. The comparison checked the shader, fixture and DXBC digests.

## Valve Proton and vkd3d-proton

The [Valve Proton snapshot](https://github.com/ValveSoftware/Proton/tree/e78e12322b45bb31e95420a98d41e9aa13c2c07f)
pins [DXVK](https://github.com/doitsujin/dxvk/tree/4ea31ab2500c3f4fb790c3c3b886112348ba32fe/subprojects)
and [vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton/tree/b5cecb26d2854208bb63d221357095168710c516).
DXVK uses [dxbc-spirv](https://github.com/doitsujin/dxbc-spirv/tree/2221a8497235fd6a75e105272f5f408dbc1cc436).
The [dxil-spirv DXBC path](https://github.com/HansKristian-Work/dxil-spirv/blob/219d770799606f15abb3c57a8a9b9d19c2ae94ca/bc/module_dxbc_ir.cpp)
in vkd3d-proton uses a [different revision](https://github.com/doitsujin/dxbc-spirv/tree/29c93aeecd55533a357fdd7c95be5587d1c1f506).
The [derivative pass](https://github.com/doitsujin/dxbc-spirv/blob/2221a8497235fd6a75e105272f5f408dbc1cc436/ir/passes/ir_pass_derivative.cpp)
informed how the Rust compiler handles fragments that exit early. The
Rust backend still emits Metal directly and has no Proton dependency.

The [pinned tests](README.md#proton-conformance-tests) contained 758
DWORD arrays with 722 distinct blobs. Filtering to supported profiles
left 615 distinct inputs. Of these, 182 overlap the vkd3d 1.19 tests
and 433 are additional. Each success below required Metal compilation
and, for compute, pipeline creation.

| Independent inputs | Total | Rust before Proton | Rust now | Bundled C++ |
| --- | ---: | ---: | ---: | ---: |
| SM4.0 and SM4.1 vertex and fragment | 34 | 25 | 32 | 9 |
| SM5.0 vertex, fragment and compute | 581 | 500 | 543 | 94 |
| All eligible | 615 | 525 | 575 | 103 |

Rust compiled all 103 C++ successes and 407 of the 433 additional inputs.
The C++ worker emitted 130 programs, 27 of which failed Metal checks.
Eight workers returned errors and 477 terminated with SIGSEGV. All 477
were among the 610 inputs without an RDEF reflection chunk. This is a
test of the standalone workers on largely stripped bytecode. The Unity
comparison above uses a different distribution of inputs.

The Rust changes cover simple switches, packed flat varyings, selected
[minimum precision](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/using-hlsl-minimum-precision)
stage inputs and outputs, sample and primitive IDs, 2D
[texture residency](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/checkaccessfullymapped)
and derivatives after early exits. All three selected graphics pairs
linked and 48 readbacks passed. They include all 16 active-pixel masks
in a quad, 1,024 individual MSAA samples and 229,376 pixels across seven
sparse tests with mapped black tiles and unmapped holes. The 40 remaining
failures include unsupported declarations, special inputs and outputs,
vertex UAVs and unsupported buffer layouts.

Separately, the DXVK revision of `dxbc-compiler --spv` emitted SPIR-V for
all 1,290 FXC inputs and all 615 eligible test inputs. Both
`spirv-val --target-env spv1.6` and
`spirv-val --target-env vulkan1.3 --scalar-block-layout` accepted all
1,290 FXC outputs and 613 test outputs. The two failures were scalar
composite extracts in raw and structured buffer feedback tests. This
measures SPIR-V validity only. There was no Vulkan GPU timing comparison.

## Local Unity players

The [read-only survey](README.md#survey-a-local-unity-player) scans loose
serialized files and UnityFS bundles. Counts below describe the two
installations tested on 18 December 2026. No game code or assets are
needed for the public regression tests.

The Windows build of **Sons of the Forest** (build 20228174, Unity
2022.2.16f1) contained 14,146 DXBC records across the player and its
bundles. Of 5,318 distinct inputs, 48 were geometry or tessellation
stages. Four empty compute entries contained no bytecode. Among the
remaining 5,270 vertex, fragment and compute inputs, only two were
already in the public test set.

| Windows input | Distinct | Rust translated | Rejected |
| --- | ---: | ---: | ---: |
| Vertex | 961 | 909 | 52 |
| Fragment | 3,585 | 3,397 | 188 |
| Compute | 724 | 611 | 113 |
| Total | 5,270 | 4,917 | 353 |

Rust rose from 4,482 to 4,917 accepted inputs (85.0% to 93.3%). In
order, shared depth views added 182, grouped switch labels 50,
conservative depth outputs 17, operand decoding 27 and uniform placement
of biased samples 159. The M5 Pro compiled all 4,594 distinct generated
Metal sources, including compute pipeline checks. Remaining diagnostics
include 94 derivatives outside uniform flow and 68 centroid position
inputs. [Metal's fragment input rules](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=148)
restrict the built-in position to pixel-center sampling.

The macOS build of **Big Ambitions** (Unity 2022.3.62f2) provided 25,240
Metal records with 7,877 distinct payloads and no DXBC. It is useful for
studying which features ship in a Mac player. It contributes no translator
inputs. Neither survey tests game rendering, frame rate or C++ parity.

## Binary32 rounding

The [Metal emitter](../crates/hlslcc/src/metal/declarations.rs) computes
`r = 1/d`, `q = x*r`, then `fma(fma(-q,d,x),r,q)` in safe math mode.
This is a [Markstein correction](https://perso.ens-lyon.fr/jean-michel.muller/ASAP2010-a.pdf#page=4).
The argument below assumes round-to-nearest, ties-to-even and correctly
rounded operations. [Metal §§8.2 and 8.4](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=368)
also allow devices with round-toward-zero behavior. Recheck on each target.

Nonzero integer casts have magnitudes from 1 to 2³². For general float
vectors the optimized path restricts nonzero magnitudes to [2⁻⁶⁰, 2⁶¹),
keeping the reciprocal, quotient and nonzero residual normal. A zero
numerator keeps its sign. The float fallback uses native division and
the unsigned zero-scale path keeps the initial infinity or NaN.

Let `N = 2^23` and let `A,B` be the positive integer significands in
`[N,2N)`. In units of the quotient's last place, the exact magnitude
is `Q = s*A/B`, where `s = N` for `A >= B` and `2N` otherwise.

1. The reciprocal's relative error is below `1/(2N)`. As `N <= Q <= 2N-1`,
   rounding the product leaves `|q-Q| < 1.5` in those units.
2. The exact residual in scaled units is `(Q-q)*B`, with magnitude below
   `3N`. Rounding it costs at most one scaled unit. Before the final rounding,
   the error is bounded by `1.5/(2N) + (1+1/(2N))/B < 2/N`.
3. Only a midpoint `K/2` with odd `K` and `|2*s*A - K*B| < 4*B/N < 8`
   can change the rounded answer. Exact ties are impossible because
   `B < 2N` and `2s` is a power of two at least as large as `2N`.

The [release test](../crates/hlslcc/src/tests.rs) solves this congruence
modulo `2s` and checks every one of the 30,735,434 candidate pairs against
integer rounding. Run it with
`cargo test --release -p hlslcc corrected_quotients_near_binary32_midpoints`.
On the M5 Pro, four scalar and vector evaluations per pair, including
opposite signs and powers-of-two scaling, gave **zero errors in
122,941,736 results**. Separately, 75,497,472 mixed float results matched
native division bit for bit. Among 67,108,864 integer ratios, the initial
reciprocal multiply alone missed 11,811,624 times. The corrected helper
matched the CPU in every case.
