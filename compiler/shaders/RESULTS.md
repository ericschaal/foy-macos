# Rust and C++ HLSLcc on Apple M5 Pro

Measured on 18 December 2026 on macOS 27.2.1 using the macOS 26.5 SDK,
Apple Clang 21 and Rust 1.100.1. Rust commit `cd8af92` and the bundled
C++ worker received the same verified DXBC. These are standalone
offscreen workloads. The Unity converter supports C++,
[hybrid and Rust-only builds](#fountain-of-youth). The Fountain of Youth
profile defaults to Rust.
The [23 December follow-up](#shared-memory-and-split-rays) covers two later
optimizations and a fresh [Windows player survey](#sons-of-the-forest).
The [24 December comparison](#independent-metal-comparison) adds two
independent paths from DXBC to Metal and [mixed-color ray timings](#mixed-color-rays).
The [25 December island replay](#profiling-and-replaying-island-shaders)
connects an archived Metal capture to eleven controlled GPU workloads.
The [27 December vegetation results](#instanced-vegetation) compare linked
shadow and color passes with the same C++ shaders from that frame.

**Rust used 18.79% less GPU time across 14 workloads without the selection
outline.** The nine runs ranged from -18.99% to -18.66% relative to C++.
Excluding both foveation kernels as well leaves an 11.32% saving across
12 workloads. Each workload has equal weight in the geometric mean of
paired time ratios. Negative deltas favor Rust.

| Group | Workloads | Rust GPU time vs C++ |
| --- | ---: | ---: |
| Distance field, both 3D interpolations and Gerstner | 4 | -25.20% |
| Compute | 8 | -28.08% |
| Draws without the outline | 6 | -4.51% |
| All draws | 7 | -9.71% |
| All workloads including the outline | 15 | -20.03% |

All 15 matched the CPU expectations in every round. Five were within 2%
of C++. The [alternate inputs](#sensitivity-to-the-inputs) show where
results depend on the texture contents and dispatch geometry.

## What changed

The first Rust timing baseline used 1.58% more GPU time than C++ without
the outline. After the first ray, volume and wave changes Rust used 4.50%
less. Foveation brought the saving to 14.31% at `250aa8b`. Subsequent
optimizer work reached 16.89% at `cd731d4`. All five checkpoints used the
same 14 workloads, DXBC and C++ shader hashes.

The timed compiler represents control flow and memory operations as
typed Rust data through the last rewrite. Of 3,078 distinct public
bytecodes, 2,986 translated and 92 remained unsupported. The set of
accepted inputs stayed the same. Across the accepted inputs 86 programs
changed only in indentation. Four volume kernels and one distance-field
fragment changed generated operations.

These comparisons use the [same workloads](src/gpu/fxc.rs) with the
previous Rust build (`812bcb4`, the `cd731d4` compiler) and current Rust.
The last column comes from nine additional paired runs with the two
Rust versions on the device together. The earlier C++ comparisons used
three rounds for alternate inputs. Both current comparisons use nine
rounds. Device speed varied between experiments, so use the paired column
to assess the effect of changes to Rust.

| Workload | Previous vs C++ | Current vs C++ | Current vs previous Rust, paired directly |
| --- | ---: | ---: | ---: |
| 3D distance field | -3.57% | -19.04% | -15.70% |
| Mixed early hits, later hits and misses | +11.28% | -0.40% | -5.23% |
| Mixed hits with a colored ramp | New test | +9.90% | +5.07% |
| Changing step lengths | New test | +4.23% | -0.94% |
| 48³, two volumes | -26.46% | -29.49% | -4.11% |
| 48³, volume to color | -15.31% | -23.57% | -9.71% |
| 16³, two volumes | +9.68% | -8.27% | -16.38% |
| 16³, volume to color | +10.98% | -4.94% | -13.94% |

### Where the volume gains came from

The [dispatch pass](../crates/hlslcc/src/metal/dispatch.rs) proves the
texels independent before recommending 8 × 4 × 1 threads per Metal group.
The [shader](../crates/hlslcc/src/metal/ir/texture.rs) also removes a tile
permutation and can predicate a short write by masking its X coordinate.
A separate nine-round experiment on 16³ volumes varied just the launch
shapes, then compared the new write with the previous branch at the same
shape. Both shaders passed the CPU checks before each timed pair.

| 16³ comparison | Two volumes | Volume to color |
| --- | ---: | ---: |
| Rust 8 × 4 × 1 vs C++ 4 × 4 × 4 | -8.29% | -4.94% |
| Both 8 × 4 × 1 | -1.26% | -1.27% |
| Both 4 × 4 × 4 | -1.68% | -1.16% |
| Rust masked write vs Rust branch at 8 × 4 × 1 | -1.20% | -1.24% |

Most of the gain depends on the caller honoring `metal_threads`. The two
equal-shape comparisons isolate the smaller benefit in the generated
Metal. The original `threads` field still gives the logical grid unit.
The full standard suite uses the original launch for C++.

### What the late pass contributes

A separate build bypassed [`Block::optimize`](../crates/hlslcc/src/metal/ir/optimize.rs)
and kept decoding, loop lowering, gradient placement and dispatch planning
unchanged. Restoring the optimizer reproduced the measured Metal hashes.
Each changed pair passed CPU checks and ran nine rounds. Identical shaders
contribute a time ratio of one to the aggregate.

| Workload | Late passes on vs off | Range across rounds |
| --- | ---: | ---: |
| Foveation, array | -53.17% | -53.94% to -53.03% |
| Foveation, single texture | -51.86% | -52.07% to -51.83% |
| 3D distance field | -19.52% | -20.33% to -18.34% |
| 3D slices | -7.06% | -10.83% to -6.97% |

The late passes saved **11.94%** without the outline and **2.39%**
without the outline and foveation. With all other passes enabled, division
refinement saved 46.01% and 40.72% on the two foveation kernels. Lookup
folding saved 12.38% and 5.20% in a separate comparison. These effects
interact and cannot be added.

The [blend guard](../crates/hlslcc/src/metal/ir/blend.rs) can skip normal sampling
when both endpoints are equal. The [march schedule](../crates/hlslcc/src/metal/ir/march.rs)
keeps each quad on the same sampling step and only leaves the inner loop
when a live lane hits or retires. See the [compiler map](../crates/hlslcc/README.md)
and [optimization experiments](RESEARCH.md) for proof conditions.

## GPU measurements

Times are microseconds per dispatch or single-draw render pass.
The range shows the smallest and largest paired delta across the nine
runs. Use the paired deltas to compare backends. The two time columns
are independent medians, which can move differently as GPU speed varies.

| Workload | Unit | Rust µs | C++ µs | Paired delta | Run range |
| --- | --- | ---: | ---: | ---: | ---: |
| Foveation, array | dispatch | 5.178 | 11.004 | -52.94% | -52.95% to -52.81% |
| Foveation, single texture | dispatch | 4.038 | 8.292 | -51.30% | -51.35% to -51.11% |
| Interpolate two volumes | dispatch | 5.428 | 7.696 | -29.49% | -29.63% to -29.32% |
| Interpolate volume to color | dispatch | 4.341 | 5.680 | -23.57% | -23.62% to -23.51% |
| Downsample, R | dispatch | 4.547 | 5.275 | -13.82% | -13.96% to -13.66% |
| Downsample, RG | dispatch | 5.842 | 6.239 | -6.30% | -6.52% to -6.16% |
| Clear texture array | dispatch | 4.004 | 4.004 | 0.00% | -0.04% to +0.06% |
| Gerstner waves | dispatch | 5.163 | 7.194 | -28.26% | -28.37% to -28.19% |
| Unlit color | pass | 7.881 | 7.925 | +0.15% | -0.45% to +1.73% |
| Copy | pass | 8.713 | 9.266 | -0.56% | -3.51% to +0.30% |
| Copy with NaN handling | pass | 8.420 | 8.787 | -0.06% | -1.47% to +1.63% |
| Selection outline | pass | 13.220 | 20.483 | -35.46% | -35.52% to -35.30% |
| Whirlpool | pass | 8.657 | 8.091 | +0.03% | -0.04% to +0.98% |
| 3D distance field | pass | 9.381 | 11.620 | -19.04% | -19.69% to -17.86% |
| 3D slices | pass | 14.088 | 14.980 | -5.94% | -6.09% to -5.89% |

### Sensitivity to the inputs

Each of the 19 controls used nine runs with the same paired probe and CPU
checks. These inputs are excluded from the main averages.

| Input volume | Two volumes vs C++ | Volume to color vs C++ |
| --- | ---: | ---: |
| 16³ | -8.27% | -4.94% |
| 25 × 33 × 23 | -17.02% | -3.59% |
| 32³ | -24.09% | -9.71% |
| 64³ | -0.56% | -23.75% |

| Alternate input | Rust GPU time vs C++ | Run range |
| --- | ---: | ---: |
| Gerstner, alternating crests and troughs | -32.92% | -33.02% to -32.88% |
| Gerstner, 6 records per slice | -36.91% | -37.23% to -36.60% |
| Gerstner, 32 records per slice | -40.17% | -40.33% to -39.84% |
| 3D slices with normal decoding | 0.00% | -0.05% to +0.04% |
| Mixed early hits, later hits and misses | -0.40% | -1.08% to -0.24% |
| Surface on the left half of the third layer | +0.23% | +0.13% to +0.35% |
| Full surface on the last layer | -5.36% | -6.20% to -4.75% |
| Immediate hits | -19.16% | -19.73% to -18.87% |
| All misses | +3.04% | +0.90% to +4.21% |
| Changing step lengths | +4.23% | +3.87% to +4.63% |
| Mixed hits with a colored ramp | +9.90% | +9.01% to +13.05% |

On the original mixed field Rust went from 11.28% more GPU time than C++
to 0.40% less. Rust led in all nine rounds. Treat this as a near tie.
Replacing the neutral color ramp and changing the normal transform put
Rust 9.90% behind C++ and 5.07% behind the previous Rust shader.
The [stepped mip fixture](RESEARCH.md#quad-derivatives-and-ray-marching)
separately checks how Rust handles divergent gradients. C++ differed at
four pixels there. That fixture stays outside the paired workloads.

A separate control ran the same mixed field in 20 rounds. Each round
rotated four pairings, including identical copies of Rust and identical
copies of C++. Swapping the two backends' slots checks for order bias.
The median of the per-round geometric means of the forward and reversed
Rust/C++ ratios was -0.25% (15/20 in Rust's favor).
The two identical-shader medians were -0.23% for Rust and
-0.10% for C++.

As an extra differential check, 128 seeded ray fixtures matched the
previous Rust shader across 171,072 pixels (855,360 color and depth
words). Another 128 volume fixtures checked both launch shapes against
CPU expectations, including 318,308 untouched padding words out of 863,892.
The ray comparison can find regressions but cannot detect a mistake shared
by both versions.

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
  command buffers for the main suite and 14,364 for the controls.
  Each block gives a ratio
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
with Metal API validation and the same bitwise checks. The other 75 FXC
cases also used shader validation. See [Apple's shader validation guide](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage).

On the 1,276 shared successes Rust emitted 3,987,591 bytes of Metal
source versus 6,239,212 for C++, a 36.09% reduction. This counts each
distinct DXBC once. Source length alone says nothing about GPU time.

## CPU translation speed

On the 1,276 common FXC successes the current Rust build translated
**9.19 times as many stages per second** as bundled C++.
Rust saved 1.264 ms per sweep (3.43%) over the previous Rust release.

| Translator | Median per sweep | Range of medians | Stages/s |
| --- | ---: | ---: | ---: |
| Rust cd731d4 | 36.849 ms | 35.673–38.488 ms | 34,628 |
| Rust cd8af92 | 35.585 ms | 34.969–36.689 ms | 35,858 |
| Bundled C++ | 327.050 ms | 322.434–331.451 ms | 3,902 |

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
`d3d12.c` set compiled 48 of 50 SM4 inputs and 161 of 193 SM5 inputs through
Rust. Its 27 selected GPU readbacks all passed.

At `5c13dc8` Rust accepted 2,990 of 3,078 public bytecodes, retaining
every previous success. The public suites passed 220 readbacks on the
M5 Pro. These comprised 80 FXC cases, 62 Proton checks, 35 source
regressions, 39 bytecode checks and four texture atomic cases. The
bytecode suite includes 12 synthetic readbacks alongside the 27 from
`d3d12.c`. Four native GPU tests and 20 [local player
readbacks](README.md#replay-local-player-programs) passed separately.

The vkd3d non-array foveation input produced 7 instead of 11 for the
first C++ output texel and was excluded from that separate timing run.
Both FXC foveation workloads passed. No vkd3d timing enters the FXC table.

Follow the [reproduction commands](README.md#fxc-and-replay). The main
table used nine invocations of `make bench-fxc` on one saved survey.
The alternate table used nine invocations of `make bench-fxc-controls`.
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

| Independent inputs | Total | Rust before Proton | First Proton survey | Bundled C++ |
| --- | ---: | ---: | ---: | ---: |
| SM4.0 and SM4.1 vertex and fragment | 34 | 25 | 32 | 9 |
| SM5.0 vertex, fragment and compute | 581 | 500 | 546 | 94 |
| All eligible | 615 | 525 | 578 | 103 |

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
linked and 48 readbacks using pinned programs passed. These include
all 16 active-pixel masks
in a quad, 1,024 individual MSAA samples and 229,376 pixels across seven
sparse tests with mapped black tiles and unmapped holes. Fourteen additional
synthetic checks exercise mixed depth views, conservative depth outputs,
shared switch labels, split-quad derivatives, packed face inputs and
mip bias. The 37 remaining failures include
unsupported declarations, special inputs and outputs,
vertex UAVs and unsupported buffer layouts.

Separately, the DXVK revision of `dxbc-compiler --spv` emitted SPIR-V for
all 1,290 FXC inputs and all 615 eligible test inputs. Both
`spirv-val --target-env spv1.6` and
`spirv-val --target-env vulkan1.3 --scalar-block-layout` accepted all
1,290 FXC outputs and 613 test outputs. The two failures were scalar
composite extracts in raw and structured buffer feedback tests. This
measures SPIR-V validity only. There was no Vulkan GPU timing comparison.

## Shared memory and split rays

On 23 December 2026 the M5 Pro ran five rounds of `80919d3` and
`220687f`, alternating revision order. Each Rust build ran against the
same C++ worker and bytecode. Each entry below is the median of five
paired time differences relative to C++. The first two rows take the
geometric mean within each round. Negative values favor Rust.

| Workload | Before | After |
| --- | ---: | ---: |
| 14 standard workloads excluding the outline | −18.78% | −18.71% |
| 21 controls | −10.94% | −11.40% |
| Preview3DSDF standard | −18.91% | −17.71% |
| Preview3DSDF Hit | −18.73% | −16.75% |
| Preview3DSDF Mixed | −0.18% | +0.23% |
| Preview3DSDF MixedColor | +8.89% | +0.86% |
| Preview3DSDF MixedColorFull | +10.80% | +1.06% |
| Preview3DSDF Changing | +3.84% | +1.46% |

The [deferred schedule](RESEARCH.md#quad-derivatives-and-ray-marching)
closed most of the gap on mixed colors at a cost on first hits. All ten
timed cases with changed source use the same fragment shader. The
Gerstner and Texture3DLerp outputs were byte-identical across revisions.

The [threadgroup proof](RESEARCH.md#bounds-on-threadgroup-storage)
removed 765 guard expressions from 34 distinct FXC compute inputs,
saving 26,595 source bytes. We also timed the 14 Crest FFT kernels
directly against the old Rust output. For each axis and size from 8
through 512, we repeated the [DFT fixture](src/gpu/fxc.rs) across 8,192
threads per layer and accounted for both axes of the vertical pass's
checkerboard sign. Both builds matched the expected words. The geometric
mean of per-kernel median time ratios across six rounds was 0.99992.
That is effectively a tie.

The FXC replay retained two front-end failures. Metal accepted all
1,290 distinct translated inputs from Rust and 1,276 from C++. Both
linked all 1,253 pairs. The Proton suite passed 96 readback invocations
including validation variants. The [march cases](src/gpu/bytecode/march.rs)
also passed with fast math off and on.

## Independent Metal comparison

On 24 December 2026 the M5 Pro ran Rust `c1502d0` and two paths through
[Khronos SPIRV-Cross](https://github.com/KhronosGroup/SPIRV-Cross/tree/vulkan-sdk-1.4.370.0).
Each path used the same DXBC as the standalone compiler. The first used
[DXVK's pinned dxbc-spirv](#valve-proton-and-vkd3d-proton) with
`dxbc-compiler --spv`. The second used vkd3d 1.19 with
`vkd3d-compiler -x dxbc-tpf -b spirv-binary`. SPIRV-Tools 2026.4 validated
the modules with `spirv-val --target-env spv1.6`. Running `spirv-opt -O`
and validating again left the acceptance counts unchanged.
[Apple's Metal shader converter](https://developer.apple.com/metal/shader-converter/)
uses DXIL as its standard input, so it falls outside this DXBC comparison.

| Backend | FXC inputs / 1,290 | FXC pairs / 1,253 | Proton inputs / 615 |
| --- | ---: | ---: | ---: |
| Rust HLSLcc | 1,290 | 1,253 | 579 |
| dxbc-spirv → SPIRV-Cross | 1,290 | 1,253 | 593 |
| vkd3d → SPIRV-Cross | 1,283 | 1,236 | 587 |
| Bundled C++ HLSLcc | 1,276 | 1,253 | 103 |

The [Metal check](../graphics/check.m) compiles each stage and creates
compute pipelines. The [link check](../graphics/links.m) uses the same
vertex formats, topology and attachments for all four paths. The two
FXC front-end failures produced no DXBC. The C++ Proton number comes
from the [earlier stripped-input survey](#valve-proton-and-vkd3d-proton).
These counts measure compiler acceptance. They cannot establish pixel
correctness or compatibility with a player's bindings.

The SPIRV-Cross runs targeted MSL 2.3 and renamed the entry points to
match the probes. For triangles, `enable_point_size_builtin = false` avoided
exporting a point size. For each narrower fragment input,
`add_msl_shader_input` supplied its vertex width by location **and**
component. This raised dxbc-spirv links from 861 to 1,253. The compute
adapter supplied `gl_WorkGroupSize` as a header definition from the three
fixed `LocalSizeId` constants, after checking none was specialized.
Without that definition the dxbc-spirv path passed 1,256 FXC and 591
Proton inputs. The other path failed to emit SPIR-V for seven vertex
inputs that write a layer, affecting 17 pairs.

At `c1502d0`, Rust and the adapted dxbc-spirv path accepted 572 of the
same inputs. Rust alone accepted seven sparse texture feedback shaders.
The dxbc-spirv path alone accepted 21, including offset gathers, switches
and fragment storage operations. Six of the 21 lack a vertex position
and need a suitable downstream stage or a pipeline without rasterization.
Both paths rejected 15.

### Closing the Proton coverage gap

On 24 December the M5 Pro ran the same 615 inputs again. Rust at
`68241d0` passed **603**, including all 21 previous misses. Matching
by DXBC digest gives the following breakdown against the adapted
dxbc-spirv → SPIRV-Cross path.

| Rust revision | Both accepted | Rust only | SPIRV-Cross only | Both rejected |
| --- | ---: | ---: | ---: | ---: |
| `c1502d0` | 572 | 7 | 21 | 15 |
| `68241d0` | 593 | 10 | 0 | 12 |

Rust also covered all 587 inputs accepted through vkd3d → SPIRV-Cross.
The two reference sets together contained 595 inputs and stayed the same
with `spirv-opt -O`. Rust gained two kernels with 32 buffer views from the
vkd3d set and one sparse gather with programmable offsets outside both
sets. The 12 remaining failures involve double precision (5), buffer or
sparse feedback (5), conservative rasterization (1) and cull distance (1).

Run `make test-proton` in the compiler directory. Metal accepted 33/34 SM4
and 570/581 SM5 stages, compiling 582 distinct programs and linking all
five selected pairs. The [GPU tests](src/gpu/bytecode/proton.rs)
executed all 21 targeted shaders, covering ordered writes, early depth,
atomics, packed inputs, nested switches, offset gathers, sample positions
and view sizes. Six vertex stages ran with rasterization disabled. The
tests checked their outputs or side effects where present. The full suite
passed 151 readbacks and 22 repeats with API validation alone. Buffer
tests use valid views and check null queries separately. They do not
establish behavior for undefined resource aliasing.

The [binding contract](../crates/hlslcc/README.md#pipeline-contract)
describes the source sample pattern, argument buffers and vertex capture.
Rust used MSL 3.1 for texture atomics and 2.3 otherwise. The reference
paths used 2.3 throughout. The separate `make test-bytecode` run on
vkd3d 1.19 passed 49/50 SM4 and 173/193 SM5 inputs.

Across 3,078 archived DXBC inputs, Rust translated 3,018, up from 2,991
at `c4fc586`. All previous successes retained their reflection. The only
source differences in those programs were null guards on texture queries
in 73 standalone shaders.

### GPU time across the library

The [standard suite](src/gpu/fxc.rs) ran five times per comparison at `c1502d0`.
Each round takes the geometric mean of the paired Rust-to-reference
time ratios with equal weight per workload. The table shows the median
of those five means. All columns exclude the selection outline.

| Rust GPU time relative to | 14 workloads | 12 without foveation | 4 ray, volume and wave workloads |
| --- | ---: | ---: | ---: |
| Bundled C++ HLSLcc | −19.34% | −11.24% | −24.66% |
| dxbc-spirv → SPIRV-Cross | −19.14% | −11.30% | −23.75% |
| dxbc-spirv → SPIRV-Cross with `-O` | −19.20% | −11.44% | −23.69% |
| vkd3d → SPIRV-Cross | −22.08% | −13.48% | −29.53% |
| vkd3d → SPIRV-Cross with `-O` | −20.90% | −13.67% | −30.97% |
| Rust versus itself | −0.07% | −0.08% | +0.10% |

The 14-workload C++ comparison ranged from −20.23% to −18.73%.
Rust versus itself ranged from −0.31% to +0.73%. The two 48³ volume
kernels used about 29% and 24% less GPU time than either independent
path. Several simple draws were within the measurement noise.

The probes checked the expected outputs before timing. Each backend
used its own bindings. Rust used its recommended physical threadgroups
for independent texels. The other paths used the original DXBC group
sizes. For Gerstner, vkd3d exposes the wave records as texel buffers.
SPIRV-Cross used `--msl-texture-buffer-native`, with the same input words
uploaded as R32Uint texels. These are offscreen Metal pipelines. The
timings do not measure games running through DXVK or vkd3d.

## Mixed-color rays

All rows below use **one** FXC fragment, `Preview3DSDF-L28`, with its
matching vertex stage at 256 × 256. The table shows median fragment
time relative to C++ in five rounds on 24 December. Negative means
less GPU time. Both independent paths use SPIRV-Cross. The last two
columns include `spirv-opt -O`.

| Input | Rust `8c3a147` | Rust `c1502d0` | dxbc-spirv | vkd3d | dxbc-spirv -O | vkd3d -O |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| MixedColor | +0.72% | +0.32% | +3.96% | +2.97% | +4.51% | +2.76% |
| MixedColorFull | +0.92% | +0.36% | +4.29% | +3.14% | +4.02% | +3.04% |
| SteppedColor | −4.32% | −5.97% | +2.21% | +1.65% | +2.03% | +1.71% |
| Mixed | +0.08% | +0.30% | +4.53% | +3.08% | +4.30% | +3.16% |
| MixedZ | +0.13% | +0.09% | +4.17% | +2.58% | +3.71% | +2.40% |
| Changing | +1.43% | +1.58% | +6.83% | +5.61% | +6.44% | +5.95% |
| Standard | −17.37% | −16.63% | −0.32% | +0.30% | −0.32% | +0.29% |
| Immediate hit | −17.37% | −16.42% | −0.18% | +0.42% | −0.21% | +0.48% |
| Miss | +0.34% | +0.94% | +5.03% | +3.54% | +5.87% | +3.94% |
| Long | +0.01% | +0.23% | +1.14% | +0.67% | +1.28% | +0.73% |
| Far | −4.35% | −4.76% | +1.78% | +1.74% | +2.15% | +1.80% |

Rust is close to C++ on both mixed-color controls. The split-color
case improved, with small costs on first hits and misses. Changing step
lengths still favor C++. With fast math enabled, Rust's mixed-color
deltas were −0.29% and −0.25%. Treat differences this small as ties.

Five more rounds directly paired the two Rust revisions. The newer
compiler used 2.00% less fragment time on SteppedColor. MixedColor
and MixedColorFull were effectively unchanged at −0.09% and −0.20%.
Standard, immediate hit and miss cost 0.64%, 0.72% and 1.36% more.
The [new schedule](RESEARCH.md#quad-derivatives-and-ray-marching)
helps rays that finish on different steps more than coherent rays.

An offscreen probe used Metal timestamps at the start and end of each
fragment stage. Each command buffer alternated 16 groups of four
passes in ABBA/BAAB order. After six warm-up blocks it took the median
of each block's 16 paired geometric time ratios, then the median of
42 blocks. The largest deviation in 65 C++ versus itself runs was under
0.36%. Other GPU work was present. Stage measurements and the ordinary
whole-command benchmarks have different sources of noise.

The five standard `make bench-fxc-controls` runs gave medians of +0.27%
and +0.26% on the two mixed-color cases. Individual runs ranged from
−0.56% to +12.24% and from −6.66% to +0.63% respectively. The 21 controls
together used 11.53% less GPU time than C++ at the median.

Across 3,078 archived inputs only this fragment changed emission.
All translation decisions and reflection matched. On another 1,024
generated fields, Rust before and after the change agreed bit for bit
on 2,737,152 pixels of RGBA and depth across both math modes. The first
128 fields also agreed with Metal validation on. This differential
check supplements the [CPU expectations](src/gpu/preview.rs) and
[split-quad regressions](src/gpu/bytecode/march.rs).

## Local Unity players

The [read-only survey](README.md#survey-a-local-unity-player) scans loose
serialized files and UnityFS bundles. No game code or assets are needed
for the public regression tests.

### Sons of the Forest

The Windows build of **Sons of the Forest** (build 20228174, Unity
2022.2.16f1) contained 14,146 DXBC records across the player and its
bundles. Of 5,318 distinct inputs, 48 were geometry or tessellation
stages. Four empty compute entries contained no bytecode. Among the
remaining 5,270 vertex, fragment and compute inputs, only two were
already in the public test set. Here are the 23 December results at
`220687f`.

| Windows input | Distinct | Rust translated | Rejected |
| --- | ---: | ---: | ---: |
| Vertex | 961 | 909 | 52 |
| Fragment | 3,585 | 3,477 | 108 |
| Compute | 724 | 690 | 34 |
| Total | 5,270 | 5,076 | 194 |

Translation rose from 4,482 through 4,917 and 5,053 to 5,076 (96.3%).
Metal compiled all 4,749 distinct generated sources. Of 4,064 DXBC
pairs matched by Unity pass, keywords and hardware tier, 3,846 translated
in both stages. All 3,812 distinct resulting Metal pairs linked.
Compared with `80919d3`, 64 compute outputs changed. All binding metadata
and rejections matched.

Each rejection below counts the first diagnostic for a distinct input.

| First diagnostic | Vertex | Fragment | Compute |
| --- | ---: | ---: | ---: |
| Centroid position | 0 | 68 | 0 |
| Undefined temporary component | 37 | 8 | 0 |
| Gradient depends on a branch-local read or unproven value | 0 | 26 | 0 |
| Varying loop with synchronization or potentially divergent barrier | 0 | 0 | 28 |
| Missing position or incomplete outputs | 15 | 0 | 0 |
| Forced early depth and stencil tests | 0 | 6 | 0 |
| Typed UAV flags, indirect temporaries or exhausted counter slots | 0 | 0 | 6 |

[Direct3D's centroid position](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-semantics)
can shift under multisampling.
[Metal's fragment input rules](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=148)
restrict the built-in position to pixel-center sampling. An isolated
translation experiment assumed pixel centers and got past all 68 cases.
Every one read the position. The ordinary compiler has no guarantee of
single-sample rendering, so those cases remain outside the success count.

On 24 December the [Proton changes](#closing-the-proton-coverage-gap)
raised translation to 5,097/5,270. The gains were 14 vertex stages without a
raster position, six fragments and one compute shader. Metal compiled all
4,770 distinct sources and linked 3,818/3,818 distinct render pipelines.
Vertex capture stages are checked separately and excluded from render pairs.

### Big Ambitions

The macOS build of **Big Ambitions** (Unity 2022.3.62f2) provided 25,240
Metal records with 7,877 distinct payloads and no DXBC. It is useful for
studying which features ship in a Mac player. It contributes no translator
inputs. Neither survey tests game rendering, frame rate or C++ parity.

### Fountain of Youth

On 24 December the [Proton changes](#closing-the-proton-coverage-gap)
preserved all 29,004 standalone translations and 31,734 render links.
A fresh `unity-mac build --backend rust` translated 28,943 selected jobs
without cache hits. All 13 asset files matched the existing 27436499 pack
byte for byte. The pack matched the installed port. Metal checked 25,545
packed programs and linked all 27,035 requested render pipelines.

#### Rust-only conversion on 23 December

The Windows 27436499 build produced 52,083 shader placements in 13 assets.
With `unity-mac build --backend rust` all 28,943 selected jobs translated
from an empty cache with no C++ worker installed beside the CLI. A second
build reused every job and produced an identical manifest.

| Selected jobs | Previously Rust | Previously C++ | Now Rust |
| --- | ---: | ---: | ---: |
| Vertex | 3,731 | 395 | 4,126 |
| Fragment | 24,364 | 329 | 24,693 |
| Compute | 76 | 48 | 124 |
| Total | 28,171 | 772 | 28,943 |

Compared with the hybrid at `ffea66b`, all 28,171 existing Rust results
kept identical Metal source and reflection. The 772 replacements preserved
the graphics, buffer and counter slots. Two compute kernels moved writable
textures to slot zero. Their packed bindings agreed with their source.
Both backends produced the expected output at 0, 1, 77 and 1,031 elements
per kernel with Metal shader validation enabled and disabled.

The separate signed app built with `unity-port convert --shader-backend rust`
matched the independent pack. Metal compiled all 25,545 distinct programs
and linked all 27,035 requested render pipelines on the M5 Pro. The same
three `Particles/Standard Surface` fragment variants still lacked a source
vertex partner. All 23 packed graphics readbacks passed, as did the game
and engine compute checks. These tests run offscreen.

The standalone survey counts distinct DXBC inputs before Unity selects
and adapts passes. Rust translated all 29,004 vertex, fragment and compute
inputs (4,136, 24,707 and 161 respectively). Metal compiled 25,470 distinct
outputs and linked 31,734 distinct pairs. The last vertex shader's
[write-only prepass](../crates/hlslcc/README.md#buffer-lengths-and-vertex-writes)
passed seven buffer and pixel checks with shader validation both on and
off. One separate geometry shader falls outside those three stages.
The [Unity pass selector](../crates/unity/src/passes.rs) verifies an
equivalent vertex-layer pass for that case.

#### Earlier hybrid baseline on 23 December

The 23 December standalone survey translated 29,003 of 29,004 inputs.
At that point one vertex UAV was unsupported. Metal compiled all 25,469
distinct outputs and linked all 31,733 distinct translated pairs.
Compared with `80919d3`, the new bounds pass changed 34 compute shaders.
Neither player survey changed any graphics output. The 98 changed
compute inputs across the two games had distinct bytecode hashes and
none matched a saved FXC input. They can still share HLSL source.

The hybrid pack selected a subset of the player programs and applied
Unity bindings. On 23 December the cold and warm builds matched. Metal
verified all 25,544 distinct programs and 27,035 requested pipelines.
The new pack passed the compute and readback checks offscreen.

#### Installed build on 18 December

The converter selected 28,943 distinct jobs for 52,083 placements in
Windows build 27436499. Rust could translate all selected inputs with
its standalone binding contract. The hybrid build used Rust for 3,731
vertex, 24,364 fragment and 76 compute jobs (28,171 total, 97.3%).
Unity does not supply the buffer lengths the standalone compiler needs,
so C++ still handled 772 jobs using device buffers.

The signed hybrid compiled 25,544 distinct Metal programs and linked all
27,035 requested render pipelines on the M5 Pro. Both backends left the
same three `Particles/Standard Surface` fragment variants unpaired. The
installed hybrid passed 126 game and 36 engine compute pipeline checks,
three GPU Instancer dispatches and the Crest displacement and FFT tests.

#### Title-screen depth regression

The chest received an earlier magenta draw on both backends. Under
Metal fast math, the old Rust vertex transform rounded depth differently
from Unity's built-in shader. The wood pass left 2,958 magenta pixels
in a replay of the two draws. Using `fma` for Unity vertex `mad` removed
all of them. The [synthetic regression](src/gpu/bytecode.rs) checks the
depth attachment with fast math both on and off.

In a separate offscreen comparison we varied the object and camera
transforms, draw offsets and wind inputs over 128 draws per vertex shader.
With fast math enabled and shader instrumentation off, the old hybrid
disagreed with C++ on depth in 103 wood draws and 115 vegetation draws.
The corrected hybrid matched all 256. Instrumentation hid the difference
on the old wood shader. The [packed regression](src/gpu/player.rs)
therefore checks both variants with and without shader instrumentation.

Each build ran twice at 1152 × 720 with instancing enabled. We captured
36 consecutive title frames per run. Palm columns give the mean absolute
change per RGB channel between consecutive frames in the same regions
on a 0–255 scale. Lower values mean less change, including natural wind.

| Build | Magenta chest pixels per frame | Left palms, two runs | Right palms, two runs |
| --- | ---: | ---: | ---: |
| C++ | 0 | 0.49, 0.51 | 0.61, 0.73 |
| Hybrid before the fix | 1,601–1,607 | 2.45, 2.46 | 2.27, 2.45 |
| Hybrid with fused vertex MAD | 0 | 0.49, 0.49 | 0.57, 0.59 |

These are local observations of the title scene. Each diagnostic player
quit there without starting a game or loading a save. The measurements
do not establish gameplay performance or parity in other scenes.

#### Black dots in the title scene

On 27 December, temporary copies of build 27436499 ran the menu at
3456 × 2168 on the M5 Pro. In `Islander/Vegetation V2`, a leaf on the
spotlight's projection plane yielded a zero shadow divisor. In each of 63
affected frames out of 112, the first invalid pixel we traced had an
infinite projected coordinate and a NaN in the shadow filter. A diagnostic
substitution for that zero divisor alone eliminated all invalid pixels in
150 frames with Unity's NaN check off. The compiler leaves division alone.

Unity's check combines three comparisons against zero. Under Metal fast
math both original backends let NaNs through. Depth of field spread a
single bad pixel into a patch typically 29 × 29 pixels across. Turning off
depth of field reduced the patches to 2 × 2 or 3 × 3. Rust now checks
the magnitude bits for this comparison pattern. Only four of 28,943
programs changed, all in post-processing. Reflection stayed identical.

We counted frames with nonfinite RGB values across the opaque camera
target. In a 650 × 910 region around the palms, we counted connected
patches of more than 300 dark pixels in the final image.

| Menu run with depth of field | Frames | Frames with invalid colors | Dark patches |
| --- | ---: | ---: | ---: |
| C++ | 100 | 54 | 37 |
| Rust before | 76 | 39 | 35 |
| Rust fixed | 100 | 47 | 0 |
| Same run, NaN check off | 100 | 46 | 34 |
| Same run, check restored | 100 | 44 | 0 |

Wind changed between runs. The menu camera used a direct final blit,
so selecting MetalFX still gave 1× rendering. The [GPU regression](src/gpu/bytecode.rs)
in `make test-proton` checks the mask with fast math on and off without
requiring game assets.

#### Island fragment performance

On 22 December 2026, [`make bench-islands`](README.md) translated four fragment
programs from build 27436499 with C++ and Rust. Each ran on a 320 × 320
target on the M5 Pro with synthetic textures and Metal fast math.
Every RGBA32F word matched C++ with shader validation on and off.

The table gives Rust GPU time relative to C++. Negative values favor Rust.
Each cell is the median of five runs. Each run takes the median of 21
ABBA/BAAB blocks, using the geometric mean of the two ratios per block.

| Input | Before layer reuse (`34e32a4`) | With layer reuse (`d0cf8d0`) |
| --- | ---: | ---: |
| Uniform terrain | −6.45% | −22.81% |
| Terrain patches | −8.96% | −20.37% |
| Alternating terrain | −10.26% | −14.62% |
| Cubemap blur | +0.01% | +0.32% |
| Ambient occlusion, opaque | −0.01% | −0.04% |
| Ambient occlusion, horizon | −0.04% | +0.03% |
| Grass mask 25% | +0.34% | −0.10% |
| Grass mask 50% | −0.84% | −0.15% |
| Grass mask 100% | +0.83% | −1.28% |
| Geometric mean of nine cases | −2.91% | −7.04% |

Only the Rust terrain source changed. All 315 paired terrain blocks
favored Rust after the change. The geometric mean for the other six cases
was within 0.3% of C++. The nine cases weight each input equally, so the
mean cannot predict frame rate. These inputs also informed the choice
of [reuse distance](RESEARCH.md#repeated-texture-array-reads).

Comparing the two packed hybrid builds at all 52,083 placements found
changes in 70 distinct fragment programs at 112 placements, all used by
MegaSplat terrain. No vertex or compute programs changed. In a separate
local check, 58 of those fragment programs wrote one color attachment
and 12 wrote four. Across six synthetic input and validation settings,
all 92,479,488 output words matched the preceding Rust version exactly.
This second comparison checks for changes relative to Rust. The table
above uses C++ as its reference.

We then added a tenth case, `Terrain Distinct`. Both control channels
select different layers at every corner of a cell, including wrapped
edges. The alternating case can reuse samples at some pixels. Five more
runs with the same compiler preserved the original nine fixture hashes.
Rust used 13.93% less time than C++ on the new case (range 13.63–13.96%
less). The original nine averaged 6.85% less time in those runs and all
ten averaged 7.58% less, using the same geometric mean as above.

To isolate the cost of the new branch, a separate local test compared
the 70 changed programs with their previous Rust versions. It restricted
the UVs to the interior of a control map with distinct neighbors.
A diagnostic shader confirmed zero matches in 7,168,000 pixels.
All 43,417,600 output words agreed. In one timing run, 61 programs got
faster and nine got slower. After repeating those nine with three more
seeds, four still showed median slowdowns of 0.6–1.0%. The optimization
can cost time even when C++ is slower on the benchmark shader.

#### Profiling and replaying island shaders

On 25 December 2026 the [replay tools](PROFILING.md) at `4e8ec09` profiled
an archived 1920 × 1080 capture from the C++ Island of Hope viewer.
Xcode reported 6,752 draws and 128 dispatches. All 139 packed graphics
functions resolved to Unity shader names. Four matched frozen programs
by full Metal source hash, selecting nine cases in descending order of
sampled cost. The two ambient occlusion cases stayed out of this selection.

| Captured function | Sampled cost | Replay cases |
| --- | ---: | ---: |
| Instanced grass shadow vertex | 10.76% | 1 |
| Grass fragment | 9.68% | 3 |
| Terrain fragment | 8.97% | 4 |
| Cube blur fragment | 1.05% | 1 |
| Total | 30.46% | 9 |

We ran the full eleven cases five times on the M5 Pro using synthetic
inputs. All ten original fragment fixture hashes were unchanged. The new
vertex workload draws 1,024 instances with indexed indirect arguments,
a shuffled visibility list and nonzero base instance. A CPU check identifies
the instance covering each pixel. Every case matched C++ bit for bit
across all RGBA32F channels with shader validation on and off.

| Input | Rust GPU time vs C++ | Five-run range |
| --- | ---: | ---: |
| Terrain uniform | −49.39% | −49.45% to −49.29% |
| Terrain patches | −42.34% | −42.45% to −42.22% |
| Terrain alternating | −23.49% | −23.65% to −23.44% |
| Terrain distinct | −23.25% | −23.38% to −23.12% |
| Instanced grass shadows | −0.01% | −0.05% to 0.00% |
| Grass mask 25% | +0.12% | −0.05% to +0.31% |
| Grass mask 50% | +0.37% | +0.04% to +0.74% |
| Grass mask 100% | −0.71% | −2.81% to +0.02% |
| Cube blur | −0.03% | −0.04% to +0.04% |
| Ambient occlusion opaque | 0.00% | −0.21% to +0.28% |
| Ambient occlusion horizon | +0.05% | −0.27% to +0.30% |

Each cell in the middle column takes the median of five paired run
ratios. Their equally weighted geometric mean gives **14.83% less GPU
time** for Rust. All 420 terrain blocks favored Rust. In a separate
unchanged Rust control, every case was within 0.34% of parity.
Four terrain inputs contribute to the mean. These timings measure the
existing compiler on isolated passes and cannot predict gameplay FPS.

A separate run captured and verified both sides of all eleven cases.
One of the 22 profiles required a fresh collection after Xcode flagged
inconsistent GPU state. The terrain fragment had 1,831 instructions and
zero spilled bytes for Rust versus 1,535 instructions and 96 spilled bytes
for C++. Both used 126 temporary registers. The counts alone cannot
establish which change caused the timing difference.

#### Instanced vegetation

On 27 December 2026 we tested the linked grass programs emitted by `3ede3b8`
on the M5 Pro. The [vertex pass](../crates/hlslcc/src/metal/ir/branch.rs)
moves expensive trigonometry into a uniform branch only when the results
stay in that arm.
The [transform pass](../crates/hlslcc/src/metal/ir/transform.rs) checks for
three unit columns in a uniform matrix. With [finite fast math](https://developer.apple.com/documentation/metal/mtlmathmode/fast)
this can skip nine dot products, preserving zero signs and translation terms.
Other matrices and safe math keep the original dot products. Both passes
match instructions and operands, independent of the game or asset name.

The color comparison also includes the earlier [zero-weight blend](../crates/hlslcc/src/metal/ir/specialize.rs)
and [cutout scheduling](../crates/hlslcc/src/metal/ir/schedule.rs) changes.
The fragment shader can skip an unused sample or stop shading when a whole
SIMD group has no coverage. Partially covered groups still run their
helper lanes for derivatives.

The private replay used the captured five-card mesh, 1,024 instance
transforms per cluster and block-compressed game textures. The shadow
pass wrote `Depth32Float_Stencil8`. The color pass also wrote `RGBA16Float`.
Three clusters used a fitted orthographic camera at 320 × 320. We
reconstructed the visible lists and some uniforms. One material used
synthetic wind. The other used a zero-wind parameter block sampled from
the capture. The two materials differ in more than wind speed. Offscreen
timings do not predict frame rate.

| Pass | Material | Rust GPU time vs C++ | 95% interval | Paired wins | C++ vs itself |
| --- | --- | ---: | ---: | ---: | ---: |
| Shadow | Wind on | −0.51% | −0.59% to −0.47% | 36/36 | 0.00% |
| Shadow | Wind off | −2.00% | −2.07% to −1.95% | 36/36 | +0.02% |
| Color | Wind on | −7.82% | −7.93% to −7.70% | 30/30 | +0.02% |
| Color | Wind off | −9.40% | −9.51% to −9.22% | 30/30 | +0.05% |

Each comparison used 21 alternating ABBA/BAAB blocks with eight shadow
or sixteen color draws per sample. We shuffled cases, reversed the two
pipelines every other round and took the geometric mean of the three
cluster medians. Intervals use 5,000 bootstrap samples of whole rounds.
The shadow changes alone saved 0.38% and 1.82% over Rust at `466d717`.
Rotated, sheared and depth-scaled shadow transforms gave −0.26%, −0.09%
and −0.14% against C++ respectively. Some individual clusters were slower.

After freezing the optimizer, we checked six more disjoint clusters at
two target sizes. Over six rounds with alternating pipeline order, Rust won
134 of 144 additional shadow comparisons.

| Shadow target | Wind on | Wind off | C++ vs itself, on / off |
| --- | ---: | ---: | ---: |
| 192 × 192 | −0.76% | −2.20% | −0.01% / +0.02% |
| 512 × 512 | −0.38% | −2.46% | −0.02% / +0.02% |

At 512 × 512 with wind on, two clusters cost 0.04% and 0.26% more than C++.

All timed pairs returned identical depth bytes and, where present,
identical color bytes. All nine clusters also matched in every shadow test
under Metal shader validation. With that instrumentation the C++ color
vertex shader regrouped a three-term sum, changing
4, 41 and 21 depth pixels out of 102,400 with wind on. Coverage and color
were unchanged. Preserving the DXBC addition order in a diagnostic C++ copy
restored exact agreement. That copy never entered the timing runs.

The [version 4 replays](PROFILING.md) at `aa8e6c6` use synthetic data so
the benchmark can run without the private capture. Separate Xcode profiles
of all three linked shadow cases showed 420 static vertex instructions
and 53 temporary registers for Rust versus 379 and 55 for C++. Neither
spilled. The static counts include both paths of the transform check.

We kept the two new controls out of the historical comparison. Across
five repeats of the original 20 draws, Rust used 13.61% less GPU time
than C++ on the 13 vegetation cases. The four linked color cases saved
19.39%. The three shadow cases saved 0.27% together, with the dense grid
effectively tied at +0.01%. Each figure is the geometric mean of the case
medians. The Mac slept during this series. We kept every sample, including
the slower wake periods. The three-case shadow result ranged from −0.50%
to +0.14% across runs. All 20 image hashes matched the frozen outputs.

## Binary32 rounding

The [Metal emitter](../crates/hlslcc/src/metal/declarations.rs) computes
`q = x*r`, then `fma(fma(-q,d,x),r,q)` with a correctly rounded
reciprocal `r` in safe math mode.
This is a [Markstein correction](https://perso.ens-lyon.fr/jean-michel.muller/ASAP2010-a.pdf#page=4).
The argument below assumes round-to-nearest, ties-to-even and correctly
rounded operations. [Metal §§8.2 and 8.4](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=368)
also allow devices with round-toward-zero behavior. Recheck on each target.

### Reciprocal for a guarded blend

The loop and compute paths use `1/d`. In a guarded blend the divisor is
uniform, but the weight may only be evaluated once. With fast math off,
the blend tries `s = fast::divide(1,d)` and `e = fma(-s,d,1)`. It uses
`r = fma(e,s,s)` only if **every** component satisfies `|e| < 2⁻²⁴` and
the range checks below pass. Otherwise it uses native division. With fast
math on it always uses native division to preserve the original rounding.

Here is why the strict inequality works. In the accepted range, a product
of two binary32 values this close to one has spacing no finer than 2⁻⁴⁷.
The residual fits exactly in binary32. Before the final rounding,
`s + e*s = (1 − e²)/d`, so its relative error is below 2⁻⁴⁸.

Scale the magnitude of the divisor to `B/N` with `N = 2²³` and
`N ≤ B < 2N`. In units of `1/(2N)`, the reciprocal is `2N²/B`. Its
distance to a half-integer is at least `1/(2B)` because an odd multiple
of `B` cannot equal `4N²`. That is a relative distance of at least
`1/(4N²) = 2⁻⁴⁸`. The correction cannot cross a rounding midpoint.

Equality would fail for the float just below 2 with seed 0.5. The
correction lands on a tie and rounds down. The exact reciprocal rounds
up. The [release test](../crates/hlslcc/src/tests.rs)
`corrected_reciprocals_require_a_strict_residual_bound` checks all
8,388,608 divisor significands and the adjacent seeds.

### Quotient correction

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
