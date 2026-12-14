# GitHub framework comparison for Fountain of Youth

Tested on Steam build 26728037, Coop_1842, Unity 2022.3.7f1, on an Apple M5 Pro.

**Use [MetalPort](https://github.com/zeriaxdev/metalport) as the starting point for the native Unity port.** Its main advantage is that it builds the Unity compute asset around the translated program. It preserves kernel lookup tables, assigns Metal resource slots and rebuilds per-kernel constants. We previously had a working compiler and would have had to write those parts ourselves. Keep [the SPIR-V path](SHADERS.md) as an independent comparison and use its DXBC disassembler to correct a gap in MetalPort.

Use specific components from the MIT-licensed toolkit. The full default command still has blockers for this game. The Mac player runs the supplied managed assemblies through ARM64 Mono with JIT. For a strict no-JIT experiment, evaluate DAISY separately.

## What worked locally

| Test | Result |
|---|---|
| [SPIRV-Reflect](https://github.com/KhronosGroup/SPIRV-Reflect) on the first translation route | Workgroup sizes agreed with Unity for 126/126 programs. 624 descriptor bindings, including 10 counter bindings across six programs. |
| [MetalPort compute converter](https://github.com/zeriaxdev/metalport/blob/b1c006bd5b59985a47bb9a93dc695355236e9b2b/tools/compute_support.py) | All 51 game compute assets serialized and read back in memory. All 126 records preserved kernel mappings, thread sizes and embedded Metal source through this round trip. |
| Upstream translation, independent Metal 2.3 compiler and pipeline check | 120/126 passed. All six failures referenced undeclared GPU Instancer counters. |
| With [counter recovery](probe_metalport.py) | **126/126 passed.** Exactly six Metal source files changed and the 10 counter slot declarations agreed with the serialized binding values. |
| [Standalone Metal dispatch](check_visibility.mm) of three visibility kernels through both routes | **6/6 passed.** Each dispatch used 1,031 synthetic inputs, three groups of 512 threads, and a CPU calculation of expected counters and index sets. The unused region of each output buffer remained untouched. |

[Results and binding slots](metalport-results.json) cover object-level serialization and standalone Metal. There was no Unity launch, Windows GPU comparison, frame rendering or live multiplayer test. The tests used the supplied game files read-only. No Steam configuration, accounts or saves were touched.

### Why the counter fix works

The [upstream RDEF builder](https://github.com/zeriaxdev/metalport/blob/b1c006bd5b59985a47bb9a93dc695355236e9b2b/tools/compute_shader/rdef.py#L157-L158) describes structured output buffers as ordinary read/write buffers. The shader code still increments or decrements a counter. The Metal compiler then sees a reference to a missing variable.

The probe finds the affected registers from the DXBC allocation and consumption instructions and sets the counter-bearing type in the temporary reflection data. [Unity HLSLcc](https://github.com/Unity-Technologies/HLSLcc/blob/3ea1fcd6bd0ac445bc078de0bf32f0950188577b/src/toMetal.cpp) allocates the extra Metal slot and includes its index in the reflected binding. The fixture checks one, two and three output counters for object 8847. The buffer-to-texture and Vulkan-named variants compiled but were not dispatched. The correction targets this build's Shader Model 5.0 records and the pinned disassembler output.

### What still blocks an end-to-end port

1. **Engine resources.** MetalPort's stock scan rejects two records. Object 600 in `Resources/unity default resources` has no supported source for the foveated texture compute shader. Object 15312 in `Resources/unity_builtin_extra` uses a geometry stage for a VR blit. Both are outside the 51 game compute assets. Compare with a matching Mac build and preserve IDs and references. [Unity documents that unity_builtin_extra includes project-selected shaders](https://github.com/Unity-Technologies/UnityDataTools/blob/main/Documentation/playerbuild-format.md). Replacing it wholesale could discard required content.
2. **Graphics coverage.** The scan queued 28,819 distinct D3D vertex/fragment bytecode hashes over the entire scanned build, including engine resources. This is a different count from the 35,140 game stage entries, which include repeated variants. Only the earlier 12 graphics samples have been compiled here. Compare stock, terrain and instanced passes in the player before bulk conversion.
3. **Steam and Photon.** [MetalPort's native library selector](https://github.com/zeriaxdev/metalport/blob/b1c006bd5b59985a47bb9a93dc695355236e9b2b/tools/natives.py) looks for SteamInternal_SteamAPI_Init. The tagged Steamworks.NET 20.1.0 ARM64 library checked here exposes SteamAPI_Init and lacks that newer export. Build the matching Mac wrapper and use the real Steam client. Keep the existing Photon assemblies and settings. The project's [R.E.P.O. report](https://github.com/zeriaxdev/metalport/blob/main/docs/FEATURES.md) records hosting with Steam and Photon. It does not establish a successful join in Fountain of Youth.
4. **In-player verification.** Apply [targeted asset replacement](https://github.com/zeriaxdev/metalport/blob/main/tools/inject_inplace.py) only to a separate local copy and compare every unaffected object's bytes. The [pipeline notes](https://github.com/zeriaxdev/metalport/blob/main/docs/PIPELINE.md) report Photon and animation issues after whole-file reserialization in another title. Check vegetation counts and Crest QueryDisplacements readback in Unity. Then run [the two-way co-op acceptance tests](PORTING.md) including raft motion, island transitions and save/rejoin.

## Static recompilation candidates

| Project | Decision for this build |
|---|---|
| [DAISY 1.3](https://github.com/nullmoth/daisy/releases/tag/v1.3) | Strongest zero-JIT candidate found. It provides [Unity Mono AOT](https://github.com/nullmoth/daisy/blob/ad7f83d2211cc0b3f91a06b75d45bbc4fe5d2886/tools/unity_aot.sh) and a [Steam bridge](https://github.com/nullmoth/daisy/blob/ad7f83d2211cc0b3f91a06b75d45bbc4fe5d2886/w64/steamcore.h). Its [noncommercial license](https://github.com/nullmoth/daisy/blob/main/LICENSE) restricts reuse. Its [D3D11 setter](https://github.com/nullmoth/daisy/blob/ad7f83d2211cc0b3f91a06b75d45bbc4fe5d2886/w64/d3d11.m#L355) ignores initial counter values, relevant to these vegetation kernels. [PR 58](https://github.com/nullmoth/daisy/pull/58) for Unity 2022.3 random-write textures was open when checked. Test these before investing in AOT. |
| [NightSight Recomp-Framework](https://github.com/NightSightProductions/Recomp-Framework) | MIT, 64-bit Windows support and a [DXMT integration](https://github.com/NightSightProductions/Recomp-Framework/blob/main/win64/runtime/optional/d3d11_dxmt.c). No verified route for this Unity Mono runtime. The [Steam implementation](https://github.com/NightSightProductions/Recomp-Framework/blob/main/win64/runtime/steam.c) can report offline success, so require a real account and room test. |
| [Apple Silicon Port Factory](https://github.com/mweinbach/apple-silicon-port-factory) | Experimental PE64 loader and translator with cached and linked ARM64 code. Useful for studying Windows runtime coverage. A precompiled engine still leaves Unity's managed runtime, Steam and plug-ins to validate. |
| [x64-mac-recomp](https://github.com/Zertrox123/x64-mac-recomp/blob/5f76c5296a36e8d0efbb30340a06618ef6553598/runtime/mono_bridge64.c#L137-L205) | A real Mono bridge, but a small registration surface compared with the export names visible in this Unity player. Static symbol counts alone cannot determine runtime coverage. |
| [Titanfall 2 Mac](https://github.com/rkutyna/titanfall2-mac) and [x86recomp](https://github.com/aplaino/x86recomp) | Useful examples of game-specific x64 translation. The first targets a single-player game with no network sockets. The second focuses on older graphics stacks. Neither demonstrates a complete Unity Mono and online path for this game. |

## Other reusable work

| Area | Projects and practical value |
|---|---|
| Unity player assembly | [MacLauncher](https://github.com/procrastinine/maclauncher/blob/master/docs/game-types/UNITY.md) provides version lookup, package extraction and a lightweight bundle layout. It routes D3D-only games to Windows runtimes. [unity-rearm](https://github.com/jacobfgrant/unity-rearm) audits ARM64 plug-ins and signing for existing Intel Mac Unity apps. [Unity's release API](https://services.api.unity.com/unity/editor/release/v1/releases?version=2022.3.7f1) lists revision b16b3b16c7a0. The official Mac Mono package responded to a metadata request. No player was installed. |
| Metal graphics packaging | [lom-dx2metal](https://github.com/li-yifei/lom-dx2metal) has Metal reflection, constant-buffer merging and a shader verification command. Its binary layout targets Unity 2020.3. [ror2-silicon-macos](https://github.com/wisnuub/ror2-silicon-macos) provided the [compute code MetalPort adapted](https://github.com/zeriaxdev/metalport/blob/main/tools/compute_shader/README.md). |
| Independent checks | [UnityAsset.NET](https://github.com/AXiX-official/UnityAsset.NET) can serve as a second reader for serialized objects. [MoltenVK's converter](https://github.com/KhronosGroup/MoltenVK/blob/main/MoltenVKShaderConverter/MoltenVKShaderConverter/SPIRVToMSLConverter.cpp#L275-L370) illustrates explicit resource remapping. If the SPIR-V route needs to own bindings, retain [dxbc-spirv's parent register and distinct counter type](https://github.com/doitsujin/dxbc-spirv/blob/2ecf5bc90a18faf8ed54d2e54f5bb973fdfc445f/spirv/spirv_builder.cpp#L4465-L4473). |
| GPU comparisons | [BasicCompute11](https://github.com/walbourn/directx-sdk-samples/blob/main/BasicCompute11/BasicCompute11.cpp) provides a Windows readback example. [LLGL](https://github.com/LukasBanana/LLGL) and [smol-compute](https://github.com/aras-p/smol-compute) support D3D11 and Metal. [Unity's NativeRenderingPlugin](https://github.com/Unity-Technologies/NativeRenderingPlugin/blob/master/PluginSource/source/Unity/IUnityGraphicsMetal.h) exposes Unity's Metal interfaces if an isolated compute pass needs native integration. |
| Co-op comparisons | [Risk2Mac](https://github.com/TsiFroviK/Risk2Mac/blob/main/docs/steam.md) reports a live Steam join, with the host OS unknown. [valheim-macos](https://github.com/timkurvers/valheim-macos) describes multiplayer and cloud-save pitfalls. [Steamworks.NET-Test](https://github.com/rlabrecque/Steamworks.NET-Test) provides callback examples. Neither game's networking is a substitute for testing the original Photon room. |

Only MetalPort, HLSLcc, the existing SPIR-V route and SPIRV-Reflect were exercised for these local shader checks. The other project assessments come from documentation or source review.

## Repeat the comparison

Use the Python and compiler setup in [SHADERS.md](SHADERS.md), including the matching `dxbc_disasm` on PATH. The following assumes the earlier `$work/compute` output exists. Both probes generate temporary local shader files. Use the same game build and inventory ordering for the visibility fixture.

```sh
git clone https://github.com/zeriaxdev/metalport.git "$work/metalport"
git -C "$work/metalport" checkout b1c006bd5b59985a47bb9a93dc695355236e9b2b
python probe_metalport.py "$work/metalport" "$work/mp"
clang -fobjc-arc -framework Metal -framework Foundation check_metal.m -o "$work/check-metal"
"$work/check-metal" "$work/mp" > "$work/mp.json"
clang++ -std=c++17 -fobjc-arc -framework Metal -framework Foundation check_visibility.mm -o "$work/check-visibility"
"$work/check-visibility" "$work/compute" "$work/mp"
```

The Python step uses MetalPort's pinned HLSLcc build, which downloads compiler source on first use. It separates conversion from Metal validation so the local checker can compile the exact serialized payload and create pipelines. Staging alone is not a pass. Run the Python step with `--baseline` and another new directory to reproduce the upstream counter failures. The correction is confined to the probe. No upstream repository was changed.
