# Converting another Unity title

The CLI loads a TOML file at runtime. It can build a stock Apple silicon
player without Steam, a launcher or changes to the compiler. Use a separate
output folder and a unique bundle identifier for each game. Unity uses the
identifier for local preferences and may use it for save data.

## Supported inputs

Start with a Windows x64 Unity 2022.3.7f1 Mono player with loose Unity
assets and Direct3D 11 shaders. Keep the executable and its matching
`_Data` directory together. The [compiler](../compiler/README.md) describes
supported shader layouts. IL2CPP, Addressables, asset bundle conversion,
other player versions and missing macOS native libraries need more work.

Use an Apple silicon Mac, Xcode, Cargo, CMake and Git. The
[managed integrations](../integrations/README.md) also need ARM64 .NET.
Supply only trusted profiles and audited Windows inputs. A file digest
detects changes to an approved release. It cannot establish that the
release itself is safe.

## Profile

A minimal profile for a player named `Crystal Basin.exe` looks like this.
Leave the digest empty until you have reviewed the inventory.

```toml
id = "crystal-basin"
product = "Crystal Basin"
executable = "CrystalBasin"
identifier = "local.example.crystal-basin"
unity = "2022.3.7f1"
build = "1"
inventory = "windows.json"
inventory_sha256 = ""
```

* `id` uses lowercase ASCII letters, digits and hyphens. It identifies the
  conversion and names the verification receipt.
* `product` is the Windows filename stem and the Mac app name.
  `executable` names the ARM64 binary inside the app.
* `build` is a string of numeric components separated by dots. For a Steam
  release use the Steam build number.
* `inventory` is relative to the profile directory. Both files must be
  regular files. Unknown profile keys and unrecognized packages are errors.
* `shader_backend` selects `cpp` (default), `rust` or `hybrid`. Override it
  for a single conversion with `--shader-backend`.
* `coop_patch = true` includes the pinned co-op patch by default.
  It requires `receive_patch_sha256` in `[coop]`. Use `--coop-patch` or
  `--no-coop-patch` to override the profile for a single conversion.
  The opt-out omits the DLL and startup hook, restoring the original
  item physics, bed exits, docking, scene loading and message formats.
* `foy_roof_valleys = true` adjusts the two sloped roof placement boxes
  for Fountain of Youth build `27436499`. It applies independently of
  the co-op patch.

## Recording the Windows files

```sh
./unity-port --profile /path/to/profile.toml inventory "/path/to/Windows install"
```

This creates `windows.json` beside the profile and prints its SHA-256 digest.
It refuses to overwrite an existing file or write into the Windows installation.
Review the recorded paths, hashes and native plug-ins against your trusted
release. Set `inventory_sha256` in the TOML to the printed digest only after
that review. Every other command requires a matching inventory. Use a new
inventory filename for a new build.

The inventory contains `build` (or `steam_build` for Steam) and `files`. Each key under `files` is a path
relative to the Windows installation. Each value is the byte size and
SHA-256 of that file. Include the executable and every file below `_Data/`.
Keep the Mono DLLs directly in `_Data/Managed/`. The profile loader uses
the player and package inventories to resolve the Mac assemblies in advance.
It rejects missing or replaced network dependencies before downloading or
building anything. Exclude the rest of the Steam library. This abbreviated
example shows the shape of the data.

```json
{
  "build": "1",
  "files": {
    "Crystal Basin.exe": [68608, "64da987ee6d45f4b1ff51039a3544c2c47fb97afcf8e588bae69fe648326060f"]
  }
}
```

## Conversion and verification

```sh
export UNITY_PORT_PROFILE="/path/to/profile.toml"
export UNITY_PORT_GAME_DIR="/path/to/Windows install"
./unity-port doctor --full
./unity-port convert -o "ports/Crystal Basin"
./unity-port verify -o "ports/Crystal Basin" --offline --gpu --json
./unity-port play -o "ports/Crystal Basin"
```

An explicit `--profile FILE` before the command takes precedence over the
environment. `--cache DIR` or `UNITY_PORT_CACHE` selects the dependency and
shader cache. The default is `.build/`. Use `--offline` once Cargo and the
vendor inputs are cached.

Conversion stages and verifies the app before publishing it. Keep
`manifest.json`, `<id>-checks.json` and any generated settings or Steam
files beside the app. Updates preserve the previous build in the output
folder. Use `rollback` to restore it or `recover` after an interrupted
publication. A previous format that lacks the current manifest or sidecars
requires a fresh output directory.

## Optional integrations

| Profile field | Behavior |
| --- | --- |
| `windows_plugins` | Exact list of filenames under `_Data/Plugins/` that the Mac build omits. Review each dependency and its Mac replacement before adding it. |
| `[packages]` | Select specific [source builds](../integrations/README.md). Matching upstream version numbers alone are insufficient. |
| `steam_id` | Decimal Steam app ID as a string. Requires `packages.steamworks`. The CLI checks any included app manifest and writes `steam_appid.txt` beside the app. |
| `runtime = true` | Enable the [native entry and settings](../runtime/native/README.md). Requires Steamworks.NET and post-processing. Add `--launcher` during conversion for an embedded panel. |
| `[defaults]` | With `runtime = true`, set `launcher`, `metalfx` and `prewarm` for fresh installs. Each defaults to false. Saved choices take precedence on updates, and explicit CLI flags override both. |
| `gpu_instancer = true` | Validate GPU Instancer settings and run the [dispatch tests](compatibility/README.md). |
| `crest = true` | Run the [Crest and FFT probes](compatibility/README.md) for the supported kernel layouts. |
| `[coop]` | Check the named text `resource` against `version` and preserve listed `assemblies` byte for byte. An optional `receive_patch_sha256` pins the [co-op DLL](../integrations/packages/coop/) for `convert --coop-patch`. |

Put top-level fields before the first TOML table. Start with only the
integrations your title requires. A rebuild of a gameplay or network DLL
listed in `coop.assemblies` is rejected.

## Regression tests

Run `make test` for the shared code and `make test-ui` for signed synthetic
players. With the environment above and cached dependencies, `make test-app`
builds a disposable app, checks it offline and leaves the installed game
alone. An optional `expected.json` next to the profile maps JSON pointers
under `/manifest`, `/verification` or `/assembly_origins` to expected values.
These assertions are test inputs only. They never alter a build.
