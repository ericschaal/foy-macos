# Metal graphics and compute conversion

This builds the shader overlay for the Unity 2022.3.7f1 Windows data in
`game/Survival Fountain of Youth_Data`. It reads the local files, writes to
`.build/graphics`, and leaves the original installation alone. The overlay contains
game data and belongs on the local machine. The graphics build never starts the
game or Steam. App assembly separately installs Unity's macOS default resources.

## Reproduce the build

Use an Apple Silicon Mac with a working Metal device, Xcode or its command line
tools, Python 3.13, CMake, Ninja, Git, Make, curl, tar and patch. The first run
fetches source dependencies and Python packages. From the repository root run

```sh
sh graphics/build.sh
```

The script creates a private virtual environment and installs UnityPy 1.25.4 and
lz4 4.4.5. If a Python interpreter with these packages is already available,
set `PYTHON` to its absolute path. If `dxbc_disasm` is on `PATH`, the script
uses it. Otherwise it builds the revision listed below using Meson and Ninja.
With several Xcodes installed, select the matching compiler and SDK together.
This build used

```sh
export DEVELOPER_DIR=/Applications/Xcode-26.6.0.app/Contents/Developer
export SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
sh graphics/build.sh
```

The verified environment had Xcode 26.6 (17F113), macOS SDK 26.5, Apple Clang
21.0.0, Python 3.13.18, CMake 4.5.1, Meson 1.12.1 and Ninja 1.13.2. The shader
checker uses the system Metal framework. It needs access to a GPU.

## What goes into the overlay

1. `translate.py` inventories loose `*.assets` files and
   `Resources/unity_builtin_extra`. MetalPort reconstructs stripped reflection
   data and converts unique D3D11 vertex and fragment programs with HLSLcc.
2. `stage.py` adds Metal graphics and compute variants. It appends replacement
   objects and patches only their offsets, sizes and the serialized file size.
   It reopens each staged file, checks object IDs and types, compares unmodified
   objects byte for byte and exports the actual packed Metal source by SHA-256.
3. `test_staging.py` checks platform tables, the array blit, compute counters,
   resource slots and threadgroup dimensions. To rerun after staging, use
   `.build/graphics/venv/bin/python graphics/test_staging.py -v` or the same
   interpreter provided through `PYTHON`.
4. `check.m` compiles every distinct packed program using Metal Shading Language
   2.3, verifies entry points, creates compute pipelines and checks static
   threadgroup memory. `publish.py` verifies original and staged file hashes and
   matches the full set of packaged source digests to successful compiler results
   before copying the files to `.build/graphics/overlay`.

The app builder consumes the overlay relative to the game's data folder and
`.build/graphics/coverage.json`. Diagnostic files in the same build directory
include `index.json`, `translation-failures.json`, `staging.json`,
`msl/sources.json` and `validation.ndjson`. A later build may leave cached
programs in `msl/`. Only the manifest identifies the current set.

## Optional pipeline linking

After building the overlay, run `python graphics/links.py` with the graphics
Python environment. It samples 3,769 synthetic triangle pipeline descriptors
with emphasis on island graphics, including multiple camera color formats for
Light Streaks. Use `python graphics/links.py --all` for all 27,033 matched
requests. The job list and result rows are `.build/graphics/link-requests.json`
and `.build/graphics/link-report.ndjson`. To separate preparation from GPU
access, pass `--prepare-only` and run `./check-links > link-report.ndjson`
from `.build/graphics`.

The test pairs stages within each pass by hardware tier and shared keywords,
selecting one vertex program per matching output interface. Three fragment
entries in the original `Particles/Standard Surface` data have no exact shared
keyword match. The test reports and skips these pairs. It does compile those
fragments individually during the regular build. This test exercises linking
with synthetic attribute layouts and target formats. It does not submit draws.

## Game-specific changes

* **Compute counters.** `probe_metalport.recover_counters` reads DXBC allocation
  and consumption instructions to restore counter-bearing structured UAVs in
  reflection data. The build checks kernel indices, keyword tables, dimensions
  and the counter buffer indices in the packed MSL.
* **Shared textures and buffers.** Metal assigns buffers and textures to
  different slot spaces. `bindings.py` expands shared resources into per-variant
  tables where this affects a pass, including Crest ocean rendering. It verifies
  reflected slots against shared and per-variant bindings after serialization.
* **Shared constants.** A D3D scalar can occupy the fourth lane of a three-float
  vector. For affected sky and foliage passes the converter includes shared
  fields in MetalPort's register allocation and limits rewrites to the verified
  `$Globals` buffer at `cb0`. It rejects unresolved overlaps.
* **Crest constants.** The ocean, underwater and two wave interaction shaders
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
* **Array blit.** Built-in object 15312 has two implementations. The SM5 vertex
  pass writes the destination array layer directly, which HLSLcc translates to
  `render_target_array_index`. Its SM4 geometry fallback stays D3D-only. The
  tests compare the fallback and original D3D bytecode to the supplied data.
* **Light Streaks.** The luminance pass uses the camera's color format. Metal
  rejected its RGB-only fragment output on RGBA targets. The conversion retains
  its RGB calculations and passes through the sampled alpha. The corrected pass
  linked on RGBA16Float, RG11B10Float, BGRA8Unorm and RGBA8Unorm.

## Measured coverage

On the inspected build, 13 files contain 341 graphics shaders with programs,
three stripped shader tables and 51 compute shaders. The build produced
20,586 vertex entries, 34,546 fragment entries and 126 compute records. All
25,523 distinct packed Metal sources passed compilation on an M5 Pro, including
4,094 vertex, 21,305 fragment and 124 compute programs. It checked 158,409
unchanged objects byte for byte.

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
| [dxbc-spirv](https://github.com/doitsujin/dxbc-spirv/tree/2ecf5bc90a18faf8ed54d2e54f5bb973fdfc445f) | `2ecf5bc90a18faf8ed54d2e54f5bb973fdfc445f`, MIT, Philip Rebohle. Only its disassembler is needed |
| [SPIRV-Headers](https://github.com/KhronosGroup/SPIRV-Headers/tree/c8ad050fcb29e42a2f57d9f59e97488f465c436d) | `c8ad050fcb29e42a2f57d9f59e97488f465c436d`, Khronos Group license in the submodule |
| [UnityPy](https://github.com/K0lb3/UnityPy) and [python-lz4](https://github.com/python-lz4/python-lz4) | 1.25.4 (MIT) and 4.4.5 (BSD-3-Clause) |

MetalPort builds the graphics and compute translators separately with different
patches to HLSLcc. The upstream checkout retains `LICENSE`,
`THIRD-PARTY-NOTICES.md` and `tools/shaderconv-LICENSE.txt`. The project stores
local dependency checkouts, translated assets and intermediate source under
`.build/`.
