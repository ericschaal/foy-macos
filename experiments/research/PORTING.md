# Survival: Fountain of Youth on Apple silicon

> **Historical feasibility study.** The native prototype has since reached
> a private online world. See [the current build and limitations](../../README.md)
> and [the co-op tests](../../diagnostics/README.md) for updated results.

## Recommendation

For the Steam files in this workspace, use **Unity’s ARM64 macOS player, the shipped Mono gameplay assemblies, and an offline conversion of the Direct3D shaders to Metal**. Keep the existing Steam and Photon services. The first milestone is a real Steam login and a private room shared with a stock Windows client, plus a small Metal test of ocean physics and vegetation. Defer the full shader conversion until those tests pass.

This plan produces a native ARM64 process. [Unity Mono](https://docs.unity3d.com/2022.3/Documentation/Manual/Mono.html) compiles managed code to ARM64 at runtime. It does **not** make a fully ahead-of-time compiled game. If zero JIT is mandatory, secure the original Unity project, package versions and platform SDKs from Odinsoft and build with [IL2CPP](https://docs.unity3d.com/2022.3/Documentation/Manual/IL2CPP.html) for [Apple silicon](https://docs.unity3d.com/2022.3/Documentation/Manual/macos-building.html). Access to that project would make a normal Mac build the preferred route even if JIT is acceptable. For a smaller request, ask for a same-build macOS Mono player with compiled Metal resources and native plug-ins. That could eliminate most of the reverse engineering.

**Framework comparison.** Start with [MetalPort's Unity compute packer plus the local counter fix](FRAMEWORKS.md). Keep [dxbc-spirv and SPIRV-Cross](SHADERS.md) as an independent comparison. Both routes created all 126 compute pipelines and passed standalone GPU tests for three vegetation kernels. The next test is to load those kernels and Crest's ocean queries through Unity's Mac player.

Only standalone shader tests ran. No game process was launched, account accessed or room joined. The supplied Windows installation is unchanged. The compatibility target assumed here is a Mac player joining **and hosting** with unmodified Windows Steam players on the same game build. The [store lists online co-op for up to four](https://store.steampowered.com/app/1967630/Survival_Fountain_of_Youth/).

## What the files establish

| Evidence | Implication |
|---|---|
| Steam app 1967630, build 26728037. The embedded build name is `Coop_1842`. | Record all three. The last one is what the game passes to Photon. |
| The 666,624-byte PE32+ launcher imports UnityPlayer.dll and KERNEL32.dll. UnityPlayer.dll is about 29 MiB. Both are x86-64. | Recompiling the launcher alone would still require the Windows engine, plug-ins and graphics stack. |
| Unity 2022.3.7f1, MonoBleedingEdge, 17 scenes. Assembly-CSharp.dll and both Photon client libraries have CLR flags 0x1 (IL only, no 32-bit requirement). No GameAssembly.dll or IL2CPP metadata directory. | The PE32 label on the game assembly does not imply a 32-bit CPU dependency. Keep the IL, serialization types, runtime initialization and asset references intact. |
| The build lists graphics API 2 and shader compiler 4, both Direct3D 11 in their respective Unity enums. No custom render pipeline is assigned. | Use the built-in render pipeline. Selecting Metal on the command line cannot generate the missing programs. |
| Outside the two engine resource files, all 299 Shader assets list only D3D11. They contain 18,850 vertex and 16,290 fragment entries, with no geometry, hull or domain entries. | These are serialized entries, potentially sharing programs. Cache conversion by bytecode **and** bindings, stage, keywords and compiler options. |
| All 51 game ComputeShader assets target D3D11 only. Their 125 kernel records contain 126 DXBC program records. None carries an RDEF reflection chunk. | Rebuild bindings from Unity's serialized metadata or compile matching shader source. A vertex/fragment converter alone cannot deliver gameplay. |
| The separate Resources directory has 51 Shader and 6 ComputeShader assets. Six shaders in unity default resources include Metal. All 45 in unity_builtin_extra are D3D11-only. | Obtain matching Mac engine resources. Check object IDs and references before replacing either file. The default resources file itself reports 2022.3.6f1, while the game files report 2022.3.7f1. |

[Build inventory](../../build-inventory.json) contains the hashes, scene list, native imports, asset names, object IDs, thread groups and counts. Its “game” category means outside the engine Resources directory, including bundled third-party and stock effects. Counts show what shipped, not how many variants run during play.

## Why Steam and Photon need separate tests

[ILSpy](https://github.com/icsharpcode/ILSpy) inspection of Assembly-CSharp.dll and references in the loader scene gave the following call paths.

* **Steam is required at startup.** `Platforms.SteamPlatform.Awake` checks packing and the library, calls `RestartAppIfNecessary`, then calls `SteamAPI.Init`. The app quits on relaunch or failed initialization. Update pumps callbacks. Steam supplies identity, persona, DLC and stats. The other store components in this build lack the active Steam implementation. Although EOS and Galaxy libraries ship, there is no evidence they provide the co-op transport.
* **Photon Realtime handles rooms and events.** `PhoGa.NetworkConnectionManager.MaintainConnection` assigns `AppSettings.AppVersion = BuildInfo.BuildName` just before `ConnectUsingSettings`. BuildInfo reads the trimmed `build_name` text asset. The manager joins a lobby, creates rooms and joins by name. `RoomListHelper` resolves codes via the lobby cache. Room properties include the code, visibility, cross-platform flag, host name and host readiness. The gameplay assembly references Photon event transmission and no Steam matchmaking or Steam networking types directly.
* **Preserve matchmaking inputs.** Keep the original Photon assemblies, serialized settings, region selection, exact game version, platform identity, event IDs, scene ordering and save types. Never set the version to the Mac bundle version or force a match with another patch. The [Photon Realtime guide](https://doc.photonengine.com/realtime/v5/matchmaking/matchmaking-and-lobby) explains how region, application identity and version separate players. Static analysis cannot establish live service availability.

The shipped wrapper is [Steamworks.NET 20.1.0](https://github.com/rlabrecque/Steamworks.NET/releases/tag/20.1.0), SDK 1.53a. I downloaded its tagged Mac library to temporary storage and inspected the ARM64 export table with nm. Of 930 distinct steam_api64 imports, **924 resolve by name on Windows and the same 924 on ARM64**. There are zero additional missing symbols. This tests names only. [The version’s packing definitions](https://github.com/rlabrecque/Steamworks.NET/blob/20.1.0/com.rlabrecque.steamworks.net/Runtime/Packsize.cs) differ between Windows and macOS. Build the matching managed wrapper for macOS with the same assembly identity and use its ARM64 native bundle. Renaming a DLL risks corrupt callbacks.

Use the real Mac Steam client with a licensed account and the [documented Steamworks development launch procedure](https://partner.steamgames.com/doc/sdk/api). Validate the expected app, user, callback delivery and owned DLC. A Windows-only Steam launch configuration may prevent relaunching the native app. If that blocks initialization, resolve the launch configuration with the publisher or use the Windows fallback. A simulated login or local room does not satisfy the requirement.

## Highest-risk gameplay test

**Water physics depends on the GPU.** The OceanRenderer objects in level5 and all five main island scenes point to `sharedassets5.assets` object 743, SettingsAnimWaves. Its serialized collision source is 2, which the shipped Crest assembly maps to ComputeShaderQueries. The game's Ocean class polls the collision provider. FloatingBody and ComplexFloatingBody consume the resulting probes. PhoGa.RaftSyncer distinguishes owners from remote players. A plausible water surface can still give incorrect buoyancy or replicated raft motion.

* Try [Crest’s built-in renderer source](https://github.com/wave-harmonic/crest) first. The shipped help URL points to 4.15 and tags 4.15, 4.15.1 and 4.15.2 exist. Compare kernel names, layouts and output against the shipped files before selecting a tag. The URL alone cannot establish the exact revision. [Crest documents the query mechanism](https://github.com/wave-harmonic/crest/blob/master/docs/user/collision-shape-and-buoyancy-physics.rst).
* Exercise `resources.assets` object 8848, QueryDisplacements, with known inputs and compare height, normal and readback latency against Windows. Then verify the FFT and wave update chain, floating objects, swimming and raft travel with both players.
* Test GPU Instancer at the same time. Island of Hope alone contains 162 detail manager references, a tree manager and a prefab manager. Object 8847, CSInstancedRenderingVisibilityKernel, has 512-thread groups. The managed library has a 256-thread Metal preset. Check the effective runtime settings and dispatch counts against the actual Metal kernels. Verify visibility, indirect argument buffers, trees and ground cover at multiple distances. These numbers flag a potential mismatch, not a demonstrated bug.

## Implementation order and stop conditions

1. **Establish a control.** Use two licensed accounts on the same patch. Record a successful Windows-to-Windows private session, build name, selected region, room-code flow and save/rejoin result. CrossOver and Steam are installed on this Mac. A separate Windows Steam bottle using [CrossOver D3DMetal](https://support.codeweavers.com/miscellanous/advanced-settings-in-crossover-mac-26) is the lowest-effort local fallback to try. Game-specific compatibility is unverified.
2. **Prove native startup and online identity.** Generate a minimal built-in-renderer Mac Mono build with [Unity 2022.3.7f1](https://unity.com/releases/editor/whats-new/2022.3.7f1) for format comparison. Use [Unity's remediation guidance](https://unity.com/security/sept-2025-01/remediation) to patch the player before online use or validate a security-fixed compatible 2022.3 player. Preserve the game's project data and apply only the Mac platform settings, engine assemblies, runtime, native libraries and required stock/UI shaders to a separate app. Preserve path IDs. Sign the assembled app and verify its process and libraries run as ARM64. Reach the actual co-op menu, initialize Steam, connect to Photon and see a Windows room in the same region. Use a private test session. Record any disconnect reason without logging credentials.
3. **Prove representative Metal rendering and compute before bulk work.** Run the water and vegetation tests above in isolation if necessary. Also test a UI shader, an instanced vegetation material and a lit terrain pass. Check compiled Metal programs, texture and buffer bindings, thread groups, readback and output on hardware. If either essential compute path fails, prioritize matching package source or ask for a publisher Mac build before investing in cosmetic effects.
4. **Automate conversion.** Compile stock Unity shaders, [Post Processing Stack v2](https://github.com/Unity-Technologies/PostProcessing) and matching package assets in the Mac project. Explicitly include needed variants. For custom shaders, recover resource descriptions, translate DXBC to Metal Shading Language, reconstruct Unity subprograms and parameter tables, and preserve asset references. Compare against a known Mac shader from the same Unity build. Track failures by asset, pass, variant and scene. Validate the 23 video clips, audio, input, saves, island transitions and performance. Keep the Windows install and saves separate.
5. **Accept only after bidirectional co-op works.** Test Windows host → Mac joiner and Mac host → Windows joiner by code and public listing where appropriate. Test both settings of the cross-platform option if exposed. Verify spawning, movement, pickup and container ownership, building, combat, raft travel, island changes, disconnect/rejoin and host save/reload with the same guest character. Repeat with four players and a sustained session. Check synced state and logs on both machines. Compare with the control, especially for drift and hitching during a late join.

Native plug-ins need separate handling. Exclude Windows DLLs from the Mac app. Test Burst jobs through their managed fallbacks and rebuild Burst for ARM64 if required. Check Alembic playback before sourcing a matching abci plug-in. No Alembic behaviour references appeared in the scanned external script references. Watch for dynamic calls including sycoforge_imaging. Use Unity’s Mac audio backend and verify that EOS, Galaxy and the Windows XAudio redistributable are never requested on the Steam path.

## Projects worth using

| Candidate | Decision |
|---|---|
| [Casualties Unknown Apple Silicon port](https://github.com/Andreansx/casualties-unknown-apple-silicon) and its [converter](https://github.com/Andreansx/casualties-unknown-apple-silicon/blob/main/tools/rewrap/inject_custom_metal2.py) | Best starting reference for a 2022.3 player transplant, stock shader build, binding offsets and repacking. Its converter iterates vertex and fragment stages and contains game-specific assumptions. Adapt those tools selectively. The repository was reachable at revision `a183aae9faa7445d41dba5571e21e20dff04ce9c`. |
| [UnityPy](https://github.com/K0lb3/UnityPy), [dnfile](https://github.com/malwarefrank/dnfile), [ILSpy](https://github.com/icsharpcode/ILSpy) | Used for this assessment. Use UnityPy for controlled edits on copies with a read-back check. Keep game assemblies byte-identical where possible. |
| [MetalPort](https://github.com/zeriaxdev/metalport) | First choice for serialized compute assets with [local counter recovery](probe_metalport.py). Use selected components. Two engine resources and Steam compatibility need separate handling. |
| [dxbc-spirv](https://github.com/doitsujin/dxbc-spirv) and [SPIRV-Cross](https://github.com/KhronosGroup/SPIRV-Cross) | Independent compute reference and source of the disassembler used to recover counters. [Results and alternatives](SHADERS.md). |
| [Unity HLSLcc](https://github.com/Unity-Technologies/HLSLcc) | Strong graphics candidate given the existing Unity repacking tools. Preserve Unity's bindings and constant offsets. [Apple’s Metal Shader Converter](https://developer.apple.com/games/game-porting-toolkit/) expects DXIL, while the measured compute programs are DXBC. |
| [vkd3d-shader](https://gitlab.winehq.org/wine/vkd3d) | Alternative SPIR-V generator if a translated kernel produces incorrect results. |
| [dryport shader notes](https://raw.githubusercontent.com/ninondev/dryport/main/lib/unity-retarget/README.md) | Useful design notes. The indexed version skips compute and some writable or structured buffers. Direct Git and raw-source requests returned 404 during this investigation. Do not rely on availability. |
| [AssetRipper](https://github.com/AssetRipper/AssetRipper) | Useful for inspecting an individual scene or material. A whole-project reconstruction risks losing shader sources, importer settings, plug-in versions and serialized identities. Keep it as a fallback. |
| [x64-mac-recomp](https://github.com/Zertrox123/x64-mac-recomp) and [recomp-toolkit](https://github.com/wraitii/recomp-toolkit) | The former advertises x64 lifting, a Mono bridge and D3D translation. It would add Windows ABI, engine, runtime and Steam compatibility work, and the managed game would still need a runtime. The latter targets older 32-bit games. Neither has demonstrated this build's online path. |

## Repeat the inventory

Run from the workspace with Python 3.13. The script reads metadata only and prints JSON. The optional symbol check uses macOS nm and the [tagged Steamworks.NET Mac bundle](https://github.com/rlabrecque/Steamworks.NET/tree/20.1.0/com.rlabrecque.steamworks.net/Plugins/steam_api.bundle). Without it the symbols section is omitted.

```sh
python3.13 -m venv .venv
.venv/bin/python -m pip install UnityPy==1.25.4 dnfile==0.18.0 pefile==2024.8.26
.venv/bin/python experiments/research/inspect_build.py game > .build/new-inventory.json
# Optional, with the local path to the matching library
.venv/bin/python experiments/research/inspect_build.py game --steam-library /path/to/libsteam_api.dylib > .build/inventory-with-steam.json
```

The inspector targets this Unity 2022 Windows layout. It counts serialized references, including inactive objects and prefabs. It does not infer reachability, inspect every media stream or replay the manual IL analysis. For a new game update compare the version, hashes, graphics settings, plug-ins and shader inventory, then repeat the Steam and cross-play tests.
