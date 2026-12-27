# Which Metal optimizations helped?

[The M5 Pro measurements](RESULTS.md) compare GPU time for paired shaders.
The useful second pass runs over [typed Metal statements](../crates/hlslcc/src/metal/ir.rs)
while the compiler still knows what a value means, which code can observe
it and when it is safe to move. The [compiler map](../crates/hlslcc/README.md)
explains where each analysis belongs. [Ten proposed experiments](OPTIMIZATION-EXPERIMENTS.md)
describe what to test next and when to retain the current output.

## Repeated texture array reads

Terrain shaders can sample several layers of a texture array with the same
projections. On a continuous patch of ground the indices often agree.
The [fragment pass](../crates/hlslcc/src/metal/ir/texture.rs) compares
the layer bits per pixel and selects either an earlier texel or the
original sample. It preserves the order of the blend arithmetic.

The pass considers read-only, nonsparse samples with explicit mip levels.
Texture, sampler, position, level and offset must match. It clears the
available samples at control flow and memory effects. Implicit mip levels
need neighboring pixels and stay outside conditional reads.

One pair of layer indices must account for at least three reads. The pass
chooses the base layer from the largest such group, breaking ties in
program order. On the M5 Pro, keeping earlier texels live across 17
statements slowed down four multi-target programs on patchy terrain. The
16-statement limit left those programs unchanged. Expanding the window
to 32 or 50 statements still gave regressions.

When [blend folding](../crates/hlslcc/src/metal/ir/array.rs) has already
introduced layer checks, the texel pass keeps one projection available
at a time. This still lets successive pairs of reads reuse each projection.
Keeping three projections available together changed one color channel by
one unit in the last place in the uniform island terrain test on the M5 Pro
with fast math and shader validation off. The regression test exercises
both [orders of the six reads](src/gpu/bytecode/array.rs).

## Loop versioning for structured reads

[LLVM's range-check elimination](https://github.com/llvm/llvm-project/blob/main/llvm/lib/Transforms/Scalar/InductiveRangeCheckElimination.cpp)
and [loop versioning](https://github.com/llvm/llvm-project/blob/main/llvm/lib/Transforms/Utils/LoopVersioning.cpp)
suggest separating the proof of safe access from the repeated load. Our
[versioning pass](../crates/hlslcc/src/metal/ir/ranges.rs) recognizes a
single-path compute loop with a stable exclusive limit, a counter that
increments by exactly one and a record indexed by its current value.

The guard uses unsigned comparisons on the original bits. It requires
`start < end` and `end <= bytes / stride`. A multiword record has stride
at least eight. A 32-bit view length therefore puts every index below
`INT_MAX`, where both signed and unsigned comparisons agree. This also
rules out a wrap. The fast copy reads the record directly. The original
signedness, partial record handling and zero fill remain in the fallback.

This increases source size for the affected loop. Across the 3,078 inputs
only Crest's Gerstner kernel qualified. The [FXC fixtures](src/gpu/fxc.rs)
exercise negative starts and ends, empty and short views, partial records,
mixed phases and two longer wave lists.

## Bounds on threadgroup storage

The [bounds pass](../crates/hlslcc/src/metal/ir/bounds.rs) starts with
the declared workgroup dimensions. It tracks unsigned upper bounds and
word alignment for immutable values. For example, eight threads storing
two words each at `gi << 3` need 64 bytes. With 60 bytes, the last store
still writes its first word. The [boundary tests](../crates/hlslcc/src/tests/bounds.rs)
require a separate check on each word in that case.

The pass follows a tested comparison through the original definitions
once per result component. Reusing the same condition on both sides of
an AND therefore keeps one copy of the proof. A join restores the
incoming bounds. A dynamic structured offset needs both alignment and
room for the entire access. Device buffer lengths remain runtime inputs.

## Moving work across branches

[LLVM SelectOptimize](https://github.com/llvm/llvm-project/blob/main/llvm/lib/CodeGen/SelectOptimize.cpp)
groups selects with the same predicate. The [Metal pass](../crates/hlslcc/src/metal/ir/branch.rs)
only moves a contiguous chain of arithmetic used by one arm, with a uniform
predicate and at least two expensive operations. It keeps shared values,
derivatives and memory operations in place. The ordinary 3D slice draw
benefits from skipping normal decoding. The normal-enabled control is near
parity with C++.

The [Khronos optimizer](https://github.com/KhronosGroup/SPIRV-Tools/blob/main/source/opt/optimizer.cpp)
uses a deliberate order of transformations and cleanup. The Rust backend
eliminates dead definitions after lookup and division rewrites. For
fragment selects it walks surviving uses backward before sinking any work.
The original definition and its availability are separate. A nested branch
must never erase the history needed for gradient placement or expose a
sibling's local value.

## Quad derivatives and ray marching

[D3D11.3 §16.8](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
restricts implicit sampling with computed coordinates under varying control.
[Metal's derivative rules](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=235)
also leave nonuniform derivatives undefined. For the accepted Unity preview,
Rust evaluates texture coordinates for the same march step across a quad.
A lane saves its own result on exit. Its neighbors can keep sampling.

[DXBC-SPIRV's derivative pass](https://github.com/doitsujin/dxbc-spirv/blob/2221a8497235fd6a75e105272f5f408dbc1cc436/ir/passes/ir_pass_derivative.cpp)
and [LLVM's whole-quad analysis](https://llvm.org/doxygen/SIWholeQuadMode_8cpp_source.html)
are useful precedents for tracing coordinate dependencies. Moving all
gradients to loop entry would lose the changing ray position. The
[loop lowerer](../crates/hlslcc/src/metal/loops.rs) removes an outer vote
only when the first loop vote already dominates every sample and effect.

The [march pass](../crates/hlslcc/src/metal/ir/march.rs) splits eligible
loops into an entry test, a repeated sampling step and hit shading. The
per-hit schedule peels one step and tests two steps per inner loop,
with a vote after **each** sample. The inner loop pauses only when a
live lane hits or leaves the
bounds. A retired lane can remain outside the bounds for many steps
without forcing every later step through the exit path. The exit block
shades hits and checks for surviving rays.
When the hit and continuation edges update the same position, the active
lanes can commit it once. Retired lanes keep their position. A counter may
advance unconditionally only when the sampling work and final outputs
cannot observe it. Other loops retain the original masked schedule.

The [blend pass](../crates/hlslcc/src/metal/ir/blend.rs) recognizes
`x + saturate(w) * (c - x)` with a normal finite literal endpoint. When
all bits of `x` match `c`, the difference is exactly zero and the clamped
weight is finite. If every pixel in a quad agrees, the blend returns `x`
directly. The pass moves only exclusive work and requires at least two
immutable samples to justify the vote. The unequal-color control keeps
this optimization's fallback cost visible.

Following the data-dependent testing approach in [ShaDiv, PLDI 2025](https://daoyuan14.github.io/papers/PLDI25_ShaDiv.pdf),
the [mip ramp](src/gpu/preview.rs) uses two constant colors with nearest
mip filtering. At the near plane of an 8 × 8 image, the middle four quads
span less than one texel. The other quads span over 1.68 texels. Moving
the surface in column 3 forces a later hit next to a retired neighbor.

Rust matched the expected colors and depth with bytecode from both frontends.
On the uniform surface, C++ and both [SPIRV-Cross paths](RESULTS.md#independent-metal-comparison)
also agreed with the FXC fixture. On the stepped surface all three first
differed from Rust at pixel 18, choosing the coarse mip. The result held
with Metal validation on and off. This fixture checks Rust's policy
for divergent sampling. It does not establish a universal D3D answer
and stays outside the timing average. Forcing a fixed mip level failed
on both surfaces.

The [deferred schedule](../crates/hlslcc/src/metal/ir/march/deferred.rs)
handles exits with at least two independent implicit samples. It searches
without carrying texels. A quad can stop when it runs out of active rays.
The first hit anywhere in the SIMD group moves **all remaining quads**
to the next phase. Checking only for a local hit at that point would drop
neighbors that still need to march. Keeping every quad active until the
last one finishes wastes reads on fields with changing step lengths.

If rays finish on different steps, each early read uses that step's
coordinates across the quad. The compiler saves texels for hit pixels
and preserves step values used only for shading. The last read happens
before selecting saved texels, so earlier colors cannot change its mip
level. Shading runs once.

The [split-quad tests](src/gpu/bytecode/march.rs) cover shared hit
predicates, neighboring quads that finish on different steps, early hits
followed by misses, and carried values. If an earlier sample or a
guarded blend supplies a later coordinate, or a step value is needed
for both shading and coordinates, the compiler keeps per-hit shading.
That also keeps the original scopes of the loop tests.

The [SteppedColor fixture](src/gpu/preview.rs) puts a neutral early hit
beside a colored late hit in one quad. The late hit needs the full blend
weight. A separate `BlendWeight` case uses a divisor of seven to catch
one-bit rounding changes. A division moved into the blend keeps its
[checked quotient](RESULTS.md#reciprocal-for-a-guarded-blend) in safe math
and uses native Metal division in fast math. See the
[mixed-color measurements](RESULTS.md#mixed-color-rays).

The cost of saving state is visible on first hits.
See [Apple's M5 profiling guide](https://developer.apple.com/videos/play/tech-talks/111431/)
for the counters needed to distinguish register pressure from memory stalls.
Elapsed GPU time alone cannot make that distinction.

The additional `MixedColor` and `Changing` controls caught two costs. In
five exploratory paired rounds, disabling the equal-endpoint guard saved
4.5% on `MixedColor` but cost about 8% on `Mixed` and 19% on the standard
preview. Starting one, two or three normal reads ahead of the guard did
not recover the color regression consistently. A single three-way quad
reduction helped `Changing` but lost the small lead on `Mixed`. Predicting
several steps and checking each sampled value worked on constant fields
but wasted reads when the step varied. The compiler retains the per-step
check and the original implicit mip selection.

For biased samples outside a loop, replacing implicit LOD with explicit
gradients would lose the bias. The [sampler](../crates/hlslcc/src/metal/memory/sample.rs)
instead checks whether it can evaluate the full immutable sample before a
divergent branch. The [GPU fixture](src/gpu/bytecode.rs) splits a quad at
column three. With one texel per pixel, biases zero and one must select
different mip images while leaving the other side of the branch untouched.

## Locality and divergence

The [dispatch pass](../crates/hlslcc/src/metal/dispatch.rs) changes the
order of independent texture operations while preserving each logical ID.
It excludes explicit local IDs, buffers, barriers and read/write textures.

* For pointwise 3D loads and stores at the unmodified grid ID, the compiler
  now recommends physical 8 × 4 × 1 groups. Each group covers a rectangle in
  one Z slice without shader-side ID arithmetic. The logical 4 × 4 × 4
  dispatch grid survives in reflection. The shader works with either group
  shape. See [Apple's grid sizing guidance](https://developer.apple.com/documentation/metal/calculating-threadgroup-and-grid-sizes)
  and the [coordinate proof](../crates/hlslcc/src/metal/ir/texture.rs).
* For a short terminal branch with one pointwise 3D write, the compiler
  can move the original predicate to the write's X coordinate. Inactive
  threads use `0xffffffffu`, outside every 3D texture. This relies on
  [Metal §6.13](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=239).
  Out-of-range texture writes are ignored, and out-of-range reads return
  defined format defaults. The pass allows one or two bound, read-only
  mip-zero loads and at most three float add, multiply or multiply-add
  instructions. It leaves uniform branches, other effects and other mip
  levels alone. Extra reads can cost time on heavily padded grids.
* For other eligible 4 × 4 × 4 volume groups, swapping X bits 2–3 with Z bits 0–1
  forms a 16 × 4 slab. The operation is its own inverse. A thread stays
  put if its partner would fall outside the grid. Full-slab shortcuts,
  alternative bit permutations and coarsening failed to improve both
  ordinary and irregular volumes consistently. This shader-side permutation
  was particularly costly at 16³.
* For a full 8 × 8 group, Metal's local index is `x + 8*y`. Exchanging
  bit 0 with bit 5 can group lanes taking the same low-bit test. Both the
  grid ID and linear index must change together. Partial groups retain
  their original IDs. See the [Metal specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=154).

[DXBC texture loads](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-)
and [Metal texture reads](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=240)
supply default values for missing channels on bound color textures. A
read past the edge of R32Float returns alpha one. The same read on
RGBA32Float returns alpha zero. The boundary tests cover both and RG32Float.

## Integer and floating-point rewrites

[DXBC bit-field inserts](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/bfi---sm5---asm-)
and [extracts](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ubfe--sm5---asm-)
use five-bit counts. Constant, shared ranges become Metal intrinsics after
clipping to the remaining bits. Zero-width fields have explicit results.
The dynamic path retains per-component masks. An M5 Pro stress test
compared 2,097,152 inputs with a CPU oracle and found no differences.
The two downsampling kernels each lost 264 bytes of Metal source. Their
0.08% timing changes were too small to treat as a meaningful gain.

The [lookup pass](../crates/hlslcc/src/metal/lookup.rs) finds the first
binary32 input where a rounded square root followed by a rounded multiply
reaches each cutoff. Squaring the inverse scale can move this boundary.
For scale 7 and cutoff 1 the first accepted input has bits `0x3ca72f06`.
The pass retains the original comparison when the transition cannot be
bounded in the normal range. A separate GPU check around thresholds 1,
2 and 3 covered 9,600,000 values without a mismatch. See the
[rounding assumptions](RESULTS.md#binary32-rounding) before enabling
these optimizations on another target.
