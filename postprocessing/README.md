# Optional renderer settings

The Mac launcher can select an anti-aliasing mode and enable shader warmup
independently of the game's graphics menu. The post-processing changes live
in a source build of `Unity.Postprocessing.Runtime.dll`. The gameplay and
Photon libraries remain unchanged.

## Launch settings

Use the game's graphics menu for presets, resolution and window mode.
By default the renderer also follows the game's anti-aliasing setting,
including changes made by presets during play.

To override only anti-aliasing, use `./foy fixes --aa taa` or select **TAA**
in [FOY Launcher](../launcher/README.md). Use `./foy fixes --aa game` to
follow the menu again. The layer reads `foy-fixes.json` beside the Mac app
once, when setting up the first render context. Restart the app after
changing this file. The complete default file is

```json
{"version":1,"aa":"game"}
```

The file requires `version` (the integer `1`) and `aa` (`game`, `taa`, `taa-shared`, `fxaa`,
`smaa` or `off`). Optional `prewarm` and `hang_reports` fields accept only
JSON booleans. The renderer validates both. The [native entry](../launcher/PlayerEntry.mm)
handles hang reporting independently.
Use `./foy fixes --prewarm` or `./foy fixes --no-prewarm` to change it
without changing AA. All keys can appear in any order, at most once.
The file must be UTF-8 without a byte order mark and at most 4096 bytes.
Unknown fields, including legacy display settings, invalidate the file.
If it is missing, unreadable or invalid, AA follows the game and persistent
warmup stays off. An explicit `play --prepare-shaders` applies for one
launch independently of this file.

[LayerPolicy.cs](LayerPolicy.cs) uses the nearest enclosing app bundle of
`Application.dataPath`. Only active fullscreen perspective game cameras
with a supported temporal shader and matching built-in post-processing layer
are eligible. Stereo cameras and cameras with an explicit target texture
keep their existing settings. TAA also requires motion vectors and two
render targets. FXAA and SMAA require the final-pass shader. SMAA additionally
checks its shader passes and lookup textures.

The original public `antialiasingMode` field still reflects the game's setting.
An override takes effect before Unity chooses the camera's depth and motion
vector flags. The final pass and `RuntimeUtilities.IsTemporalAntialiasingActive`
read the same effective mode. The layer resets its temporal history when an
override causes a transition into or out of TAA. It never writes game preferences.
The menu can show a different mode from the effective choice while an override
is active. All other graphics settings continue to follow the selected preset.

## Shared temporal color

Only `./foy fixes --aa taa-shared` or the matching launcher preview
can reuse the new history image as the current
frame's color. The solver still samples the previous image and alternates
two history textures. Bloom and the remaining stack read the new image.
Only the separate, identical temporary color is omitted. At 3456 × 1928
this avoids one 50.84 MiB logical RGBA16Float store per frame. Actual memory
traffic depends on the GPU caches and lossless compression.

The [converter](../graphics/targets.py) checks every packed fragment variant
and pass for two complete writes from the same float4 with fixed overwrite
state. It marks the single eligible subshader and verifies the marker on
readback. The renderer queries that subshader on the actual material.
No object names, scene IDs or shader hashes select the optimization.

[TemporalTargets.cs](TemporalTargets.cs) checks format, size, filtering,
sample count and texture lifetime after history creation or resize. A missing
marker, dynamic resolution, stereo, incompatible history or a different
pipeline keeps the original dual output. Both **Use game setting** and
**TAA** keep the original output path, including when the game selects TAA.

In a full developer checkout, after the [pipeline checks](../graphics/README.md#pipeline-linking),
run `python experiments/renderer/temporal_readback.py` to compare raw HDR output for
both solver variants under Metal validation. Use `--benchmark` separately
for alternating full-size draws with validation disabled. The fixture
uses synthetic input and the actual packaged programs. Its GPU times
describe the isolated pass. Two runs of 40 paired 3456 × 1928 draws each
saved a median 0.142 and 0.137 ms in the perspective solver on an M5 Pro.
The first four full-size frames and 16 smaller frames per solver matched
byte for byte. No physical M1 was available for these tests.

## Shader warmup

The [converter](../graphics/warmup.py) writes a per-build list to
`Contents/Resources/FOYWarmup.tsv` before signing. It describes the local
game's passes, keywords, mesh layouts and scene membership. Keep it with
the app. It is generated from local game data and does not belong in Git.

With warmup enabled, [Warmup.cs](Warmup.cs) reads each needed shader
from the converter's [resource catalog](../graphics/warmup.py) with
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

The [native entry point](../launcher/README.md) selects Unity's parallel
pipeline creation path at launch. The package checks for a positive
worker count before calling Unity. An absent, malformed, duplicate or
nonpositive option prevents warmup and leaves the AA policy unchanged.
See the [Metal validation results](../graphics/README.md#optional-startup-and-scene-warmup)
for the reason.

Each submission groups up to eight variants at startup and
two on scene changes. The shader and vertex layout must match. Only nearby
entries in the ranked plan can share
a batch. This keeps frequently referenced passes near the front even when
less common variants use the same shader. If Unity rejects one entry,
other valid entries can still proceed. On the first enabled startup the
renderer submits the full list before the game enters co-op. Three private
native calls start the [progress panel](../launcher/ShaderProgress.m), report
cumulative accepted rows and finish the attempt. The panel runs its own
AppKit loop while Unity's main thread prepares the shaders. It does not show
in batch mode. Only a complete, distinct set with no rejected submissions
earns a [completion record](../launcher/README.md#first-launch-preparation).

For subsequent startups, the player stops starting new batches after two
seconds or 2,048 requests. The one-time `play --prepare-shaders` option
always lifts those two startup limits. Later scene callbacks use 250 ms or
24 requests each. A call in progress can run past its time limit and the
driver can finish work later. There is no per-frame warmup loop.

The renderer keeps its deduplication set in memory for the current process.
The [signed plan and Metal cache](../graphics/README.md#what-is-compiled-and-cached)
serve different purposes. A row sent during an earlier session cannot
prove that a usable compiled pipeline still exists on this device.

Unity's [Metal prewarming guidance](https://docs.unity3d.com/2022.3/Documentation/Manual/shader-loading.html)
requires the correct vertex layout and render state. The API used here
accepts a vertex declaration. Render target formats, batching, lighting,
MSAA and shader keywords can still vary at draw time. A warmup request
is evidence of work submitted to Unity. The game can still compile new
pipelines.

## Build and verification

Use the project's Python environment, the supplied Windows installation
selected by `FOY_GAME_DIR` and the verified compiler provisioned by `runtime.py`.
Run the following from the repository root.

```sh
python runtime.py
python -m postprocessing.build
python -m unittest -v postprocessing.test_build
```

The builder verifies the [Unity 3.0.1 archive](https://download.packages.unity.com/com.unity.postprocessing/-/com.unity.postprocessing-3.0.1.tgz)
against its pinned SHA-256 and the [Unity registry](https://packages.unity.com/com.unity.postprocessing)
SHA-1. It extracts the C# sources into a temporary directory, reconstructs the
55-file, 97-type MonoScript table from the local game and compiles four versions
with Unity's Roslyn 4.1.0.

1. The original package establishes the upstream build.
2. [The project patch](project.patch) reproduces the game's disabled built-in
   ambient occlusion and its placement of the opaque command buffer at
   `BeforeForwardAlpha`. The verifier checks every executable IL byte and
   exception section of all 591 original bodies. Roslyn drops an unused Boolean
   local in the disabled AO stub, so the verifier compares resolved local
   signatures and checks that one header difference explicitly. A changed
   type scope requires a forwarding entry in the supplied managed libraries.
3. [The renderer patch](layer.patch) changes one context assignment and six reads
   in five methods. [The verifier](verify.py) resolves renumbered metadata
   references and checks all existing fields, attributes, type layouts and
   signatures. The added state consists of two nonserialized instance fields
   and private static settings and warmup data. The verifier checks the
   exact field and method lists and the three private `__Internal` imports
   by name, signature and flags. No additional managed dependency is required.
4. [The target patch](targets.patch) builds from that independently pinned
   intermediate. The verifier checks the two changed render methods, the
   order of the surrounding effects, history setup and the original fallback
   calls. Other methods and declarations must still match. The builder
   checks the final assembly digest before publication.

[CPU fixtures](PolicyTests.cs) use synthetic camera and resource stand-ins
to exercise the actual policy source. They cover configuration parsing,
including byte limits and encoding, camera eligibility, fallback, history
resets, live preset changes and preference preservation.
The [warmup fixtures](WarmupTests.cs) exercise a second shader arriving
later, duplicate names, reloading, combined AA settings and a limited time
budget. They also cover missing resources, automatic first launch, completion,
manual retry and the bounded repeat path. The [target fixtures](TemporalTargetTests.cs)
exercise aliasing, format changes, temporary ownership and fallback.
The current build runs 315 policy
checks outside Unity.
They do not measure rendered image quality or hardware performance. See the
[live resize and restart test](../diagnostics/README.md#verifying-the-persistent-taa-override)
for the separate camera check.

The builder publishes the verified DLL, `verification.json` and `LICENSE.md`
under `.build/postprocessing/`. Keep the extracted sources, regenerated script
tables and compiled assemblies local. Unity Post Processing 3.0.1 is copyright
© 2020 Unity Technologies ApS, revision
`a6dfd0808db2b14acfc32417e8c5c037ff934a28`, under the
[Unity Companion License](https://unity.com/legal/licenses/unity-companion-license).
