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
* `shader_backend` selects `cpp` (default), `rust` or `hybrid`.

Select gameplay fixes under `[patches]`. Omitted switches default to
`false`. The [FoY profile](../titles/foy/profile.toml) enables all four.

```toml
[patches]
auto_lights = true
coop = true
roof_valleys = true
saw_rack = true
```

The `auto_lights` switch adds [automatic oil lamps](../titles/foy/README.md#automatic-lights)
on Fountain of Youth build `27436499`. The independent `coop` switch adds
the co-op DLL and startup hook. It requires `receive_patch_sha256` in the
separate `[coop]` table. The other two
switches adjust [sloped roof placement](../titles/foy/README.md#sloped-roofs)
and enable [saw storage](../titles/foy/README.md#saws-on-weapon-racks)
on Fountain of Youth build `27436499`.

Put build settings and initial player preferences under `[defaults]`.
For example, the following profile section uses two shader workers and
smaller texture budgets.

```toml
[defaults]
jobs = 2
memory = "compact"
launcher = true
metalfx = true
prewarm = true
hang_reports = false
```

Each build uses the selected `jobs` (positive integer, default 4),
`memory` (`"game"` by default or `"compact"`) and `launcher` (default false).
`metalfx`, `prewarm` and `hang_reports` default to false and initialize
fresh installs. Updates preserve saved player preferences. The launcher
and enabled player preferences require `runtime = true`.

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
| `runtime = true` | Enable the [native entry and settings](../runtime/native/README.md). Requires Steamworks.NET and post-processing. Set `launcher = true` under `[defaults]` to embed the panel. |
| `gpu_instancer = true` | Validate GPU Instancer settings and run the [dispatch tests](compatibility/README.md). |
| `crest = true` | Run the [Crest and FFT probes](compatibility/README.md) for the supported kernel layouts. |
| `[coop]` | Check the named text `resource` against `version` and protect the listed `assemblies`. The optional `receive_patch_sha256` pins the [co-op DLL](../integrations/packages/coop/) when `patches.coop` is enabled. |

Put top-level fields before the first TOML table. Start with only the
integrations your title requires. A profile cannot replace a DLL listed
in `coop.assemblies` with an arbitrary binary. The converter accepts one
separately pinned `Assembly-CSharp.dll` for `patches.saw_rack` on FoY build
`27436499` and reports it as rebuilt.

## Regression tests

Run `make test` for the shared code and `make test-ui` for signed synthetic
players. With the environment above and cached dependencies, `make test-app`
builds a disposable app, checks it offline and leaves the installed game
alone. An optional `expected.json` next to the profile maps JSON pointers
under `/manifest`, `/verification` or `/assembly_origins` to expected values.
These assertions are test inputs only. They never alter a build.
