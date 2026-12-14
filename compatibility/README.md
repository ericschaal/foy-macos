# M1 preflight

Run `compatibility/check.sh` from the repository after assembling the game.
It reads `out/Survival Fountain of Youth.app` by default. To check a different
build, pass the path to its app bundle as the first argument.

Use an Apple Silicon Mac with a visible Metal device, a selected macOS SDK and
the graphics build's Python environment. Set `DEVELOPER_DIR` to the Xcode
developer directory if needed. The script uses `.build/graphics/venv/bin/python`
when available, then falls back to `python3`. Set `PYTHON` to select another
interpreter with UnityPy 1.25.4 and lz4 4.4.5. The tested Python version is 3.13.

The check never starts Unity or Steam, joins a room, or modifies the app.
It creates a private directory under `.build/compatibility/` for the
extracted kernels, ARM64 test programs and JSON reports. Keep that directory
local. A failing check returns a nonzero exit status.

| Report | What it checks |
| --- | --- |
| `app.json` | ARM64 slices, deployment targets, absolute library paths, texture dimensions, packed Metal slot spans and kernel maps. The Mac player also needs its default resource file directly in `Contents/Resources`, with startup shader ID 17. |
| `pipelines.json` | All 126 converted game compute records compiled as Metal 2.3. Measures reflected binding spans, static threadgroup memory and thread limits on the current GPU. |
| `engine.json` | The same test for 36 stock compute records in the Mac Unity player. |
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

The original Mac preset divides 1D workloads by 256. The 21 converted 1D
kernels use 512 threads. For 1,031 inputs that preset requests five groups
where three suffice. The player recreates its preset list during manager
startup. The assembler therefore enables the existing custom settings in
`resources.assets` object 77514 on a private copy. This selects 512 threads
while preserving the default matrix mode and the 16-wide 2D divisor.
The isolated Unity scene test on the M5 Pro reported a change from 256 to 512
and an unchanged 2D divisor of 16.

`gpui.py` checks the settings hash, reconstructs the original 12 Windows
compute objects for hashing and compares all 27 kernel records to their
Metal headers. The preflight verifies the resource registration and the
managed library's hash. Run `python3 -m unittest -v compatibility.test_gpui`
from the repository root with the original game and graphics overlay present.
The tests compare every byte of the patched clone to the expected result and
exercise rejection of changed inputs, shared files and repeated patches.

## Additional checks

The inventories are pinned to this game and player build. Review any change
before updating the counts. To inspect just the original Windows texture and
quality settings or the converted shader source manifest, run one of these
commands in the graphics Python environment.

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
