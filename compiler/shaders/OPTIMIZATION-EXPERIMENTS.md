# Which Metal optimizations should we try next?

Start with the full-quad march (1) because the [preview controls](src/gpu/preview.rs)
already exercise divergent exits. Try the FFT index rewrite (8) before
shuffles (3) to isolate the cost of addressing from communication.

The shader names identify test cases. A compiler pass must recognize a
property of the typed program and preserve its behavior on unseen inputs.
For each trial, count matches in a separate corpus, test a near miss and
keep at least one family of inputs out of tuning. Record which GPU and
Metal compiler ran the test. A win on one device needs independent
confirmation before it can guide another.

Experiments 2 and 5 require host changes. Experiment 10 needs an offline
profile for the target. The others can keep the current bindings and
dispatches. Compare each change alone against Rust at `220687f`. Require
bitwise readback agreement before timing, including depth and padding.
Use [paired GPU runs](src/probe/timing.rs) with identical inputs and flags.
Use [Apple's GPU profiler](https://developer.apple.com/videos/play/tech-talks/111431/)
to check why a variant wins. Reject changes whose gains disappear in
repeated runs or hide regressions on the controls.

## 1. March while all four rays are live

Apply [ISPC’s coherent execution strategy, §§6.5–6.6](https://ispc.github.io/papers/ispc_inpar_2012.pdf#page=9)
to `Preview3DSDF`. When four rays enter together, omit masked position
updates and vote once per step on whether all four continue. At the first
hit or exit, transfer positions, counters, hit values and live masks to
the [existing march](../crates/hlslcc/src/metal/ir/march.rs) before the
next implicit sample. Preserve that step’s coordinates for hit shading.
Check for four participating pixels before dropping any mask. Use the
existing path for partial quads and helper threads.

Check both mip ramps for stale neighbors or repeated steps. Time `Long`,
`MixedColor`, `MixedColorFull` and `Changing` to expose the cost of switching paths.

## 2. Specialize a fixed-level preview sampler

Trace derivative dependencies as in [LLVM’s whole-quad pass](https://llvm.org/doxygen/SIWholeQuadMode_8cpp_source.html).
For `Preview3DSDF`, let rays exit independently after replacing every
affected implicit sample with `level(0)`. Require the host to verify
[sampler state](https://developer.apple.com/documentation/metal/adding-mipmap-filtering-to-samplers)
at each draw. Require nearest minification and magnification, no mip
filtering and anisotropy one. Exclude bias, nondefault LOD clamps and any
remaining derivative or quad dependency.

Time `Mixed` with verified bindings. Change one sampler between draws.
Unknown bindings, unequal filters and both mip ramps must select the
ordinary shader.

## 3. Exchange FFT values in registers

[Tangram’s shuffle transformation](https://people.inf.ethz.ch/omutlu/pub/automatic-fast-portable-parallel-reduction-on-GPUs_cgo19.pdf#page=7)
suggests replacing Crest’s 32-point butterfly scratch reads with
`simd_shuffle`. Prove each slot has one writer and all readers execute
together. Check that the [actual threadgroup](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=157)
is one full 32-lane SIMD group and each lane index matches the original
grid coordinate on the transform axis. Choose one path for the entire
threadgroup. Retain scratch and barriers for any mismatch, cross-group
access or unrelated fence.

Check both axes against the [direct DFT](src/gpu/fxc.rs) and dense random
inputs against baseline Rust. Add a second group along the transform axis
to catch accidental substitution of a local ID. Time batches and check
whether scratch allocation survives the fallback.

## 4. Read part of the next wave early

Use [Triton’s loop pipeliner](https://github.com/triton-lang/triton/blob/main/lib/Dialect/TritonGPU/Transforms/Pipeliner/PipelineExpander.cpp)
as a model for overlapping Gerstner arithmetic with one immutable field
from the next record. Restrict this to the [proven range](../crates/hlslcc/src/metal/ir/ranges.rs)
and issue the read only when `i + 1 < end` with no intervening write,
alias or early exit. Preserve accumulation order and the checked loop
for partial records and invalid ranges.

Check empty and single-record views under validation. The 319-byte view
must still return zero for the incomplete second record. Time varying
phases and lists of 6 and 32 records per slice. Look for spills from the
longer live range.

## 5. Fuse adjacent volume interpolations

First count consecutive 16³ `Texture3DLerp` dispatches where the second
reads the first result at the same voxel. Stop if none qualify. This
cannot speed up a single dispatch in isolation.
[Halide’s inlining examples](https://halide-lang.org/docs/tutorial/lesson_08_scheduling_2.html)
and [XLA’s GPU fusion](https://openxla.org/xla/gpu_architecture) suggest
passing that voxel through a register.

Keep both dispatches unless the host proves identical coverage, a private
intermediate, no aliasing or intervening effects and exact store/reload
conversion. Test values around `ARGBHalf` rounding boundaries and padded
edges. Compare the fused kernel with the total time for both dispatches.

## 6. Share identical terrain lookups across pixels

Borrow the quad exchange in [Wronski et al., figure 3](https://research.nvidia.com/labs/rtr/publication/wronski2025stfreuse/stf_sample_reuse.pdf#page=5).
For repeated Terrain lookup-table reads, distribute independent lookups
across the quad, then share their exact results using
[SPIRV-Cross’s quad broadcast](https://github.com/KhronosGroup/SPIRV-Cross/blob/main/spirv_msl.cpp).
Require [four active lanes](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=227),
the same immutable texture and sampler, and bit-identical coordinates,
offsets and explicit mip levels for each shared lookup. Exclude helper
pixels and reads that return a residency status.

Measure agreement frequency first. Time [all four terrain patterns](src/gpu/player/islands.rs)
and test triangle edges. Reject the rewrite if votes and broadcasts
outweigh saved texture work.

## 7. Recompute cheap cubemap coordinates

Following [LLVM’s AMDGPU rematerialization work](https://reviews.llvm.org/D119475),
look for Cube blur coordinates kept live across six unrelated mip reads.
Recompute a cheap expression beside its late use only if its inputs
remain available. Keep the original value if this duplicates reads or
derivatives, crosses a write or changes floating-point contraction.
Preserve sample and sum order.

Compare register pressure, spills and time on the same blur draw. Check
face seams with distinct mip colors. Stop if Metal merges the expressions
again or extra arithmetic erases the benefit.

## 8. Simplify paired FFT indices

Use [Souper’s synthesis method, §2.8](https://arxiv.org/pdf/1711.04422#page=5)
offline to check an unsigned butterfly identity. For a single set bit
`s` and `p = (x & s) != 0`, replace the pair
`(p ? x - s : x, p ? x : x + s)` with `(x & ~s, x | s)`.
Clearing a set bit needs no borrow. Setting a clear bit needs no carry.
Require the same immutable lane, mask and predicate polarity. Preserve
bit reversal and bounds guards.

Prove all 32 masks including bit 31. Reject reversed predicates and
wrong-lane variants. Check all 14 FFT kernels and time both axes before
changing scratch storage.

## 9. Remove exact integer round trips

Apply [LifeJacket’s conversion checks](https://homes.cs.washington.edu/~ztatlock/599z-17sp/papers/lifejacket-notzli-soap16.pdf#page=5)
to Waveform and Vectorscope. After `floor` or `rint`, reuse the rounded
float for `Utof(Ftou(r))` only with proof of a finite, nonnegative
integral value below 2³² and no negative zero. Otherwise retain
[DXBC saturation and NaN handling](../crates/hlslcc/src/alu.rs).

Compare Metal result bits around 2²⁴ and 2³², both zeros, negatives,
NaNs and infinities. Verify bin counts and sentinels. Time only kernels
where the conversion pair disappears.

## 10. Choose a march schedule offline

Following [AutoTVM §2](https://arxiv.org/pdf/1805.08166#page=2), compare
legal per-hit and deferred shading with one or two steps per loop.
Choose before [`Deferred::plan`](../crates/hlslcc/src/metal/ir/march/deferred.rs)
mutates the block. Keep every step’s vote and all dependency checks.

Tune on `Sdf`, `Hit`, `Long` and `Mixed`. Freeze the choice before testing
`Changing`, `Miss`, `MixedColor`, `MixedColorFull` and unseen volumes.
Adapt [Triton’s `check_disk_cache`](https://github.com/triton-lang/triton/blob/main/python/triton/runtime/autotuner.py)
to match shader and pipeline inputs, compiler and candidate versions,
Metal toolchain, GPU, OS and flags. Use the default schedule on any
mismatch or failed holdout.
