# Optional renderer settings

The Mac launcher can select an anti-aliasing mode and enable shader warmup
independently of the game's graphics menu. The post-processing changes live
in a source build of `Unity.Postprocessing.Runtime.dll` and a signed MetalFX
plug-in. The gameplay and networking libraries remain unchanged.

## Launch settings

Use the game's graphics menu for presets, resolution and window mode.
By default the renderer also follows the game's anti-aliasing setting,
including changes made by presets during play.

To enable upscaling, use `fixes --aa metalfx` or select **SMAA + MetalFX Spatial**
in [the launcher](../../../runtime/native/README.md). Use `fixes --aa game` to
follow the menu again. The layer reads `unity-port-fixes.json` beside the Mac app
once, when setting up the first render context. Restart the app after
changing this file. The complete default file is

```json
{"version":1,"aa":"game"}
```

The file requires `version` (the integer `1`) and `aa` (`game`, `fxaa`, `smaa`,
`metalfx` or `off`). Optional `prewarm` and `hang_reports` fields accept only
JSON booleans. The renderer validates both. The [native entry](../../../runtime/native/PlayerEntry.mm)
handles hang reporting independently.
Use `fixes --prewarm` or `fixes --no-prewarm` to change it
without changing AA. All keys can appear in any order, at most once.
The file must be UTF-8 without a byte order mark and at most 4096 bytes.
Unknown fields invalidate the file.
If it is missing, unreadable or invalid, AA follows the game and persistent
warmup stays off. An explicit `play --prepare-shaders` applies for one
launch independently of this file.

[LayerPolicy.cs](LayerPolicy.cs) uses the nearest enclosing app bundle of
`Application.dataPath`. Only active fullscreen perspective game cameras
with a matching built-in post-processing layer are eligible. Stereo cameras
and cameras with explicit targets keep their settings. FXAA and SMAA require
the final-pass shader. SMAA also needs all seven passes and both lookup
textures. A failed check leaves the camera with its game setting.

The public `antialiasingMode` field stays intact for serialization. Both
retired overrides (`taa` and `taa-shared`) load as `smaa`. The renderer also
disables a temporal selection from the original Unity enum, so transparent
effects see no camera jitter or temporal history.

## MetalFX Spatial

[Spatial.cs](Spatial.cs) uses Unity's built-in dynamic resolution for the
main gameplay camera. The game controls the window and display resolution.
A 75% scale on both axes renders about 56% of the output pixels. For example,
a 1280 × 720 window gets a 960 × 540 scene. SMAA runs at that smaller size.
The last image effect takes the composited scene, including transparencies,
and upscales it before the screen-space HUD. The menu's direct final blit
bypasses scaling.

[MetalFX.m](MetalFX.m) runs on Unity's render thread. It encodes the scaler
into Unity's current command buffer and releases it in order on resize or
disable. It uses perceptual color with an 8-bit input and a private output
shared with Unity as an external texture. Native texture pointers are
acquired only when creating the targets. No frame history or motion vectors
are needed.

The plug-in weak-links MetalFX. On macOS versions before 13, unsupported
devices or setup failure, the camera uses SMAA at its normal resolution.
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
nonpositive option prevents warmup and leaves the AA policy unchanged.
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

[CPU fixtures](PolicyTests.cs) use synthetic camera and resource stand-ins
to exercise the actual policy source. They cover configuration parsing,
including byte limits and encoding, camera eligibility, fallback, live
preset changes and preference preservation.
The [warmup fixtures](WarmupTests.cs) exercise a second shader arriving
later, duplicate names, reloading, combined AA settings and a limited time
budget. They also cover missing resources, automatic first launch, completion,
manual retry and the bounded repeat path. The current build runs 267 policy
checks outside Unity.

The builder installs the DLL, its license and the plug-in, recording both
binary digests in `manifest.json`. Unity Post Processing 3.0.1 is copyright
© 2020 Unity Technologies ApS, revision
`a6dfd0808db2b14acfc32417e8c5c037ff934a28`, under the
[Unity Companion License](https://unity.com/legal/licenses/unity-companion-license).
