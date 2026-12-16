# Unity compiler and app packager for Apple silicon

The workspace turns a supported Windows Unity 2022.3 Mono installation
into a native macOS app. The shader CLI can also produce a Metal overlay
independently. The Rust libraries handle source checks, planning, translation
caching, packaging, signing and verification. They call the C++ HLSLcc
translators and Objective-C Metal checkers directly. No Python interpreter, Unity Editor, or
intermediate data from a previous conversion is needed.

Build on Apple silicon with stable Rust, Cargo, CMake and the macOS SDK.
The first Cargo build needs access to the locked crates or a populated local
cache. Select a matching Xcode with `DEVELOPER_DIR` if necessary. Run these
commands from `compiler/`. Substitute a local Windows installation for `../game`.

```sh
make
make test
target/release/unity-mac inspect ../game --round-trip
target/release/unity-mac plan ../game
target/release/unity-mac build ../game --output ../.build/unity-mac/default.shaderpack
target/release/unity-mac verify ../.build/unity-mac/default.shaderpack --source ../game --gpu
```

The CLI emits JSON to stdout and progress to stderr. Use `make cli` to build
the Rust binaries. Translation requires `make tools`.

`make` also puts the native programs in `../.build/unity-mac/bin/`.
For standalone shader work, move `unity-mac`, `unity-hlslcc`, `check`
and `check-links` together. Outside a checkout the shader CLI looks beside
itself and uses `~/Library/Caches/unity-mac` for translations. The FOY
adapter uses the source kit to build its title-specific packages and helpers.

In the full Git checkout, `make source` exports the committed compiler,
native sources and license notices to `../dist/`. The standalone archive
builds with the same commands from its `compiler/` directory.

## Build a playable app

The [FOY adapter](titles/foy/README.md) is the first title. It also needs Git,
an arm64 .NET runtime and the [supported Windows files](../README.md#convert).
From this directory run the following commands.

```sh
../foy doctor ../game --full
../foy convert ../game --launcher -o ../out
../foy verify ../game -o ../out --gpu --json
```

The title calls the compiler through its library API. It rebuilds the
platform packages, stages the macOS player, applies the required Unity
data changes, and signs the app after checking its final shader objects.
The installed `Contents/Resources/UnityShaders.json` records the inputs,
program assignments and pipeline requests for later readback. Verification
uses the installed assets and input inventories even after the build cache
is removed. All intermediate overlays are temporary.

## Tests

* `make test` runs formatting, Clippy, Rust tests and headless macOS launcher fixtures.
* `make test-ui` exercises the real launcher controls offscreen and checks the
  progress host in batch mode. Run it in a logged-in macOS session.
* `make test-native` adds a standalone integration check. It builds a
  read-only Unity project in a temporary directory, translates vertex,
  fragment and compute DXBC through the actual native executables, checks
  a repeat build from cache and verifies source and output integrity.
* `make test-gpu` adds Metal compilation, compute pipeline creation and
  render pipeline linking on a local GPU. The [draw tests](crates/unity/src/tests/native/draws.rs)
  read programs back from the packed assets. They check seven sampler states
  and 80 storage draws under Metal API and shader validation. None of these
  tests needs game files or Steam.
* `make test-app` builds and verifies a temporary signed installation using
  the local `../game/` and `../.build/` cache. It never starts the game.

## Commands

`inspect` accepts a Windows installation, executable or `*_Data` folder. It
lists loose shader objects in Unity 2022.3 serialized files and the extra
built-ins. The optional round trip checks every original object byte without
writing to the installation. Exit 2 indicates a reported eligibility blocker.
Inspection does not establish that the game is playable.

`plan` reads D3D11 programs and reconstructs reflection, including compute
counter usage. It selects compatible passes and plans buffer and sampler
layouts across variants. Add `--full` for JSON with every job and its
destinations. The plan records the worker digest for each stage.
Use `--tools DIR` to select an alternate build.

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

`verify` checks file digests and shader placements against the pack
manifest. It independently checks resource slots, stage references,
keywords, varyings, attachment formats and point topology. Add
`--source PATH` to replan from the Windows files and verify input hashes,
the original job assignments and all repeated uses of a translation.
This needs no translator binaries. The manifest checks consistency and
does not authenticate its author. Add `--against PATH` for comparison of
serialized shader fields, bindings and decompressed program tables. Use an
app or folder built with the same profile. LZ4 encoders can produce
different compressed bytes for identical tables.

With `--gpu`, the native checker compiles each distinct packed source at
Metal 2.3, verifies its entry point and stage, and creates the compute
pipelines on this Mac. It also links representative render pipelines
matched by hardware tier, shared keywords and varying layout. Attachment
formats include RGB expansion and any verified shared-color alternatives.
Every requested program and pipeline must return a matching success.
The CLI removes temporary source files on normal exit.

The linker submits no draws. These synthetic descriptors cover the
identified shader interfaces. A real frame can have additional vertex
layouts, render states or formats. Entries without an exact vertex match
appear under `unmatched_fragment_variants`. Their standalone stages are
compiled and they are excluded from the linked count.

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
  With the `packaging` feature, it also resolves CPU reads, inspects managed
  metadata, updates player settings and builds scene-wide warmup catalogs.
* `unity-mac` provides the shader CLI and the build and verification API.
* [`unity-packager`](crates/packager/src/) verifies an input inventory, selects a
  Mono player and class libraries from pinned archives, stages assets, seals
  the shader receipt and signs the native bundle. It accepts a player identity
  and package tree from a caller. It knows no Steam IDs, title names or launcher.
* [`foy-mac`](titles/foy/src/) owns the release locks, source package recipes,
  optional launcher, GPU tests, co-op constraints and installation lifecycle.
  Other titles need their own adapter, verified inputs and compatibility tests.
  IL2CPP, arbitrary native plug-ins and asset bundles are outside this scope.

Keep the Windows folder, generated programs and converted data outside Git.

## Sources

The [worker](../graphics/translate.cpp) calls [HLSLcc](../vendor/hlslcc/) directly.
The fork retains compiler fixes from MetalPort, including structured buffer
stride decoding and Metal constant layout. Keep the
[MetalPort license](notices/MetalPort-MIT.txt), [notices](notices/MetalPort-upstream.md),
[compute and program format license](notices/shaderconv-LICENSE.txt)
and [HLSLcc license](../vendor/hlslcc/license.txt).
