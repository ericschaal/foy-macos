# M1 preflight

Use the converter with a title profile, the original Windows files and a
signed app. Set `UNITY_PORT_PROFILE` to the [profile](../README.md) you are testing.

```sh
./unity-port verify "/path/to/Windows install" --offline --json
./unity-port verify "/path/to/Windows install" --offline --gpu --json
```

The first command checks signatures, native load commands, arm64 deployment
targets, managed files, co-op identity, shader records and SDK settings.
The second also invokes the native Metal tools using temporary input from
the installed player. Conversion runs the hardware checks before publication.
The build machine’s results are recorded in `<id>-checks.json`. Every profile
checks game and Unity compute pipelines. Set `gpu_instancer = true` to check
dispatch and `crest = true` to run the displacement and FFT tests.

| Evidence | Validation |
| --- | --- |
| `binaries` | Every native image needs an arm64 macOS deployment target no later than 11.0. |
| `shaders` | Compiles each distinct staged Metal program and links every matched render pipeline requested by the compiler. |
| `hardware.pipelines` and `hardware.engine` | [Metal audit](metal_audit.mm) checks every selected game and Unity compute record and its resource usage. |
| `hardware.dispatchTests` | [Dispatch](dispatch.mm) checks the selected workgroup width on three input sizes, including incomplete groups. |
| `hardware.crest` and `hardware.fft` | [Crest](crest.mm) and [FFT](fft.mm) read back 256 and 5,592,064 vectors respectively and compare with CPU expectations. |

`hardware` is null for a static verification. On a device, check
`physicalM1` separately. The latest M5 Pro run passed the numerical tests.
A physical M1 run, a gameplay session and Windows co-op are separate checks.

## GPU Instancer

The [GPU Instancer pass](../../compiler/crates/unity/src/instancer/) reads resource paths, the Metal preset and the supported dispatch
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
from the local assemblies and writes the private asset through the Rust serializer.
It verifies every unrelated object byte for byte before replacing the copy.

On the inspected build the Metal preset requests five groups for 1,031 inputs.
The shaders use 512 threads per group, so three suffice. The isolated Unity
scene test confirmed the switch from 256 to 512 and an unchanged 2D divisor
of 16. The native tests find operations by parameter signature and bind
buffers, samplers and textures using the extracted slots.

The read-only verifier reconstructs the SDK preset and checks it against
the installed compute groups. It rejects a remaining mismatch without
modifying the application. `./unity-port test` exercises the selection rules.

## CPU mesh access

The [mesh planner](../../compiler/crates/unity/src/mesh/) follows Unity object references through
the serialized asset and scene files. It also examines [managed startup
code](../../compiler/crates/unity/src/managed/) for reads through serialized fields or local mesh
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

The conversion report's `meshes` section contains the recorded decisions,
the bytes copied from streams and any remaining uncertainty. A previous
[viewer tour](../../diagnostics/VIEWER.md) also exercised 85 distinct CPU
consumers in Unity, including 53 collider raycasts, 27 cloth cases, four
script reads and one particle simulation.
