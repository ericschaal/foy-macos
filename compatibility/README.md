# M1 preflight

Run `sh compatibility/check.sh` from the repository after assembling the game.
By default it reads `out/Survival Fountain of Youth.app`, audits the bundle and
runs the Metal compute tests. Use `--static` for a bundle and asset audit on a
Mac without a visible GPU. Both modes accept an optional path to the game app.

Use the [build dependencies](../requirements.txt) and Apple's `lipo` and
`otool`. The script uses `.build/venv/bin/python` when available, then falls
back to `python3`. Set `PYTHON` to select another interpreter. Hardware tests
also require an Apple silicon Mac with a visible Metal device and a selected
macOS SDK. Set `DEVELOPER_DIR` to the Xcode developer directory if needed.

The check never starts Unity or Steam, joins a room, or modifies the app.
It creates a private directory under `.build/compatibility/` for the reports
and, in hardware mode, extracted kernels and ARM64 test programs. Keep that
directory local. Set `FOY_CHECK_DIR` to choose a new directory outside the
app. The directory must be new so a previous success cannot be mistaken for
the current result. The following example runs the static checks.

```sh
FOY_CHECK_DIR="$PWD/.build/compatibility/release check" \
  sh compatibility/check.sh --static "out/Survival Fountain of Youth.app"
```

Check for exit status zero and a final `result.json` with `passed` set to
`true`. Static checks emit only `app.json` and `result.json`. Hardware tests
also record the device, MSL version, pipeline counts and numerical checks.
Run `python3 -B -m unittest compatibility.test_audit` for synthetic tests of
the release checks without game files or GPU access.

| Report | What it checks |
| --- | --- |
| `result.json` | Final summary. The `mode` field is `static` or `hardware`. Static checks set `hardware` to `null`. A device run records `hardware.physicalM1` separately. |
| `app.json` | The bundle and every native ARM64 slice must target macOS 11.0 or earlier. Unknown platforms and non-system absolute library or search paths fail the audit. It also checks texture dimensions, packed Metal slot spans, kernel maps, GPU Instancer dispatch settings and the default resource file in `Contents/Resources`. |
| `pipelines.json` | Compiles each converted game compute record as Metal 2.3. Measures reflected binding spans, static threadgroup memory and thread limits on the current GPU. |
| `engine.json` | The same test for stock compute records in the Mac Unity player. |
| `dispatch.json` | GPU Instancer visibility for 1,031 inputs, an offset 29×17 texture copy and one grass transform per cell on a 21×21 grid. The tests exercise partially filled groups on X, XY and XZ, checking output values and guard regions. |
| `crest.json` | 256 displacement queries on flat, constant, layered and sloped water. Compares every XYZ component to a CPU calculation with an absolute tolerance of 0.002. |
| `fft.json` | Horizontal and vertical ocean FFT passes for seven sizes from 8 to 512. Compares 5,592,064 XYZ vectors across all 16 cascades to an analytic single-frequency reference with an absolute tolerance of 0.001. Distinct amplitudes check the layer addressing. |

The baseline is [Apple GPU family 7](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).
The game uses up to 512 threads and 24 KiB of static memory per compute group
on the tested M5 Pro. A stock Unity kernel uses the full 1,024-thread limit.
Fragment shaders can consume all 16 sampler slots. The packed graphics scan
counts direct bindings and inline samplers. The [graphics build](../graphics/README.md)
compiles those sources separately. All 344 graphics objects have Metal tables.
Three stripped shaders retain empty tables. The array blit uses its SM5 pass
on Metal and preserves the D3D-only geometry fallback.

## GPU Instancer

`gpui.py` reads resource paths, the Metal preset and the supported dispatch
divisors from the shipped managed library without executing it. It follows
Unity's resource map to the settings and compute shaders, then verifies each
thread group against its Metal header. Linear workloads constrain the 1D
divisor. XY and XZ workloads constrain the 2D divisor. Single-thread operations
do not constrain either value.

The manager rebuilds its presets at startup. When the current settings clash
with the shaders, the assembler enables the plug-in's custom settings only if
one supported preset matches every group. It preserves the matrix mode.
Compatible assets stay untouched. An ambiguous or inconsistent layout stops
the conversion. The converter reads the script fields using a type tree built
from the local assemblies and saves the private asset through UnityPy.
It verifies every unrelated object byte for byte before replacing the copy.

On the inspected build the Metal preset requests five groups for 1,031 inputs.
The shaders use 512 threads per group, so three suffice. The isolated Unity
scene test confirmed the switch from 256 to 512 and an unchanged 2D divisor
of 16. The native tests find operations by parameter signature and bind
buffers, samplers and textures using the extracted slots.

Run `python3 -m unittest -v compatibility.test_gpui` from the repository root
with the original game and graphics overlay present. Tests cover relocated
object IDs, renamed assets and kernels, changed serialized field positions,
alternative dispatch sizes, shared files and repeated conversions.

## CPU mesh access

The [mesh planner](mesh_access.py) follows Unity object references through
the serialized asset and scene files. It also examines [managed startup
code](managed_mesh.py) for reads through serialized fields or local mesh
providers. The strongest requirement across consumers determines storage.

| Consumer | Storage policy |
| --- | --- |
| Ordinary renderer or an instanced particle mesh | Leave existing draw data alone |
| Cloth, particle simulation and colliders with special cooking, mirrored convex transforms or shear | Retain native vertex and index data |
| Proven script access to a CPU mesh API | Also enable managed readability |

When a required payload lives in a stream, the converter checks its range
and copies it into the serialized mesh record in the local app. The original
resource files stay intact. Conversion verifies the payload and object table
on readback and checks unaffected records byte for byte.

This build contains 5,070 meshes in 39 files. Seven records needed a change.
One of them needed 101,376 bytes of vertex data inlined. The resulting app
still streams 506,247,996 bytes across 2,379 meshes. The planner found no
further changes on a second pass. Forty-nine meshes had no identified
consumer. Code that constructs, replaces or reads meshes dynamically can
fall outside static analysis.

Run both audits with the build interpreter. The [viewer tour](../diagnostics/VIEWER.md)
also exercises 85 distinct CPU consumers in Unity, including 53 collider
raycasts, 27 cloth cases, four script reads and one particle simulation.

```sh
python -m compatibility.meshes --json .build/windows-meshes.json
python -m compatibility.meshes --data "out/Survival Fountain of Youth.app/Contents/Resources/Data" --json .build/mac-meshes.json
```

## Additional checks

To inspect the original Windows texture, quality and dispatch settings or the
converted shader source manifest, run one of these commands in the build
Python environment.

```sh
python3 compatibility/audit.py --windows 'game/Survival Fountain of Youth_Data'
python3 compatibility/audit.py --sources .build/graphics/msl
```

An M5 run cannot establish performance or correctness on M1. Repeat the check
on an M1 and test the actual game on an 8 GB model with a Steam-supported
macOS version. Check scene loading, frame times and memory pressure near water,
including a voyage with a Windows co-op peer. The [mip streaming budget](https://docs.unity3d.com/2022.3/Documentation/Manual/TextureStreaming.html)
only governs part of the working set. Synthetic inputs do not exercise Unity's
render pipeline, gameplay, network synchronization or player authentication.
