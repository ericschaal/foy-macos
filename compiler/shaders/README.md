# Rust HLSLcc and the shader source library

Use the same inputs to measure four things independently.

* **Coverage** tracks HLSL frontend errors, Rust translation errors, Metal compilation
  and vertex/fragment linking.
* **Correctness** checks offscreen GPU results against CPU expectations for a small
  set of real shaders and targeted fixtures.
* **Translation cost** measures the Rust compiler on a fixed set of bytecode in memory.
* **GPU time** compares the generated shaders on matching, verified draw and dispatch workloads.

The [M5 Pro results](RESULTS.md) give the coverage, per-workload timings and
limitations of the reference run. The [compiler map](../crates/hlslcc/README.md)
shows where the Rust passes run and what each one can assume.

### Where Apple's converter fits

The two tools reach Metal from different bytecode generations.

| Backend | Input | Output | Resource binding |
| --- | --- | --- | --- |
| [Rust HLSLcc](../crates/hlslcc/) | SM4/5 DXBC with a `SHDR` or `SHEX` chunk | MSL source and stage metadata | Explicit Metal buffer, texture and sampler slots |
| [Apple Metal shader converter](https://developer.apple.com/metal/shader-converter/) | Shader Model 6 DXIL | Metal IR in a `.metallib` | [Top-level argument buffer](https://developer.apple.com/videos/play/wwdc2023/10124/?time=990) |

Our [probe](../graphics/tests/shader_readback.m) compiles MSL with
`newLibraryWithSource`. The FXC sweep has 1,290 `SHEX` programs and zero
DXIL chunks. For an Apple comparison starting with HLSL, use DXC for an
SM6 version of each entry point. Match resource layouts, floating-point
options and output checks before timing. That experiment compares two
source-to-GPU pipelines. The Rust/C++ experiment holds the DXBC fixed.

## Get started

Run the commands below from the [compiler workspace](../) on Apple silicon.
The [Rust DXBC compiler](../crates/hlslcc/) builds and tests without a Unity
installation, the shader archives, a GPU or the C++ worker.

```sh
cargo test --locked -p hlslcc -p shader-library
make shaders
target/release/shader-library --offline
```

## What gets downloaded

[sources.json](sources.json) pins URLs, SHA-256 digests, archive members and
license paths. The first run downloads about 235 MiB. macOS `tar` extracts
only the selected shader files and license notices. Generated files stay in
`.build/shader-library/` outside Git. Keep the upstream license terms with
the sources, especially the Unity Companion License for Post Processing.

| Source | Files | ShaderLab files | Kernel declarations | Notice under `library/` |
| --- | ---: | ---: | ---: | --- |
| [Unity 2022.3.7f1](https://unity.com/releases/editor/whats-new/2022.3.7f1) | 352 | 285 | 38 | `builtin/license.txt` |
| [Post Processing 3.0.1](https://download.packages.unity.com/com.unity.postprocessing/-/com.unity.postprocessing-3.0.1.tgz) | 65 | 27 | 35 | `Packages/com.unity.postprocessing/LICENSE.md` |
| [Crest 4.23.0](https://github.com/wave-harmonic/crest/tree/db0658ff0b2e93e4a9e28cc2867509658b0ecc00) | 98 | 56 | 32 | `Assets/Crest/Crest/LICENSE` |

The 515 files include 368 ShaderLab files, 29 compute files and 118 includes.
`library/index.json` records source hashes, block locations, pragmas and 901
resolved include references. The index retains conditional source and distinct
kernel definitions, including multiple configurations of the same FFT entry.
Every run verifies `archives/` and compares the extracted tree to the pinned
inputs. Local changes cause an error. Choose another `--cache DIR` to keep them.
`--offline` requires all three archives.

## Compile and verify

The default harness uses Apple Clang and [vkd3d 1.19](https://dl.winehq.org/vkd3d/source/)
to produce D3D11 Shader Model 5.0 bytecode. Supply `vkd3d-compiler` on PATH
or set `VKD3D_COMPILER` to its absolute path. See the local build below.
The Rust compiler itself begins at DXBC. DXIL and SPIR-V are different formats.

```sh
export VKD3D_COMPILER="$PWD/.build/vkd3d-1.19/vkd3d-compiler"  # for the local build
target/release/shader-library --offline --compile .build/my-cases
target/release/hlslcc .build/my-cases/Copy-fragment.dxbc
make test-shaders
make test-bytecode
```

`--compile` requires all 35 regression stages to translate. Each output
directory must be new. A successful run saves the preprocessed HLSL, the
DXBC, the generated Metal and a `cases.json` manifest with digests, bindings
and stage information. `make test-shaders` uses the default offline cache,
builds the Metal adapter and runs 18 compute dispatches and 17 draws with
Metal API and shader validation enabled. It checks every output word, including
untouched storage, depth and array slices. The [CPU expectations](src/gpu.rs)
include zero-phase Gerstner waves and binary32 division with signed inputs,
a zero divisor, and cases where a reciprocal multiply loses a bit.
The two 3D previews share [color, depth and mip fixtures](src/gpu/preview.rs)
with the FXC tests.

`make test-bytecode` separately reads the pinned vkd3d 1.19
`tests/d3d12.c` from the local source tree below. It checks the file hash,
extracts independent SM4 and SM5 bytecode, checks each accepted program
on Metal and runs 27 GPU readbacks. Seventeen additional synthetic cases
exercise table loops, runtime field offsets, contended append and consume
counters, 32-bit wraparound, fixed and flexible Unity instance arrays,
and Unity vertex and fragment arithmetic. The MAD cases check both depth
and color. Six normal cases cover zero and small nonzero vectors supplied
directly, transformed by a constant matrix or transformed by an instance
matrix. Fast-math cases run with shader validation both on and off. No
HLSL frontend runs in this test.

`make test-texture-atomics` runs four additional compute readbacks on
[Apple family 6 or later](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
with macOS 14 or later. These check unsigned min/max, returned words at a
texture boundary and contended signed adds on buffers, arrays and volumes.

### Proton conformance tests

Run `make test-proton` independently on an Apple GPU with sparse texture
and 4× MSAA support. The first run downloads a
[pinned vkd3d-proton archive](https://github.com/HansKristian-Work/vkd3d-proton/tree/b5cecb26d2854208bb63d221357095168710c516/tests)
to `.build/proton/` and checks its SHA-256. The
[test](src/gpu/bytecode.rs) extracts the tests directory to temporary
storage and deduplicates precompiled SM4.0, SM4.1 and SM5.0 vertex and
pixel shaders and SM5.0 compute shaders. It checks all accepted shaders
with Metal, links five stage pairs and runs 155 GPU cases. These
include partial sparse mappings, individual samples, early returns,
short buffer views, switches, mixed-type varyings, atomics, memory barriers,
coverage masks and clip distances. Of the 155 checks, 114 use the pinned
test programs and 41 add synthetic shaders. Two read and compare
the same depth texture, six check shared switch labels and conservative
depth outputs, two check mip bias, one checks fine and coarse derivatives
across a split quad, one checks indexed constant derivatives and two check
packed front-face inputs and saturated rounding for both triangle orientations.
Two more check local tables in compute and fragment shaders.
Four check ordered comparison masks with fast math on and off, including
signed zeros, infinities and several NaN payloads.

One of the 21 [texture array cases](src/gpu/bytecode/array.rs) checks layer
reuse by sampling three projections across three layers. Its boundaries split
pixel quads so neighboring fragments can disagree on which samples to reuse.
A weighted sum makes the order matter.
The test compares every channel against a CPU reference with Metal shader
validation enabled and disabled. Across the suite, 24 cases repeat with
API validation alone, bringing the total to 179 readbacks.

This target runs without a Unity installation, Wine, FXC, Vulkan or Proton.
It uses the Rust translator alone. See the [independent comparison](RESULTS.md#valve-proton-and-vkd3d-proton)
for the separate C++ and SPIR-V experiments.

## Survey a local Unity player

The [player survey](src/player.rs) reads an installed Unity Data directory
offline. The [reader](../crates/unity/src/corpus.rs) handles loose assets,
scenes, engine defaults and local UnityFS `.bundle` files. It checks the
serialized schema and round-trips each shader object in memory. It never
starts the game or changes the installation.

```sh
cargo build --locked --release -p shader-library
target/release/shader-library --player "/path/to/Game.app/Contents/Resources/Data"
make tools
target/release/shader-library --player "/path/to/Game_Data" --check-metal
```

The JSON report separates embedded Metal payloads from DXBC. It hashes
the exact containers, translates each distinct D3D11 vertex, fragment or
compute program once, and counts other stages and empty kernel slots
separately. Translation rejections stay in the report. With `--check-metal`,
the checker compiles the new Metal in a temporary directory, including
compute pipeline creation. It also links distinct translated vertex and
fragment pairs from the same graphics pass, tier and shared keywords.
`graphics_pairs` reports candidate DXBC pairs, how many have both stages
translated, distinct Metal pairs and successful links. A failed compilation
or link fails the command. Linking uses synthetic render descriptors.
Draw results and GPU timing require separate fixtures.

Use local player data with the matching Unity 2022 shader layouts. The
survey can handle IL2CPP games because it reads serialized shader objects
independently of managed assemblies. It cannot recover original HLSL or
download missing remote bundles. Keep player files out of the public
source library.

### Replay local player programs

The [optional GPU tests](src/gpu/player.rs) use local programs and synthetic
inputs. They never start a game. Run them from the compiler workspace.

```sh
make test-player PLAYER_DATA="/path/to/SonsOfTheForest_Data"
make test-pack PLAYER_PACK="/path/to/Survival Fountain of Youth.app/Contents/Resources/Data"
make bench-islands PLAYER_DATA="/path/to/Survival Fountain of Youth_Data"
```

`test-player` pins four DXBC digests from Windows build 20228174. It
checks the actual HDRP vertex and fragment pairing, dispatches Gerstner
waves and passes an exposure kernel's output to a color and depth draw.
The two slices use opposite vertical orientations.

`test-pack` reads Metal back from a converted app or shader pack. It checks
Crest depth, color and depth blitting, both copy variants, the original
two-target Unity shader and unlit color. For Fountain of Youth it also draws
eight SpeedTree8 and Leafy Grass instances with different transforms and
LOD fades. A second draw combines a nonzero Metal base instance with a
Unity draw offset. The grass vertices sample a wind map and a 3D interaction
volume.

The packed lighting check feeds a vertex shader a zero normal, a normal
of length 2⁻⁵⁰ and a unit normal. The first must contribute zero probe
lighting. The other two must return the same known RGB values.

The title-scene check isolates the packed StandardDoubleSided and
Vegetation V2 vertex shaders. A known slope must survive the object and
camera transforms. Fast-math tests run twice because Metal shader
validation can hide a rounding difference. Both runs keep API validation
enabled. Run once per backend. Each pass must match the CPU reference for
every attachment.

`bench-islands` takes the **Windows** data directory from Fountain of Youth
build 27436499 or 27697416.
It translates four [pinned fragment shaders](src/gpu/player/islands.rs)
with both backends. It runs ten 320 × 320 cases covering cubemap blur,
ambient occlusion with and without sky, four terrain layer patterns and
three grass masks. Mask percentages describe the input before filtering.

The alternating terrain still lets some pixels reuse one material.
`Terrain Distinct` wraps the control texture and assigns all four indices
to every 2 × 2 cell in each channel. It measures the cost when every
neighbor needs a separate sample.

The test enables Metal fast math for the fragments. It checks every RGBA32F
word with shader validation on and off, rejects constant or nonfinite
images, then checks again before timing on the same allocations. Each
`GPU_RESULT` contains 21 paired ABBA/BAAB blocks after warmup. A negative
percentage means less GPU time for Rust. Run on an idle GPU. This measures
individual passes with synthetic inputs. See the [M5 Pro results](RESULTS.md#island-fragment-performance).
Both backends could share a bug, so keep the independent CPU checks
and island scene tests.

Without game assets, run [`make test-proton`](#proton-conformance-tests)
to check the same layer-reuse pass on synthetic bytecode.

## Survey and compare

```sh
make tools
tools="$PWD/target/release"
"$tools/shader-library" --offline --survey .build/my-survey --compare
"$tools/shader-library" --bench .build/my-survey
```

The survey attempts 523 explicit vertex/fragment pairs and 105 kernel
declarations. It retains failures so the denominator stays visible. Each
successful translation has an MSL file under the case ID. `msl/sources.json`
deduplicates programs by digest. `link-requests.json` contains only complete
vertex/fragment pairs without a geometry stage. The linker builds synthetic
Metal pipelines using the declared attributes and targets.

Omit `--compare` for a Rust-only survey without a GPU or `make tools`.
With `--compare`, the harness also sends each distinct DXBC input to the
bundled C++ worker in a subprocess. It applies the worker's standard flags,
without Unity asset repair, relocation or inline samplers. The same Metal
checker compiles both outputs and the linker builds both sets of pipelines.
Vertex attribute slots follow each backend's independent remapping.
The harness checks that common color targets have the same slots and widths.
Scalar, two-channel and four-channel float outputs use R16Float, RG16Float and
RGBA16Float attachments respectively. A worker failure is recorded per input and
the survey continues. `comparison.json` groups successes by both distinct
DXBC, source-stage jobs and complete graphics pairs. Inspect `compile.jsonl`
and `links.jsonl` in the output directory and its `reference/` subdirectory
for Rust and C++ diagnostics respectively. Comparison mode records
backend failures in the report, so check the counts even on a successful run.

Add `--variants` to a survey to retain the base jobs and probe keyword choices
one group at a time. The sweep handles explicit `shader_feature` and
`multi_compile` choices, their local and stage-specific forms, fog and
instancing. A group with no off option retains its first required choice when
another group changes. Both stages get a case ID for linking. The manifest
marks the extra jobs with `variant: true` and records each stage's defines.
Some variants produce identical bytecode. Use distinct DXBC counts to measure
how much additional compiler work the sweep covers.

```sh
"$tools/shader-library" --offline --survey .build/my-variants --variants
jq '.counts' .build/my-survey/cases.json
jq '.jobs, .distinct_dxbc, .linked_pairs' .build/my-survey/comparison.json
jq -r '.cases[] | select(.status != "translated") | [.path,.entry,.error] | @tsv' .build/my-survey/cases.json
```

`--bench` checks the saved DXBC digests and warms up once. It reports newly
supported cases separately so the timed set stays fixed. It times eleven
single-threaded runs over the same distinct, previously successful inputs
and prints the median, emitted source bytes and number of changed MSL
digests. A formerly successful translation that now fails stops the run.
Use the same survey directory to compare two release builds. The timed
region excludes disk access, preprocessing, Metal compilation and GPU execution.
Neither MSL byte count nor compilation success establishes rendering speed.

## FXC and replay

The optional Microsoft frontend uses a local x64 Windows SDK
10.0.26100.3916 install under Wine. Supply the directory containing
`fxc.exe` and `d3dcompiler_47.dll`. The [frontend](src/cases.rs) verifies
both binaries by SHA-256 and invokes FXC with `/O3 /Gec`. The repository
doesn't distribute either file. Use the SDK under its
[license terms](https://aka.ms/WinSDKLicenseURL).

For example, with an existing isolated CrossOver bottle and the two files
under `.build/fxc-sdk/`, run the following from the compiler workspace.

```sh
make tools shaders
export WINE="/Applications/CrossOver.app/Contents/SharedSupport/CrossOver/bin/wine"
export CX_BOTTLE="$PWD/.build/FXC-test"
target/release/shader-library --offline --variants --fxc .build/fxc-sdk \
  --survey .build/shader-library/fxc --compare
```

Once a survey exists, reuse the exact input bytes. Replay checks the source
index, job metadata and saved input digests. It retains frontend failures.
Use the same variant setting as the original survey to reproduce its workload.
Choose a fresh output directory for each run. These commands only need the
cached archives and survey, the local toolchain and Metal.

```sh
make tools shaders
target/release/shader-library --offline --variants \
  --replay .build/shader-library/fxc --survey .build/new-run --compare
target/release/shader-library --bench .build/new-run
make test-fxc FXC_SURVEY=.build/new-run
make bench-fxc FXC_SURVEY=.build/new-run
make bench-fxc-controls FXC_SURVEY=.build/new-run
```

`FXC_SURVEY` defaults to `.build/shader-library/fxc`. The FXC readbacks
need the variant sweep for Crest's keyword-specific underwater shaders.
The tests translate verified bytecode with the current builds. They do
not reuse the saved Metal text.

## Run on a GPU

`make test-fxc` checks 80 cases on the device. Alongside the 15 timing
workloads it covers preview, shadow and underwater paths, both FFT directions
from 8 to 512 points, histogram and waveform atomics. It also checks partial
volumes with untouched padding, dispatches smaller than the destination,
R32, RG32 and RGBA32 volume boundaries,
clipped downsampling, varying wave phases, signed wave indices, empty and
truncated buffer views, foveation ring boundaries and zero scale.
The distance-field tests check
fully culled quads, changing step lengths, adjacent hits at different steps,
unequal blend endpoints and two mip levels.
The [stepped mip test](RESEARCH.md) checks Rust's quad policy independently.
Every output word must match the CPU expectation.
The probe enables Metal API and shader validation. If instrumentation
exceeds the hardware threadgroup limit, it reports the capacity failure and
retries with API validation alone. A readback mismatch always fails the test.

`make bench-fxc` runs eight compute workloads and seven graphics passes.
It prints the geometric mean of the paired Rust/C++ time ratios for the
14 workloads excluding the selection outline when all 14 match. The
outline still gets its own timing and correctness check. The report also
shows the 12 workloads left after excluding both foveation kernels, and
the four ray marching, volume interpolation and wave workloads.

`make bench-fxc-controls` checks 21 additional inputs separately. It varies
volume dimensions, slice decoding, wave phase, the number of records per
slice and the positions of hits and misses. The same mixed field uses
neutral and colored ramps with the original transform (`Mixed`,
`MixedColorFull`) and with the X normal removed (`MixedZ`, `MixedColor`).
`Changing` varies the distance along all three axes before half the rays
hit a surface. Set `FXC_SURVEY` to the same directory for the main and control runs.
`make bench-shaders` runs the two vkd3d foveation kernels separately.
A Rust mismatch fails the run. A C++ mismatch is reported and excluded from
timing. Every timed shader must match the CPU result on its full workload.
Use an idle GPU and repeat the run. Each `GPU_RESULT` line contains raw
microseconds per dispatch or render pass, device, batch size, shader hashes
and a digest of the fixture. For compute, `dispatch` records the DXBC group
counts and size plus the actual Rust and C++ launch shapes, including any
device fallback. The [measurement procedure](RESULTS.md)
explains the block order and timing boundaries.

## Scope of the inputs

The [source preparation](src/cases.rs) uses one desktop configuration per
program, with D3D11, gamma color, BRDF1, box projection and legacy `half`
types promoted to float. CG programs receive the built-in support, variable
and shader utility headers. The harness applies stage, selected LightMode and
per-kernel defines. It does not expand the keyword matrix, generate surface
shaders, interpret render states or enforce renderer restrictions. This is
a reproducible compiler workload. Actual Unity player variants and driver
performance need separate measurements.

The two base-stage errors on the FXC sweep come from the Crest example
`Masked.shader`. Its shadow pass expects one of `_MASK_NONE`,
`_MASK_MASKED` or `_MASK_FILL`. The no-keyword probe calls an undeclared
`Clip` function. All three keyword cases compile. The no-keyword probes
remain in the frontend count so the same 2,617 jobs can be replayed.

## Calling the Rust compiler

`hlslcc::translate(&bytes)` returns a `Shader`. The `hlslcc FILE.dxbc` command
prints the same metadata and MSL as JSON. It supports a subset of SM4.0,
SM4.1 and SM5.0 vertex and pixel shaders and `cs_5_0`. Unsupported
instructions, undefined reads and malformed containers can produce errors.
There is no fallback to C++. The experimental
binding contract is independent of the Unity player ABI.

* Use `computeMain` for compute or `xlatMtlMain` for graphics. The hardware
  checks default to MSL 2.3. The `threads` field always gives the DXBC group
  shape. Dispatching the original counts with that shape remains valid.
* If `atomic_textures` is present, compile that kernel with MSL 3.1 or later.
  The map gives the required pixel format (`r32Uint` or `r32Sint`) for each
  **Metal texture slot**. Allocate those views with
  [shaderAtomic](https://developer.apple.com/documentation/metal/mtltextureusage/shaderatomic),
  shader read and shader write usage. Raw and structured buffer atomics
  continue to use ordinary device buffers.
* When `metal_threads` appears, the kernel also supports a different
  physical group shape. Multiply the original group counts by `threads`
  component by component to obtain the exact grid. Dispatch that grid
  with `metal_threads`, including all original padding lanes. For example,
  4 × 4 × 4 groups of 4 × 4 × 4 lanes become 2 × 4 × 16 groups of 8 × 4 × 1.
  Use [nonuniform threadgroups](https://developer.apple.com/documentation/metal/calculating-threadgroup-and-grid-sizes)
  for partial edges or keep the original layout. The [GPU probe](../graphics/tests/shader_readback.m)
  implements both paths.
* Bind `bN` at Metal buffer N using the original 16-byte DXBC register rows.
  `constants` reports minimum byte lengths. Use `bindings` for all resources.
  Texture, sampler and buffer indices are separate namespaces. Depth samplers
  need a compare function supplied by the caller. A view used for both
  comparison and ordinary reads requires a depth texture. The compiler
  resolves all reads after seeing every use of that view.
* For structured views, `strides` maps each D3D register to bytes per record.
  Buffer slots 14 through 28 hold the views. When `sizes` appears in the
  binding map, bind 29 unsigned 32-bit view lengths at buffer 29. Index the
  array by Metal buffer slot. Lengths are bytes and must fit the backing
  allocations. An append or consume view `uN` needs a separate four-byte
  counter buffer at `bindings["uN_counter"]`. Initialize it to the desired
  count and preserve it across dispatches. Slot 30 remains available for
  vertex data.
* Vertex attributes, varyings and color targets follow D3D register packing.
  Bind the reported types and slots in `attributes` and `targets`. The linker
  assumes matching varying registers across the two stages.
* For a partially assigned graphics temporary in a draw-wide conditional
  with no default, the compiler uses zero on the unspecified path. Unused
  vertex varyings can similarly retain their zero initializer. Position,
  layer, depth and fragment outputs still require definite writes. A
  conservative depth signature must match the declared and written depth
  register, including the direction of the bound.
* In divergent fragment flow, the compiler can move immutable coordinate
  dependencies before a branch and pass explicit gradients to the sample.
  For a biased sample it can move the entire immutable read before the
  branch if all inputs, including the bias and slice, are available there.
  Explicit derivatives can move with their inputs when they depend only
  on values available to the entire quad. A varying merge or a mutable
  branch-local read blocks the move. Direct input derivatives can move
  before an early return.
  A read-only terminal branch can instead run across a quad. In a masked
  loop each lane retains its own exit state. Unsupported control flow still
  returns a diagnostic.
* For a bound color texture, an out-of-bounds load zeros the stored
  channels and supplies one for a missing alpha channel. Native Metal reads
  preserve both cases. See [DXBC `ld`](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-)
  and [Metal §6.13](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=240).
* Supported 2D texture feedback instructions use Metal sparse reads,
  samples or gathers. Bind a sparse texture with the intended tile
  mappings. The status consumed by `CheckAccessFullyMapped` comes from
  residency, including when a mapped tile contains black texels.
* Keep fast math disabled as in the readback tests. The
  [division checks](RESULTS.md#binary32-rounding) assume round-to-nearest,
  ties-to-even and correctly rounded reciprocal and fused multiply-add.
  The optimized square-root thresholds also assume correctly rounded
  binary32 square root and multiplication.

## Local frontend build

For a local macOS build, use a recent GNU Bison, Flex, pkg-config, the
SPIR-V headers and the Xcode SDK. The example uses Homebrew paths for
Bison and the installed SPIR-V headers. Start in a fresh build directory.
The executable needs no Vulkan device or Windows runtime.

```sh
mkdir -p .build
(
  set -eu
  cd .build
  curl -fL https://dl.winehq.org/vkd3d/source/vkd3d-1.19.tar.xz -o vkd3d-1.19.tar.xz
  curl -fL https://codeload.github.com/KhronosGroup/Vulkan-Headers/tar.gz/refs/tags/v1.3.290 -o vulkan-headers.tar.gz
  shasum -a 256 -c <<'HASHES'
034613605baab8ba84674f8d272cf22b5e86bc6bc03fc5728ef9bce07308baa6  vkd3d-1.19.tar.xz
f38a653bf93cab7a2a229a53d2d53b1cba9a2819e4c0a7de13c54085bde9bcf5  vulkan-headers.tar.gz
HASHES
  tar xf vkd3d-1.19.tar.xz
  tar xf vulkan-headers.tar.gz
  cd vkd3d-1.19
  ./configure --disable-tests --without-ncurses --disable-shared \
    SONAME_LIBVULKAN=libvulkan.1.dylib BISON="$(brew --prefix bison)/bin/bison" \
    CPPFLAGS="-I$PWD/../Vulkan-Headers-1.3.290/include -I$(brew --prefix)/include"
  make include/private/vkd3d_version.h
  make -j4 vkd3d-compiler
  ./vkd3d-compiler --version
)
```
