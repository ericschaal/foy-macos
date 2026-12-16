# Unity shader compiler for Apple silicon

This Cargo workspace is independent of the Python FOY converter. It uses
Rust throughout the CLI, asset reader, planner and verifier. Build it on an
Apple silicon Mac with Rust, Cargo, CMake and Apple's command line tools. The first
Cargo build needs access to the locked crates or a populated local cache.

From `compiler/`, run the following.

```sh
MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --locked --release
cargo test --locked --release
target/release/unity-mac inspect ../game --round-trip
export SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
cmake -S ../graphics -B ../.build/unity-mac/native -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0 -DCMAKE_OSX_SYSROOT="$SDKROOT"
cmake --build ../.build/unity-mac/native --parallel 4 --target h2m dxbc2msl check
target/release/unity-mac plan ../game
target/release/unity-mac compile ../game --against "../out/Survival Fountain of Youth.app"
target/release/unity-mac build ../game --output ../.build/unity-mac/default.shaderpack
target/release/unity-mac verify ../.build/unity-mac/default.shaderpack --gpu
target/release/unity-mac compare "../out/Survival Fountain of Youth.app" ../.build/unity-mac/default.shaderpack
```

`inspect` accepts a Windows installation, executable or `*_Data` folder. It
lists loose shader objects in Unity 2022.3 serialized files and the extra
built-ins. The optional round trip checks every original object byte without
writing to the installation. Exit 2 indicates a reported eligibility blocker.
Inspection does not establish that the game is playable.

`plan` reads D3D11 programs and reconstructs reflection, including compute
counter usage. It selects compatible passes and plans buffer and sampler
layouts across variants. Add `--full` for JSON with every job and its
destinations. The plan includes the hashes of both translator executables.
Use `--tools DIR` to select an alternate build. Set `DEVELOPER_DIR` before
selecting the SDK if more than one Xcode is installed.

`compile` runs each distinct translation once. The cache binds the executable,
flags, reconstructed bytecode, constant relocations and inline sampler state
to the source and reflection from the same invocation. It verifies checksums
and recompiles corrupt entries. Use `--cache DIR` and `-j 2` to change the
location and worker count. `--against` checks the resulting source digests
at every destination in an existing app or Metal asset directory. These jobs
produce Metal source. Actual pipeline creation is a separate operation.

`build` produces a directory containing complete replacement Unity asset
files and a manifest. Choose a new directory outside the installation.
The compiler checks the original files again, writes to a staging directory,
reads back the packed shaders and publishes the directory on success.
The overlay is an intermediate artifact. Producing a playable app also
requires the matching Unity player, runtime dependencies and signing.

The optional `--profile profiles/foy.json` lets the FOY player recognize
passes where all variants provably produce identical color targets. It
adds a capability tag to the asset. It never changes graphics preferences.
The generic compiler has no game names, object IDs or shader allowlists.

`verify` checks each file digest and all ordered shader placements against
the pack manifest. Add `--against PATH` for independent comparison of
serialized shader fields, bindings and decompressed program tables. Use an
app or folder built with the same profile. LZ4 encoders can produce
different compressed bytes for identical tables.

With `--gpu`, the native checker compiles each distinct packed source at
Metal 2.3, verifies its entry point and stage, and creates the compute
pipelines on this Mac. The CLI requires one successful result per source.
It cleans up its temporary source directory on exit. This check needs a
local Metal device. It does not create render pipelines for every combination
of attachments, blend state and vertex layout.

`compare` accepts two macOS apps or loose overlay directories and checks
the same shader data as `verify --against` without requiring a manifest.
Rendering, signing, Steam and Windows co-op require separate verification.

## Module interfaces

* `unity-shader-plan` makes a deterministic plan from typed inputs. A job
  identifies one translation. A placement identifies where its result goes.
  The library performs no file access and runs no subprocesses.
* `unity-serialized` reads Unity files and LZ4 segments. Cargo generates
  typed Rust records from the public TPK embedded in [rabex](https://github.com/jakobhellermann/RustyAssetBundleEXtractor).
  The reader checks the file's actual class layout hash before decoding.
* `unity-mac` handles local paths, command arguments, process status and JSON output.

Keep the Windows folder, generated programs and converted data outside Git.
The current FOY source release excludes this workspace. The original CLI
and playable app remain independently usable.

## Sources

The shader algorithms build on the [MetalPort fork](../vendor/metalport/)
and the [HLSLcc backend](../vendor/hlslcc/). Retain the
[MetalPort license](../vendor/metalport/LICENSE), [notices](../vendor/metalport/THIRD-PARTY-NOTICES.md),
[compute and program format license](../vendor/metalport/tools/shaderconv-LICENSE.txt)
and [HLSLcc license](../vendor/hlslcc/license.txt).
