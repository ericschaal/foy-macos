# Rust and C++ HLSLcc on Apple M5 Pro

Measured on 17 December 2026 using macOS 27.2.1, the macOS 26.5 SDK,
Apple Clang 21 and Rust 1.100.1. Both standalone backends received the
same verified DXBC bytes. The shipping Unity conversion path still uses
the bundled C++ worker.

**Rust used 14.31% less GPU time than C++ across 14 workloads without the
selection outline.** The previous Rust compiler used 1.58% more. All nine
runs favored the new compiler, with savings from 14.26% to 14.39%. Each
workload has equal weight in the geometric mean of paired time ratios.

The four ray marching, volume interpolation and wave workloads moved from
4.76% more time to **16.69% less time**. Dropping both foveation kernels
as well as the outline still left a 5.79% advantage across 12 workloads.
Compute accounted for most of the difference. Eight dispatches used 23.53%
less time and six draws without the outline used 0.26% less. Including
the outline gives a 15.91% saving overall. Eight workloads were within
2% of C++. [Other inputs](#sensitivity-to-the-inputs) sometimes favored C++.

## What changed

Both comparisons against C++ used the same DXBC, native probe, C++ output,
resources and CPU expectations. The fixture digests matched after replacing
only the six changed Rust stages and their source hashes. A separate set
of nine runs paired the new Rust output directly with the old Rust output.
All three comparisons used the same batch sizes and CPU checks.

| Workload | Prior Rust vs C++ | New Rust vs C++ | New vs prior Rust, paired directly |
| --- | ---: | ---: | ---: |
| Interpolate two volumes | +4.03% | -25.50% | -28.52% |
| Interpolate volume to color | +5.14% | -14.72% | -19.09% |
| Gerstner waves | +2.93% | -21.90% | -24.19% |
| 3D distance field | +6.98% | -2.93% | -9.19% |
| Foveation, array | +0.57% | -52.72% | -52.70% |
| Foveation, single texture | +1.52% | -50.16% | -50.73% |

* [Volume interpolation](../crates/hlslcc/src/metal/declarations.rs)
  rearranges independent 4 × 4 × 4 groups into 16 × 4 slabs for adjacent
  reads. Swapping two bits between X and Z pairs up coordinates. If the
  partner lies outside the grid, the original thread stays in place. The
  compiler keeps the alpha correction for out-of-bounds loads.
* [Gerstner waves](../crates/hlslcc/src/metal.rs) use a combined `sincos`
  for matching components, share a bounds-checked
  [record read](../crates/hlslcc/src/metal/memory.rs) across fields and
  test the loop counter directly at the top of the loop.
* [Ray marching](../crates/hlslcc/src/metal/loops.rs) handles the first
  step separately. Later iterations finish at the existing exit test,
  saving a quad vote. Each pixel retains its own exit result while its
  neighbors continue sampling with valid derivatives. The fragment
  source grew from 8,199 to 13,500 bytes.
* [Foveation](../crates/hlslcc/src/metal/lookup.rs) replaces a chain of
  integer masks with selects when a clamped index provably chooses from
  a small table of constants. The tests include arbitrary rate words,
  fractional ratios, ring boundaries and zero scale.
* [Division](#binary32-rounding) reuses a reciprocal with a rounding
  correction in bounded integer ratios and selected fragment loops.

## GPU measurements

Both backends matched the CPU expectations on all 15 timing fixtures
in all nine runs. Times are microseconds per dispatch or single-draw
render pass. **Negative deltas favor Rust.** The range shows the smallest
and largest paired delta across the nine runs. Use the paired deltas to
compare backends. The two time columns are independent medians, which
can move differently as GPU speed varies.

| Workload | Unit | Rust µs | C++ µs | Paired delta | Run range |
| --- | --- | ---: | ---: | ---: | ---: |
| Foveation, array | dispatch | 5.202 | 11.006 | -52.72% | -52.75% to -52.63% |
| Foveation, single texture | dispatch | 4.134 | 8.293 | -50.16% | -50.55% to -49.97% |
| Interpolate two volumes | dispatch | 5.741 | 7.700 | -25.50% | -25.81% to -25.42% |
| Interpolate volume to color | dispatch | 4.845 | 5.681 | -14.72% | -15.02% to -14.67% |
| Downsample, R | dispatch | 5.276 | 5.276 | +0.00% | -0.07% to +0.08% |
| Downsample, RG | dispatch | 6.250 | 6.245 | +0.04% | -0.02% to +0.19% |
| Clear texture array | dispatch | 4.003 | 4.004 | -0.02% | -0.04% to +0.01% |
| Gerstner waves | dispatch | 5.586 | 7.148 | -21.90% | -21.95% to -21.87% |
| Unlit color | pass | 8.321 | 8.129 | -0.02% | -0.61% to +0.30% |
| Copy | pass | 7.844 | 7.827 | +0.03% | -0.86% to +0.55% |
| Copy with NaN handling | pass | 9.023 | 8.989 | -0.06% | -0.13% to +0.55% |
| Selection outline | pass | 13.212 | 20.463 | -35.44% | -35.51% to -35.38% |
| Whirlpool | pass | 7.890 | 7.921 | +0.04% | -0.48% to +0.17% |
| 3D distance field | pass | 10.594 | 10.922 | -2.93% | -3.16% to -2.77% |
| 3D slices | pass | 15.199 | 14.983 | +1.43% | +1.36% to +1.52% |

### Sensitivity to the inputs

Three extra runs per input used the same paired probe and CPU checks.
These results are separate from the main averages. Changing just the
volume dimensions changed the winner, particularly at small sizes.

| Input volume | Two volumes vs C++ | Volume to color vs C++ |
| --- | ---: | ---: |
| 16³ | +15.24% | +13.09% |
| 25 × 33 × 23 | -5.14% | +4.10% |
| 32³ | -15.41% | +1.99% |
| 64³ | +1.74% | -20.99% |

Alternating crests and troughs in the 128 × 128 × 3 Gerstner dispatch used
28.23% less time. The distance-field shader used 3.06% less time when
every ray hit immediately. It took **11.82% more** with a mix of immediate
hits, later hits and misses. A surface on the left half of the third layer
cost 2.91% more, and a full surface on the last layer cost 1.67% more.
All-miss fields were noisy, ranging from parity to 12.36% more time with
a median of 11.75% more.

### Why the outline matters

The selection shader returns early for a zero object ID. Rust can evaluate
the texture reads across a four-pixel quad and preserve the early result
for background pixels. To isolate the effect of this branch, a separate
test changed only the object IDs in the 512 × 512 input. Both backends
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
with Metal API validation and the same bitwise checks. The other 55 FXC
cases also used shader validation. See [Apple's shader validation guide](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage).

On the 1,276 shared successes the Rust backend emitted 4,000,063 bytes of
Metal source versus 6,239,212 for C++, a 35.89% reduction. This counts
each distinct DXBC once. Source length alone says nothing about GPU time.

## CPU translation speed

On the 1,276 common FXC successes, Rust translated **8.29 times as many
stages per second** as the bundled C++ library in memory. An ordered
table for common expressions avoids hashing full operand vectors. Writing
operands directly into the destination string and allocating space for
the known number of operands reduced temporary allocations. Together
these changes reduced Rust translation time by 34.15% with unchanged
Metal source, bindings and stage metadata.

| Translator | Median per sweep | Range of medians | Stages/s |
| --- | ---: | ---: | ---: |
| Rust before CPU changes | 57.898 ms | 57.011–58.762 ms | 22,039 |
| Rust after CPU changes | 38.128 ms | 37.930–38.448 ms | 33,466 |
| Bundled C++ | 315.925 ms | 313.937–321.120 ms | 4,039 |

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
| vkd3d 1.19 base | 1,151 | 118 | 659 | 638 | 434 | 486 | 269 |
| vkd3d 1.19 with variants | 2,617 | 332 | 1,107 | 1,073 | 633 | 1,090 | 480 |

The independent vkd3d `d3d12.c` bytecode set compiled 41 of 50 SM4 inputs
and 146 of 193 SM5 inputs through Rust. All 27 selected GPU readbacks
passed, along with the 26 source regression cases. These counts show why
the FXC result cannot be generalized to all DXBC.

The vkd3d non-array foveation input produced 7 instead of 11 for the
first C++ output texel and was excluded from that separate timing run.
Both FXC foveation workloads passed. No vkd3d timing enters the FXC table.

See the [reproduction commands](README.md#fxc-and-replay). The timing
table used nine invocations of `make bench-fxc` on the same saved survey.
After the Proton changes, a replay verified identical Metal, bytecode,
fixture and probe hashes for all timed workloads. An extra run measured
14.25% less time without the outline. It is separate from the nine above.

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
| SM4.0 and SM4.1 vertex and fragment | 34 | 25 | 27 | 9 |
| SM5.0 vertex, fragment and compute | 581 | 500 | 523 | 94 |
| All eligible | 615 | 525 | 550 | 103 |

Rust retained every previous success and compiled all 103 C++ successes.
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
linked and 16 readbacks passed. They include all 16 active-pixel masks
in a quad, 1,024 individual MSAA samples and 229,376 pixels across seven
sparse tests with mapped black tiles and unmapped holes. The 65 remaining
failures include sparse buffer feedback, complex control flow, atomics,
special outputs and unsupported stages or features.

Separately, the DXVK revision of `dxbc-compiler --spv` emitted SPIR-V for
all 1,290 FXC inputs and all 615 eligible test inputs. Both
`spirv-val --target-env spv1.6` and
`spirv-val --target-env vulkan1.3 --scalar-block-layout` accepted all
1,290 FXC outputs and 613 test outputs. The two failures were scalar
composite extracts in raw and structured buffer feedback tests. This
measures SPIR-V validity only. There was no Vulkan GPU timing comparison.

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
