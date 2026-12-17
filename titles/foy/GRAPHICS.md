# Metal graphics and compute conversion

The [converter](../../README.md#convert) builds the shader overlay for the selected
Unity 2022.3.7f1 Windows installation. The [Rust workspace](../../compiler/README.md)
builds a private overlay on the destination volume and removes it after
assembly. The Windows installation stays untouched. The overlay contains
game data and belongs on the local machine. The graphics build never starts the
game or Steam. App assembly separately installs Unity's macOS default resources.

## What is compiled and cached

The converter translates DXBC into Metal Shading Language ahead of time.
The Unity assets contain Metal source. [Compiler checks](../../compiler/graphics/check.m) compile
25,522 distinct programs on the build Mac and the [link test](../../compiler/graphics/links.m)
creates 27,035 requested graphics pipelines with synthetic descriptors.
Those tests discard the libraries and pipeline objects after validation.
The app does not ship a `.metallib` or a Metal binary archive.

The [translation cache](../../compiler/crates/cli/src/cache.rs) defaults to
`.build/unity-mac/cache/`. Each compressed record binds a typed job to its
output with a checksum. The key includes translator identity, bytecode,
relocation plan and sampler state. A damaged or misplaced record is a
cache miss. Cache writes are atomic. The installed player needs no access
to this directory.

The player creates its own pipelines for actual meshes and render targets.
[Metal's automatic shader cache](https://developer.apple.com/videos/play/wwdc2020/10615/)
can reuse compiled functions between launches. Cache retention and hits
are managed by Metal. An explicit archive would have to be attached to the
pipeline descriptors Unity creates. The supported player exposes no such
integration here. A completed warmup on an earlier launch is insufficient
evidence to skip preparation after a driver, hardware or content change.

### Optional startup and scene warmup

Enable **Warm up shaders** in the launcher or run `./foy fixes --prewarm`.
Disable with `./foy fixes --no-prewarm`. The setting applies at next launch.
On first use the game prepares the full list and shows progress. A
[completion record](../../runtime/native/README.md#first-launch-preparation)
selects shorter startup and scene budgets on repeat launches. A different
plan, shader payload, renderer, OS build or GPU model needs a new full pass.
Use `./foy play --prepare-shaders` with the game closed to force another one.
It opens the game. Plan for a long initial wait on a new Mac or driver.
The [source-built renderer](../../integrations/packages/postprocessing/README.md#shader-warmup)
uses Unity's [ShaderWarmup API](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/Experimental.Rendering.ShaderWarmup.html).
It includes vertex layouts, which the synthetic link checks cannot predict.
Unity's [shader loading guide](https://docs.unity3d.com/2022.3/Documentation/Manual/shader-loading.html)
explains why a warmup with different render state can still miss a pipeline.

The [plan builder](../../compiler/crates/unity/src/warmup/) scans all 17 scenes at conversion. It matches
the first compatible Metal subshader and same-tier vertex and fragment
programs against material keywords, shadow settings, scene lights and
serialized mesh channels. It follows each material's shader pointer to
the exact asset file and object. This matters because several different
objects share a name and support different keyword sets. Resolving by
name alone previously excluded 1,340 enabled material slots.

The converter adds 60 references to those original shader objects under
a dedicated resource path. It preserves all 9,780 existing keys and the
player's preload list. Unity can load just the shader for a particular
batch without opening levels or creating materials. Each row of the
version 2 plan contains a scene mask, pass type, expected name, vertex
layout, keywords and four-digit resource index. The player uses that
index to look up the shader and checks its name before submission.
The mask allows the player to retry relevant rows when an island loads.

The [installed app verifier](../../cli/src/verify.rs) follows all resource keys in
the converted player. It checks each requested pass and keyword set on
that specific Metal shader. In this build, 192 rows use a shader name
shared by multiple objects. For 107 of those rows another object with
the same name lacks the requested pass or keyword combination.

For Steam build 26728037 the 190,752-byte plan contains 1,702 rows
across 55 shader names. Of the 201,227 material slots on 183,975 stored
mesh renderers, 200,392 have at least one candidate. **99.59% describes
stored slots only.** A slot can have many passes and each draw can use
different keywords and render state.

| Renderer at build time | Slots with a candidate | Total slots |
| --- | ---: | ---: |
| Enabled | 193,425 | 194,197 |
| Disabled | 6,967 | 7,030 |

Scripts may enable renderers during play. A disabled renderer never
needs to be activated to inspect its data. Rows are ranked by the
number of enabled references first. Just 36 rows are exclusive to
initially disabled renderers and appear at the end of the list.

Inspect `warmup` in the output manifest for the plan digest, per-scene
counts, exclusions and pass breakdown. The [five-island viewer results](../../diagnostics/VIEWER.md#shader-warmup-tour)
document the original scene coverage. The [private host comparison](../../diagnostics/README.md#measuring-shader-warmup)
measured startup in the game.

| Excluded mesh material slots | Count |
| --- | ---: |
| Unassigned material or mesh | 815 |
| Additional vertex stream with an unsupported stride | 12 |
| Missing shader | 8 |

**Compressed meshes.** The supported layout is a static triangle mesh
with positions, normals, tangents and one or two two-component UV sets.
The converter checks the compressed vectors and UV flags before inferring
the layout. Two isolated tests, one using Metal and one without graphics,
compared the predicted channels, formats, offsets, vertex count and stride
with Unity's mesh APIs. All 44 matched. There were 27 meshes with a
48-byte stride and 17 with a 56-byte stride. They account for 13,712
slots. This analysis leaves every original mesh and shader intact.

**Why use parallel PSO creation?** The first offscreen validation generated two
nonfinite `TEXCOORD5` reports from instanced warmup draws. Repeating with
warmup disabled was clean. Re-enabling it reproduced both reports. The
affected vertex programs use the same normal transformation and spherical
harmonic calculations as the Windows bytecode. Unity zero-fills the
temporary vertex buffer used for warmup. Normalizing the resulting zero
normal can produce a nonfinite value in those lighting calculations.

Excluding instanced probe lighting fixed the short test. An expanded run
across all 1,451 island entries in that experimental list still produced
30 nonfinite interpolants. The player now requires Unity's
[parallel pipeline option](https://docs.unity3d.com/2022.3/Documentation/Manual/PlayerCommandLineArguments.html).
On this player it avoids the dummy draw. This lets the plan include all
99 instanced probe combinations without changing the translated code.

The pinned player skips pipeline creation for procedural and DOTS
instancing. Its parallel path uses the authored stride for stream zero
and assumes a default buffer for a second stream. The plan excludes
those cases. Normal draws still use the original shader variants, GPU
Instancer bindings and vertex data.

This is a mesh renderer plan. Skinned meshes, particles, scripts that
create materials, weather changes, UI, post effects and compute dispatches
can introduce additional work. Replacing the list with
[`Shader.WarmupAllShaders`](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/Shader.WarmupAllShaders.html)
would reach only currently loaded shaders and give up explicit layouts.

## Reproduce the build

```sh
make -C compiler
make -C compiler test-gpu
./foy convert "/path/to/Windows install" --launcher
./foy verify "/path/to/Windows install" --gpu --json
```

For shader work alone, use the [standalone compiler](../../compiler/README.md#commands).
The [post-processing integration](../../integrations/packages/postprocessing/profile.json)
supplies the shader capability tag for the shared TAA preview. The release checks compile all distinct programs and link all
matched pipeline requests using the local Metal device. Compiled libraries
and pipeline states remain local to the check.

## Local compiler forks

The [Rust frontend](../../compiler/crates/unity/src/) reads Unity assets and
Direct3D bytecode. Its plan drives the isolated [unity-hlslcc worker](../../compiler/graphics/translate.cpp).
The worker links [our HLSLcc fork](../../compiler/vendor/hlslcc/) directly for both graphics
and compute. Each call returns typed reflection and Metal Shading Language
(MSL) together. The worker and the Metal checkers go under `compiler/target/release/` and target arm64 with a
macOS 11 deployment target. The deployment target applies to these tools.

Before compiling a graphics program, [the layout planner](../../compiler/crates/unity/src/layout.rs)
examines both stages and all variants of its pass. It expands shared parameter
tables where necessary, reserves occupied registers, then generates a Metal
parameter table and a list of D3D buffer, register and lane locations to move.
It rejects ambiguous buffer slots and incompatible reuse of the same program.
Unity-owned constant buffers keep their native layouts.

[HLSLcc's operand translator](../../compiler/vendor/hlslcc/src/toMetalOperand.cpp) uses
the plan when reading a register, before applying swizzles and type conversions.
The [declaration emitter](../../compiler/vendor/hlslcc/src/toMetalDeclaration.cpp) reports
each resource's D3D register and actual Metal slot through reflection callbacks.
[The packer](../../compiler/crates/unity/src/graphics/pack.rs) writes these bindings to the
Unity parameter tables. This keeps register allocation in the compiler and
avoids editing generated MSL. The graphics cache key includes the compiler
identity, bytecode, relocation plan and sorted inline sampler states.

## Masked volume effects

A screen-space lighting filter tests the ocean mask and depth. Its original
fragment discards pixels outside the volume. The converted pass writes
into a new destination. A discard leaves those pixels unwritten. The
original scene is still available in `_MainTex`, but no previous destination
value is guaranteed. Unity documents the [source of a blit](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/Graphics.Blit.html)
and the [undefined contents of temporary render textures](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/RenderTexture.GetTemporary.html).
The M5 test saw black at this stage. Other devices can show different
contents. This is a plausible explanation for the reported M1 artifacts,
pending a test on that hardware.

[The volume filter rule](../../compiler/crates/unity/src/volume.rs)
matches the pass structure and data flow. It requires a single unblended
full-color pass, unchanged screen coordinates, ordinary floating-point
textures, one mask decision and a final `source.rgb * volume.a + volume.rgb`
composite. The compiler saves the mask decision, evaluates both texture
reads unconditionally and selects the original source RGBA for excluded
pixels. This keeps derivatives valid and preserves the existing lighting
calculation everywhere else.

The rule changes only in-memory input to the Metal translator. It uses no
shader name, object ID or program hash, and leaves original D3D blobs intact.
One of 344 graphics shader objects qualified in the original comparison.
See the [camera comparison](../../diagnostics/README.md#underwater-camera)
for actual frame results.

## Choosing Metal passes

[The pass selector](../../compiler/crates/unity/src/passes.rs) checks the
stage masks and DXBC input and output signatures. Metal can use a vertex
shader to choose a render target array layer. Some D3D builds also contain a
geometry pass that adds that layer index to the same vertex outputs.

The converter keeps such a geometry pass D3D-only when a complete alternative
subshader has matching tags, LOD, render state, hardware tiers, keywords and
stage interfaces. It checks that HLSLcc emits `render_target_array_index` for
the direct vertex implementation. A missing alternative or an unsupported
stage fails the build. Every supported pass, including those in a subshader
that also contains geometry, still goes through normal compilation, resource
reflection and validation. Shared programs stay available to all their users.

The selection uses no asset names, path IDs, fixed program indices or
game-specific bytecode hashes. The [pass selector](../../compiler/crates/unity/src/passes.rs)
compares the alternatives before the compiler deduplicates programs.

## What goes into the overlay

1. The [planner](../../compiler/crates/unity/src/prepare.rs) inventories the
   loose shader assets, validates class layouts and resolves the original
   shader variants. The renderer and compute paths share the job scheduler.
2. The [overlay writer](../../compiler/crates/unity/src/overlay.rs) adds
   Metal variants and preserves Windows data, object identities and
   unrelated serialized bytes. An ambiguous slot or unsupported stage
   stops conversion.
3. [Readback](../../compiler/crates/unity/src/readback.rs) verifies all
   placements. After changes to other objects in shared files, the
   [packager](../../compiler/crates/cli/src/bundle.rs) checks the shader
   objects again and records the final digests in the signed app.

## Pipeline linking

`./foy convert` runs the full link check before installing the game.
`./foy verify --gpu` rechecks the signed player using the original input.
The [link planner](../../compiler/crates/unity/src/pipelines.rs) includes
the single-color layouts for [shared TAA](../../integrations/packages/postprocessing/README.md#shared-temporal-color).

The checker and linker [verify source bytes](../../compiler/graphics/metal_source.h) against the
requested SHA-256 before compilation. The linker reuses recently compiled
functions on the same device within one invocation. It still creates every
requested pipeline, including distinct color formats. The converter requires
one success per job and checks each result against the SHA-256 of the entire
request file. The temporary descriptors and compiled objects stay outside the app.

With the same binary and a warmed Metal cache, four runs per configuration
on the M5 Pro took a median 3.43 seconds without function reuse and 2.62
seconds with it. Peak resident memory rose by about 14 MiB. A cold link
step can take much longer. These measurements cover the linker alone.

The test pairs stages within each pass by hardware tier and shared keywords,
selecting one vertex program per matching output interface. It reads the packed
vertex header to select a point pipeline for point-size outputs and a triangle
pipeline otherwise. The test uses synthetic attribute layouts and target
formats. It does not submit draws.

Three forward fragment entries in the original `Particles/Standard Surface`
data have no exact vertex match for procedural instancing, a normal map and
directional lighting together. The test reports and skips those pairs. The
regular build compiles their individual shaders. A separate Metal check found
13 compatible vertex variants per fragment. The existing normal-mapped
billboard variants link, but lack per-instance transforms. The procedural
variants without a normal map lack the required varyings. All 73 serialized
particle renderer references to normal-mapped materials on this shader use
billboards. Runtime changes to mesh instancing remain unverified. The
conversion preserves the original keyword sets.

## Results on this build

* **Compute counters.** [DXBC reflection](../../compiler/crates/unity/src/d3d/)
  walks the instruction stream to find counter declarations, allocations and
  consumption. It restores the counter flag for structured buffers even when
  Unity stripped the original reflection data. The build checks kernel indices,
  keyword tables, dimensions and counter buffer indices in the packed MSL.
* **Shared textures and buffers.** Metal assigns buffers and textures to
  different slot spaces. The planner expands 55 shared resource entries,
  including Crest ocean rendering. The Rust reader verifies the packed slots
  against shared and per-variant bindings after serialization.
* **Inline samplers.** The inspected Unity Metal player does no work in
  `GfxDevice::SetSamplers`. The Rust planner passes the filter, address modes
  and comparison state from Unity's shared and per-variant records into
  DXBC reflection. HLSLcc emits Metal `constexpr sampler` declarations.
  The packer retains the D3D descriptors, removes the corresponding Metal
  records and remaps samplers associated with textures to their actual
  Metal slots. A shared D3D program can have several compiled Metal versions
  if its variants require different sampler states. Unsupported anisotropy
  and mirror-once modes fail conversion explicitly.

  The inspected graphics data has 250 inline sampler bindings across 248
  stage entries in 18 shaders, including ocean displacement and terrain.
  These comprise 247 bilinear clamp, two bilinear repeat and one point
  clamp binding. The [GPU regression](../../compiler/graphics/tests/sampler_readback.m)
  draws a one-pixel point for each translated shader using a two-by-two
  texture and a separate mip. It checks nearest, bilinear and trilinear
  filtering, clamp, repeat, mirror and independent axis addressing without
  binding a runtime sampler. It allows one RGBA8 step of rounding per channel.

  Hardware interpolation has finite precision. A separate M5 Pro measurement
  found bilinear weights changing in steps of 1/256 near a texel boundary.
  At grazing angles a steep displacement pattern can still expose isolated
  pixels along otherwise overlapping tile edges. The regression checks colors
  without assuming the same interpolation precision on other GPUs.
* **Shared constants.** A D3D scalar can occupy the fourth lane of a three-float
  vector. On Metal the vector upload can overwrite that scalar. The planner
  moves 1,621 scalar entries in `$Globals`, including sky and foliage variants.
* **Named constant buffers.** The ocean, underwater and two wave interaction shaders
  have 40 affected scalar entries in `CrestPerFrame`, `CrestInputsPerMaterial`
  and `CrestPerOceanInput`. The conversion reserves the full upload footprint
  across both stages, moves each affected scalar into a free register, and
  retargets the corresponding Metal reads. Tests compare all Unity-owned
  constant buffer layouts in these passes with their D3D layouts. A controlled
  scene comparison confirmed that changing the ocean's specular intensity
  affects reflections after this correction.
* **Stripped shaders.** Three objects have no D3D programs. They retain their
  names, parsed passes and fallback data, with corresponding zero-entry Metal
  tables so Unity can load the platform. No shader code is invented.
* **Array rendering.** One subshader had an equivalent vertex implementation
  for its geometry pass. Both original D3D variants remain available.
* **RGB fragment outputs.** One luminance pass uses the camera's color format.
  Metal rejected its RGB-only fragment output on RGBA targets. HLSLcc retains the
  RGB calculations and supplies an opaque alpha for the missing fourth channel.
  The linker test checks RGBA16Float, RG11B10Float, BGRA8Unorm and RGBA8Unorm.
* **Point draws.** DXBC omits the draw topology. For a vertex program with
  no inputs and only a position output, the driver enables HLSLcc's one-pixel
  point size. This matches the D3D11 point-list default. Existing `PSIZE`
  outputs keep their authored value. The compiler reflects both cases, and
  the packer clears bit zero of Metal header word 9 when a point size is
  present. Unity 2022 checks this inverted flag before a point draw.
  One vertex program qualified in this build.
* **Zero vertex normals.** Opposing faces can cancel when a simulation
  rebuilds normals. The viewer observed zero-length normals on a live
  renderer, and Metal reported nonfinite lighting interpolants. HLSLcc
  checks for a `NORMAL` input or a normal transformed by three matrix
  rows, followed by a self-dot, reciprocal square root and multiplication
  by the same components. The single-use scalar chain must be unambiguous.
  At exactly zero it selects one before the reciprocal, keeping the zero
  vector finite. All positive lengths use their original value. The rule
  added one check to each of 1,221 vertex programs in this build.
* **Random write targets.** The player supplies
  [graphics random write buffers](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/Rendering.CommandBuffer.SetRandomWriteTarget.html)
  to the Metal fragment stage. A Windows pass used a vertex store with
  an inputless point and a constant color. The [stage planner](../../compiler/crates/unity/src/point.rs)
  moves deterministic stores and their uniform inputs into the fragment
  program before HLSLcc translation. It preserves the point's clip position
  and color and keeps the original D3D programs intact. It rejects ambiguous
  stage pairings, counters, atomics and unsupported interfaces. Reflection
  and readback check the original target number against the fragment slot.
  The synthetic Metal regression checks indexed records, guard regions,
  even and odd targets, and depth rejection. Testing the converted game
  pair separately on the M5 Pro verified 21,168 words in 252 draws.
* **Structured buffer indexing.** Metal validation caught reads at offsets
  of −32 and −64 bytes when the ocean simulation changed detail levels
  after a camera cut. D3D11 specifies a zero result for an out-of-range
  [record load](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld-structured--sm5---asm-)
  and discards an out-of-range [record store](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/store-structured--sm5---asm-).
  The HLSLcc backend tests the unsigned index against the
  [D3D11 maximum of 2²⁷ elements](https://learn.microsoft.com/en-us/windows/win32/direct3d11/overviews-direct3d-11-resources-limits).
  The test covers negative indices and any other index that is invalid
  for every D3D11 buffer. A conditional expression avoids dereferencing an
  invalid address. The player supplies no view length in this interface.
  An out-of-range positive index below that limit can still fail against
  a shorter buffer. The guard does not change byte offsets within a record,
  raw buffers, atomics or threadgroup storage.
  The [Metal readback test](../../compiler/graphics/tests/storage_readback.mm)
  exercises records 0 and 1, −1, −2 and 2²⁷. It requires exact float bits
  on all four channels and distinguishes a zero result from an absent
  fragment. Guard words on both sides detect unintended writes.

## Measured coverage

On the inspected build, 13 files contain 341 graphics shaders with programs,
three stripped shader tables and 51 compute shaders. The build produced
20,586 vertex entries, 34,546 fragment entries and 126 compute records. All
25,522 distinct packed Metal sources passed compilation on an M5 Pro, including
4,094 vertex, 21,304 fragment and 124 compute programs. The build checked
158,409 unchanged objects byte for byte.

On the same Mac, all 27,035 synthetic render pipelines linked successfully
across 328 shader names, including one point pipeline and 27,034 triangle
pipelines. The archived prototype results include 76 MetalPort regressions.
Current tests exercise the Rust frontend, the shared native translator and
the real Metal compiler with synthetic inputs. Full app verification
adds shader readback and native GPU dispatch checks.

The M1 belongs to [Apple GPU family 7](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).
The checks cover the family limits for vertex attributes, buffer, texture and
sampler slots, 1,024 threads per threadgroup and 32 KiB of threadgroup memory.
The largest supplied threadgroup has 512 threads. Running an island scene on an
actual M1 is still required to assess rendering, memory pressure and frame time.
Shader compilation alone cannot verify the rendered image or network play.

## Sources and credits

| Component | Revision and license |
|---|---|
| [MetalPort 0.7.0](https://github.com/zeriaxdev/metalport/tree/b1c006bd5b59985a47bb9a93dc695355236e9b2b) | `b1c006bd5b59985a47bb9a93dc695355236e9b2b`, MIT, zeriaxdev |
| [Unity HLSLcc](https://github.com/Unity-Technologies/HLSLcc/tree/3ea1fcd6bd0ac445bc078de0bf32f0950188577b) | `3ea1fcd6bd0ac445bc078de0bf32f0950188577b`, MIT-style, James Jones and Unity Technologies, with BSD-style bstring by Paul Hsieh |
| [ror2-silicon-macos](https://github.com/wisnuub/ror2-silicon-macos/tree/9c403754aa786c34465fba389719b703bc492070) | `9c403754aa786c34465fba389719b703bc492070`, MIT, wisnuub. MetalPort adapts its reflection and compute helpers |
| [Rust workspace](../../compiler/Cargo.lock) | Locked versions of rabex, dxbc, LZ4 and the supporting crates |

The revisions above identify upstream sources. Local changes are tracked under
`compiler/vendor/` from the import in `2912079`. See the [HLSLcc license](../../compiler/vendor/hlslcc/license.txt),
[MetalPort license](../../compiler/notices/MetalPort-MIT.txt), [upstream notices](../../compiler/notices/MetalPort-upstream.md)
and [compute helper license](../../compiler/notices/shaderconv-LICENSE.txt).
The full Git checkout keeps the early measurements under `experiments/research/`.
