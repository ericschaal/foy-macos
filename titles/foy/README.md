# Survival: Fountain of Youth profile

Run `./foy` from the [converter kit](../../README.md#convert). The shortcut
sets `UNITY_PORT_PROFILE` to [profile.toml](profile.toml). This directory
contains data and documentation only.

| File | Purpose |
| --- | --- |
| [profile.toml](profile.toml) | Player identity, game fixes, build settings, initial player preferences, package versions and co-op checks |
| [Windows inventory](checksums/windows-27436499.json) | Sizes and SHA-256 digests of the executable and 227 data files for build `27436499` |
| [expected.json](expected.json) | Regression checks for the offline build, including assembly origins, shader placements, meshes, warmup and co-op |
| [Graphics notes](GRAPHICS.md) | Rendering behavior and measured results for this release |
| [Sources](SOURCES.md) | Provenance, license notices and dependency pins |

The profile keeps the bundle ID `local.foy.prototype`. The native player
therefore uses the existing Mac save location. It also checks the
`build_name` resource for `Coop_1854` and preserves six gameplay and
networking assemblies byte for byte. Test a real session with the
[Windows co-op checklist](../../diagnostics/CROSSPLAY.md) before release.

Use `make test-app` with the original Windows installation and a populated
cache to check this profile. See [developer checks](../../RELEASE.md#developer-checks)
for the environment variables and [the profile guide](../../cli/README.md)
for other games.

## Sloped roofs

The original placement box reaches about 1.7 cm into a normal roof at a
valley. During construction, the game also checks the larger rain collider.
With `roof_valleys = true` under `[patches]`, the converter trims 18 cm
from the lower end of each slope's placement box. This also gives objects
in that narrow strip more clearance. Snapping points, support rules,
solid colliders and rain coverage stay unchanged.

To check in game, build two adjacent peaks (`/\/\`) with walls under the
low edges. Try both tiers in either order, including a blueprint at the
middle join. The valley should snap and a second roof in the same space
should still be blocked. Each player checks their own placements locally.
