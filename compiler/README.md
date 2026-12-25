# Unity compiler and macOS packager

This directory is a complete Rust workspace for Apple silicon. It includes
the shader compiler, app packaging libraries, native Metal tools, runtime
release descriptors and third-party notices. Build it on its own with
stable Rust, Cargo, CMake and the Xcode macOS SDK. Select Xcode with
`DEVELOPER_DIR` if needed. No Unity Editor, Python, Windows installation or
separate game project is required to build or test the framework.

## Build

Run `make` in the workspace root. `make cli` builds the Rust shader CLI.
For Rust-only translation, `target/release/unity-mac` can run by itself.
`make tools` builds the C++ worker `unity-hlslcc` and the Metal validators
`check` and `check-links`. Keep the helpers beside the CLI or pass `--tools DIR`.
The CLI writes JSON to stdout and progress to stderr. Its default translation
cache is `~/Library/Caches/unity-mac`.

In a Git checkout, `make source` exports this committed directory to
`dist/unity-mac-<revision>.tar.gz` at the Git root. Extract into an empty
directory and run the same commands there. For offline builds, prepopulate
Cargo's registry cache and set `CARGO_NET_OFFLINE=true`.

## Rust HLSLcc and shader library

The [Rust compiler](crates/hlslcc/) translates SM4/5 graphics and
SM5 compute DXBC to Metal. Run `make shaders` to build it and fetch the pinned
Unity built-ins, Post Processing and Crest sources. The [shader library guide](shaders/)
covers FXC and vkd3d surveys, replay, GPU readback and paired Metal timings
against the C++ worker. See the [M5 Pro results](shaders/RESULTS.md).
Use `make replay-tools` for the [Metal profiling and shader replay loop](shaders/PROFILING.md).
It links GPU costs in a captured frame to verified shaders and tests a new
Rust build against saved C++ or Rust Metal on the same inputs.
The [local player survey](shaders/README.md#survey-a-local-unity-player)
can also check shipped DXBC from a Unity Data directory, including
IL2CPP players and local UnityFS bundles, without starting the game.
The [compiler map](crates/hlslcc/README.md) explains the pass order,
value tracking and correctness checks.

Choose the same `--backend` for `plan`, `compile` and `build`. Each backend
uses separate cache keys derived from the executables it actually needs.

| Backend | Translation | Required executables |
| --- | --- | --- |
| `cpp` (default) | Bundled C++ translator | CLI and worker |
| `rust` | Rust for every job. Any unsupported layout fails the build. | CLI |
| `hybrid` | Rust with C++ fallback for raw byte-address views only | CLI and worker |

Both Rust paths support structured buffers and compute counters. The
[Unity adapter](crates/unity/src/translation.rs) supplies the pipeline layout.
For GPU verification add both Metal validators, regardless of backend.

## Inspect and translate a project

Use a Windows x64 Unity 2022.3 Mono player with loose serialized assets
and D3D11 Shader Model 4 or 5 programs. Keep the original data unchanged.

```sh
game="/path/to/Windows installation"
tool=target/release/unity-mac
"$tool" inspect "$game" --round-trip
"$tool" plan "$game"
"$tool" build "$game" --output target/first.shaderpack
"$tool" verify target/first.shaderpack --source "$game" --gpu
"$tool" plan "$game" --backend rust
"$tool" build "$game" --backend rust --output target/rust.shaderpack
"$tool" verify target/rust.shaderpack --source "$game" --gpu
```

The schema generator uses Unity 2022.3.7 and the reader checks actual type
hashes. The settings pass requires a single D3D11 graphics backend and
compiler. Unsupported layouts and detected Addressables require more work.
IL2CPP conversion and asset bundle rewriting are outside this scope.

## Build a playable app

Use a separate Cargo project with path dependencies on
[`unity-packager`](crates/packager/) and [`unity-serialized`](crates/unity/)
with the latter's `packaging` feature enabled. See the [type-checked staging
example](crates/packager/src/lib.rs). The caller owns title-specific policy.

1. Supply a trusted inventory of the original Windows files and check it
   with `Installation::inspect`. Use `Installation::inventory` to collect
   a candidate list for review. A candidate cannot authorize packaging. For Unity 2022.3.7f1, call
   `unity_packager::UNITY_2022_3_7F1.provision(cache, offline)` for the
   Apple silicon Mono player. The [release descriptor](runtime/2022.3.7f1.json)
   and [runtime checksums](runtime/2022.3.7f1-mono.json) ship with this kit.
   The cache holds the selected files only. Existing installer archives in
   `<cache>/runtime/` remain untouched.
2. Point `Compilation.input.tools` to the built helpers. Use `bundle::build`
   to create a checked shader pack. For strict Rust translation use
   `bundle::build_with_backend` with `ShaderBackend::Rust`.
   A profile is optional.
3. Stage the bundle in an empty private directory with `Bundle::stage`.
   The caller supplies any rebuilt managed DLLs under `Resources/Data/Managed`,
   compatible macOS native libraries under `PlugIns` and notices under
   `Resources/Notices`. Check the list of omitted Windows plug-ins.
4. Apply the required mesh and player settings changes. Select optional
   passes such as GPU Instancer or scene warmup only when appropriate.
   Warmup requires a corresponding runtime consumer.
5. Supply a bundle identity and finish with the vendor entry point or a
   staged custom entry. `Bundle::finish` seals the shader receipt and signs
   the app. Use `audit_binaries` and `bundle::verify_receipt` before publishing.
   Verify the title's own startup, graphics, save and networking behavior.

The pinned inventory includes a selection of Mono class libraries for
Windows and macOS. Check that the selected libraries cover the input
before treating other DLLs as game code. For a different selection or
compatible player version, supply a `UnityRelease` with its own audited
descriptor and inventory. Each pair has a separate cache key.

## Tests

* In a Git checkout, `make test-source` exports the committed framework,
  runs `test` and `test-native`, and builds `replay-tools` in an isolated
  temporary directory. This catches build inputs missing from the kit.
* `make test` runs formatting, Clippy, workspace tests and Rust examples.
* `UNITY_MAC_CACHE=/absolute/path/to/cache make test-runtime` checks the
  pinned player and managed libraries offline, using a populated cache.
* `make test-native` adds a standalone integration check. It builds a
  read-only Unity project in a temporary directory, translates vertex,
  fragment and compute DXBC with each backend, checks cache isolation
  and verifies source and output integrity.
* `make test-gpu` adds Metal compilation, compute pipeline creation and
  render pipeline linking on a local GPU. The [draw tests](crates/unity/src/tests/native/draws.rs)
  read programs back from the packed assets. They check seven sampler states
  and 80 storage draws per backend under Metal API and shader validation.
* `make test-replay PLAYER_DATA="/path/to/Survival Fountain of Youth_Data"`
  checks the [capture and replay loop](shaders/PROFILING.md) end to end
  with a frozen Rust reference and two real GPU captures.

## Commands

`inspect` accepts a Windows installation, executable or `*_Data` folder. It
lists loose shader objects in Unity 2022.3 serialized files and the extra
built-ins. The optional round trip checks every original object byte without
writing to the installation. Exit 2 indicates a reported eligibility blocker.
Inspection does not establish that the game is playable.

`plan` reads D3D11 programs and reconstructs reflection, including compute
counter usage. It selects compatible passes and plans buffer and sampler
layouts across variants. Add `--full` for JSON with every job and its
destinations. The plan records a toolchain digest for each stage.
Use `--tools DIR` to select an alternate native helper build.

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

The optional `--profile PATH` takes a JSON object with `version` set to 1,
the exact `unity` version string and an `identical_color_targets_tag`
identifier. It tags passes where all variants provably produce identical
color targets. Use it only with a compatible runtime consumer.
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
Rendering, signing and online play require separate verification.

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
  and package tree from a caller. The caller controls the application identity and startup behavior.

Keep the Windows folder, generated programs and converted data outside Git.

## Sources

The [worker](graphics/translate.cpp) calls [HLSLcc](vendor/hlslcc/) directly.
The fork retains compiler fixes from MetalPort, including structured buffer
stride decoding and Metal constant layout. Keep the
[MetalPort license](notices/MetalPort-MIT.txt), [notices](notices/MetalPort-upstream.md),
[compute and program format license](notices/shaderconv-LICENSE.txt)
and [HLSLcc license](vendor/hlslcc/license.txt).
