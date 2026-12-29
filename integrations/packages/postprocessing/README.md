# Optional renderer settings

The Mac launcher offers MetalFX Spatial and shader warmup independently.
The game controls anti-aliasing. The changes live in a source build of
`Unity.Postprocessing.Runtime.dll` and a signed MetalFX plug-in.

## Launch settings

Select **MetalFX Spatial** in [the launcher](../../../runtime/native/README.md)
or use `fixes --metalfx`. Use `fixes --no-metalfx` for full resolution.
[LayerPolicy.cs](LayerPolicy.cs) reads `unity-port-fixes.json` beside the Mac app
once, when setting up the first render context. Restart after changing this
file. Fresh FOY installs write `{"version":2,"metalfx":true,"prewarm":true}`.

The integer `version` is required. The optional switches `metalfx`, `prewarm`
and `hang_reports` accept JSON booleans. Each key can appear once, in any
order. The file must be UTF-8 without a byte order mark and at most
4096 bytes. Unknown fields invalidate the file. A missing, unreadable
or invalid file leaves upscaling and automatic warmup off. An explicit
`play --prepare-shaders` still applies for one launch. The
[native entry](../../../runtime/native/PlayerEntry.mm) handles hang reports.

The game can switch between Off, FXAA and SMAA during play, including
through a graphics preset. The renderer leaves the serialized
`antialiasingMode` field intact and suppresses Unity's retired temporal mode
to prevent jitter on transparent effects.

## MetalFX Spatial

[Spatial.cs](Spatial.cs) reserves Unity's render scale for the main
gameplay camera on the primary display. The active camera must use
perspective projection, the full viewport and built-in post-processing.
Stereo cameras, explicit render targets and the menu's direct final blit
bypass scaling.

A 75% scale on both axes renders about 56% of the output pixels. For
example, a 1280 × 720 window gets a 960 × 540 scene. If enabled, FXAA or
SMAA runs at that smaller size. The last image effect upscales the
composited scene, including transparencies, before the screen-space HUD.

The camera keeps its display dimensions for input and reflection culling.
During Update, the outline pass uses Unity's 75% scale to size its targets.
The post layer binds the smaller MetalFX input in `OnPreRender`, before
Crest sizes its underwater color copy. While that target is bound, the
global scale returns to 100% so Unity draws the entire water mask and depth
buffer. The last image effect releases the target and restores the 75%
scale for the next update.

FoY's selection effect caches four textures by screen size. Its mask shares
camera depth, and its jump-flood kernels work in integer pixels.
[SelectionTargets.cs](SelectionTargets.cs) binds the effect's private fields
and methods at setup. It resizes the textures in place and asks the effect
to record its compute commands with the physical dimensions. This preserves
command order and the original game DLL. On disable the effect rebuilds its
own targets. Check the binding when adopting a new game build.

[MetalFX.m](MetalFX.m) runs on Unity's render thread. It encodes the scaler
into Unity's current command buffer and releases it in order on resize or
disable. It uses perceptual color with an 8-bit input and a private output
shared with Unity as an external texture. Native texture pointers are
acquired only when creating the targets. No frame history or motion vectors
are needed.

The plug-in weak-links MetalFX. If the Mac lacks support, setup fails or
another image effect follows the scaler, the camera returns to its normal
resolution and keeps the game's current AA setting.
The renderer leaves an existing dynamic scale alone and restores its own
scale when the camera or layer is disabled.

## Shader warmup

The [converter](../../../compiler/crates/unity/src/warmup/) writes a per-build list to
`Contents/Resources/UnityPortWarmup.tsv` before signing. It describes the local
game's passes, keywords, mesh layouts and scene membership. Keep it with
the app. It is generated from local game data and does not belong in Git.

With warmup enabled, [Warmup.cs](Warmup.cs) reads each needed shader
from the converter's [resource catalog](../../../compiler/crates/unity/src/warmup/) with
[`Resources.Load<Shader>`](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/Resources.Load.html).
Each numbered key selects the precise asset linked from the material.
If the lookup fails or the name differs, the renderer skips the request.
It never substitutes another asset with the same name.

The first pass considers every scene. When Unity loads another scene,
the renderer revisits only the relevant entries. Each lookup is cached
for one pass. Only the plan and the combinations already requested for
each live shader instance are retained. The renderer destroys temporary
variant collections after use. This requires no extra level loads,
material instances, camera changes or graphics preset changes.

The [native entry point](../../../runtime/native/README.md) selects Unity's parallel
pipeline creation path at launch. The package checks for a positive
worker count before calling Unity. An absent, malformed, duplicate or
nonpositive option prevents warmup and leaves upscaling unchanged.
This avoids calling the parallel API while Unity has no workers available.

Each submission groups up to eight variants at startup and
two on scene changes. The shader and vertex layout must match. Only nearby
entries in the ranked plan can share
a batch. This keeps frequently referenced passes near the front even when
less common variants use the same shader. If Unity rejects one entry,
other valid entries can still proceed. On the first enabled startup the
renderer submits the full list at the first eligible render context. Three private
native calls start the [progress panel](../../../runtime/native/ShaderProgress.m), report
cumulative accepted rows and finish the attempt. The panel runs its own
AppKit loop while Unity's main thread prepares the shaders. It does not show
in batch mode. Only a complete, distinct set with no rejected submissions
earns a [completion record](../../../runtime/native/README.md#first-launch-preparation).

For subsequent startups, the player stops starting new batches after two
seconds or 2,048 requests. The one-time `play --prepare-shaders` option
always lifts those two startup limits. Later scene callbacks use 250 ms or
24 requests each. A call in progress can run past its time limit and the
driver can finish work later. There is no per-frame warmup loop.

The renderer keeps its deduplication set in memory for the current process.
Unity loads the signed plan independently of the Metal cache. A row sent during an earlier session cannot
prove that a usable compiled pipeline still exists on this device.

Unity's [Metal prewarming guidance](https://docs.unity3d.com/2022.3/Documentation/Manual/shader-loading.html)
requires the correct vertex layout and render state. The API used here
accepts a vertex declaration. Render target formats, batching, lighting,
MSAA and shader keywords can still vary at draw time. A warmup request
is evidence of work submitted to Unity. The game can still compile new
pipelines.

## Build and verification

Set `postprocessing = "3.0.1"` in the profile's [packages table](../../README.md)
and run the [converter](../../../README.md).

The [Rust builder](../../src/unity.rs) authenticates
the [Unity 3.0.1 archive](https://download.packages.unity.com/com.unity.postprocessing/-/com.unity.postprocessing-3.0.1.tgz)
by SHA-256. It reconstructs the 55-file, 97-type MonoScript table from the
original assembly and applies two patches before invoking Roslyn.

1. The [project patch](project.patch) preserves disabled built-in ambient
   occlusion and places the opaque command buffer at `BeforeForwardAlpha`.
2. The [layer patch](layer.patch) integrates the optional camera policy
   and shader warmup with the original rendering package.

The builder pins the rebuilt assembly digest and signs the ARM64 plug-in.
The [MetalFX GPU test](MetalFXTests.m) checks the render event and reads back
edge colors in both sRGB and unorm textures. Run it with `make test-gpu`.

[CPU fixtures](PolicyTests.cs) use synthetic camera stand-ins
to exercise the actual policy source. They cover configuration parsing,
including byte limits and encoding, camera eligibility, live AA
changes with upscaling on and off, and preference preservation.
The [warmup fixtures](WarmupTests.cs) exercise a second shader arriving
later, duplicate names, reloading, independent switches and a limited time
budget. They also cover missing resources, automatic first launch, completion,
manual retry and the bounded repeat path. The [selection fixtures](SelectionTargetsTests.cs)
check target reuse, odd sizes, dispatch dimensions and recovery after a failed
allocation or dispatch. The build runs 333 policy checks outside Unity.

The builder installs the DLL, its license and the plug-in, recording both
binary digests in `manifest.json`. Unity Post Processing 3.0.1 is copyright
© 2020 Unity Technologies ApS, revision
`a6dfd0808db2b14acfc32417e8c5c037ff934a28`, under the
[Unity Companion License](https://unity.com/legal/licenses/unity-companion-license).
