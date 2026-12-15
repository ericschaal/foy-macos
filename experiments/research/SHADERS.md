# Shader recompilation for Fountain of Youth

**Keep [dxbc-spirv](https://github.com/doitsujin/dxbc-spirv) → [SPIRV-Cross](https://github.com/KhronosGroup/SPIRV-Cross) as the independent reference for compute.** This combination compiled every compute program shipped outside Unity's two engine resource files. No original HLSL or reconstructed RDEF chunk was needed for that step. [The follow-up comparison](FRAMEWORKS.md) favors MetalPort for Unity integration because it also reconstructs binding metadata and serializes the payload.

## Local results

Steam build 26728037, Coop_1842, Unity 2022.3.7f1. I built the tools for ARM64 and used the Apple M5 Pro's runtime Metal compiler with language version 2.3. [Per-program results](shader-results.json) include identifiers, hashes, thread dimensions and changes. The test did not use an account or alter the game files.

| Check | Result |
|---|---|
| DXBC through dxbc-spirv, [spirv-val](https://github.com/KhronosGroup/SPIRV-Tools), then MSL generation | 126/126 compute records from 51 assets, 124 distinct DXBC hashes |
| Metal compile and compute pipeline creation before correction | 91/126 |
| Same test with the workgroup stride correction | **126/126** twice, with matching reports |
| Serialized thread counts within the device's reported per-pipeline limit | 126/126 |
| Vertex and fragment compile plus entry-point lookup | 12/12 sampled functions |

All 35 initial failures referenced an undeclared `gl_WorkGroupSize` in shared-memory initialization. These included 14 FFTCompute programs and 21 post-processing programs. The [pinned MSL emitter](https://github.com/KhronosGroup/SPIRV-Cross/blob/41c2648c7d1d45b9c97922af2f6ad75e26802c29/spirv_msl.cpp#L21676) emits a product of the three dimensions. The probe resolves the SPIR-V LocalSizeId constants for each compute program, checks them against Unity's threadGroupSize, then substitutes the fixed product only where that declaration is missing. This workaround is specific to these fixed-size kernels and tool versions.

The graphics sample took the first available vertex and fragment entries for UI/Default, Nature/SpeedTree8, GPUInstancer/Islander/Vegetation V2, Crest/Ocean, MegaSplat/Terrain and Standard (Specular setup). These were compiled separately. The sample gives no coverage estimate for the remaining variants. No render pipelines were linked. A later standalone test dispatched three compute kernels on the GPU.

## The next test that matters

The [dxbc-spirv CLI](https://github.com/doitsujin/dxbc-spirv#compiler) is intended for validation. Its [default mapping](https://github.com/doitsujin/dxbc-spirv/blob/2ecf5bc90a18faf8ed54d2e54f5bb973fdfc445f/spirv/spirv_mapping.cpp) assigns sequential binding numbers. Unity expects its own names, indices, buffer sizes and entry points. Two observations from the generated MSL illustrate the work left.

1. **Crest QueryDisplacements, object 8848.** The two D3D texture slots 2 and 3 became Metal texture slots 0 and 1. The input positions, cascade data and output displacements occupy Metal buffers 1, 2 and 3 alongside constants in buffer 0. Build an explicit mapping using the serialized names and the translator's reflection. Run a flat-water fixture, then compare nonzero wave inputs and readbacks to a Windows reference before testing a raft online.
2. **GPU Instancer visibility, object 8847.** The first LOD kernel has an extra Metal buffer for the append counter. Verify counter reset, indirect draw counts and the 512-thread dispatch size. A successful pipeline alone cannot reveal an omitted counter or a mismatch with the managed Metal preset.

Compare one known shader from a matched Unity Metal build to establish the required serialized wrapper. Then test the same kernels inside the player. For graphics, compare the cost of adapting SPIRV-Cross resource and vertex layouts against the [existing HLSLcc repacker](https://github.com/Andreansx/casualties-unknown-apple-silicon/blob/main/tools/rewrap/inject_custom_metal2.py). Keep the original Photon assemblies and verify both host directions after the rendering checks.

## Other GitHub projects screened

| Project | Where it can save work | Limitation for this game |
|---|---|---|
| [ShaderRipper](https://github.com/StArraySharp/ShaderRipper) | Reconstructs ShaderLab, HLSL and Unity compute files. Its [constant-buffer recovery](https://github.com/StArraySharp/ShaderRipper/blob/ac195ce1bfa73bdb93872570a0f0d7e9058be053/src/ShaderRipper.Plugin.Compute/ComputeBufferReflection.cs) is useful for diagnosing layouts. | [Base variant only](https://github.com/StArraySharp/ShaderRipper/blob/ac195ce1bfa73bdb93872570a0f0d7e9058be053/README.md#limitations) for compute. This build has two programs for CrestFillMaskArtefacts, so retain both explicitly. |
| [DXBCSandbox](https://github.com/Tomoeko/DXBCSandbox) | Independent low-level reconstruction and compiler comparison. Documents the 2022.3.6f1 player shader layout. | Compute reconstruction is experimental. Its verified Unity setup targets 2021.3.35f1. |
| [PortMaster Unity Toolkit](https://github.com/Producdevity/portmaster-unity-toolkit) | Unity 2022.3 data conversion and a desktop-D3D11-to-mobile HLSLcc workflow. Look here for asset handling and version differences. | Its Android/OpenGL ES output needs a separate Metal backend. |
| [DXMT / airconv](https://github.com/3Shain/dxmt/blob/main/src/airconv/airconv_public.h) | Direct SM5 translation and reflection. Useful independent reference for D3D behavior and Wine testing. | Tied to [DXMT's graphics runtime](https://github.com/3Shain/dxmt). A native Unity player still requires its own asset layout. |
| [unify](https://github.com/0xf4b1/unify#shader-object-extraction) | Scripts for matching and replacing stock shader objects from a compatible build. | Targets Linux and depends on suitable replacement shaders. |
| [exyorha/dxbc](https://github.com/exyorha/dxbc) | An older standalone DXVK-derived DXBC-to-SPIR-V option. | Lower priority given the measured results from dxbc-spirv. |

Only the primary toolchain was built and tested against this game. The other entries are research leads.

## Reproduce the unmodified SPIR-V path

The [Python probe](probe_shaders.py) uses UnityPy 1.25.4 and lz4. The [Metal checker](check_metal.m) uses the system Metal framework. Scratch folders contain derived shader files and should remain local. The checked-in report contains metadata only. From the workspace, with the Python environment described in [PORTING.md](PORTING.md) active, CMake, Ninja, [SPIRV-Tools](https://github.com/KhronosGroup/SPIRV-Tools) and a working Xcode SDK available, run the following.

```sh
python -m pip install meson==1.12.1
work=$(mktemp -d)
export SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
git clone https://github.com/doitsujin/dxbc-spirv.git "$work/dxbc"
git -C "$work/dxbc" checkout 2ecf5bc90a18faf8ed54d2e54f5bb973fdfc445f
git -C "$work/dxbc" submodule update --init submodules/spirv_headers
meson setup "$work/dxbc/build" "$work/dxbc" -Denable_tools=true
ninja -C "$work/dxbc/build"
git clone https://github.com/KhronosGroup/SPIRV-Cross.git "$work/cross"
git -C "$work/cross" checkout 41c2648c7d1d45b9c97922af2f6ad75e26802c29
cmake -S "$work/cross" -B "$work/cross/build" -G Ninja -DCMAKE_BUILD_TYPE=Debug \
  -DSPIRV_CROSS_ENABLE_TESTS=OFF -DSPIRV_CROSS_ENABLE_C_API=OFF
cmake --build "$work/cross/build" --target spirv-cross
export PATH="$work/dxbc/build/tools:$work/cross/build:$PATH"
clang -fobjc-arc -framework Metal -framework Foundation experiments/research/check_metal.m -o "$work/check-metal"
python experiments/research/probe_shaders.py "$work/compute"
"$work/check-metal" "$work/compute" > "$work/compute.json"
python experiments/research/probe_shaders.py --graphics "$work/graphics"
"$work/check-metal" "$work/graphics" > "$work/graphics.json"
```

The comparison probe now records undeclared workgroup sizes and preserves
the generated files exactly. The historical edited-source experiment remains
in Git history. The active [MetalPort pipeline](../../graphics/README.md) lowers
the original DXBC in the compiler and validates the serialized Metal output.
