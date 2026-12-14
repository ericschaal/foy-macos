# Optional post-processing anti-aliasing

The Mac launcher can select an anti-aliasing mode independently of the game's
graphics menu. This optional build replaces only `Unity.Postprocessing.Runtime.dll`
in the port. The gameplay and Photon libraries remain unchanged.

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

The only keys are `version` (the integer `1`) and `aa` (`game`, `taa`, `fxaa`,
`smaa` or `off`). Both keys are required exactly once in either order. The
file must be UTF-8 without a byte order mark and at most 4096 bytes. Extra
fields, including legacy display settings, invalidate the override. If the
file is missing, unreadable or invalid, the renderer follows the game.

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
55-file, 97-type MonoScript table from the local game and compiles three versions
with Unity's Roslyn 4.1.0.

1. The original package establishes the upstream build.
2. [The project patch](project.patch) reproduces the game's disabled built-in
   ambient occlusion and its placement of the opaque command buffer at
   `BeforeForwardAlpha`. The verifier checks every executable IL byte and
   exception section of all 591 original bodies. Roslyn drops an unused Boolean
   local in the disabled AO stub, so the verifier compares resolved local
   signatures and checks that one header difference explicitly. A changed
   type scope requires a forwarding entry in the supplied managed libraries.
3. [The AA patch](layer.patch) changes one context assignment and six reads
   in five methods. [The verifier](verify.py) resolves renumbered metadata
   references and checks all existing fields, attributes, type layouts and
   signatures. The added state consists of two nonserialized instance fields
   and one private static field. No additional managed dependency is required.

[CPU fixtures](PolicyTests.cs) use synthetic camera and resource stand-ins
to exercise the actual policy source. They cover configuration parsing,
including byte limits and encoding, camera eligibility, fallback, history
resets, live preset changes and preference preservation.
They do not measure rendered image quality or hardware performance. See the
[live resize and restart test](../diagnostics/README.md#verifying-the-persistent-taa-override)
for the separate camera check.

The builder publishes the verified DLL, `verification.json` and `LICENSE.md`
under `.build/postprocessing/`. Keep the extracted sources, regenerated script
tables and compiled assemblies local. Unity Post Processing 3.0.1 is copyright
© 2020 Unity Technologies ApS, revision
`a6dfd0808db2b14acfc32417e8c5c037ff934a28`, under the
[Unity Companion License](https://unity.com/legal/licenses/unity-companion-license).
