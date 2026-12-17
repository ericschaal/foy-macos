# Survival: Fountain of Youth profile

Run `./foy` from the [converter kit](../../README.md#convert). The shortcut
sets `UNITY_PORT_PROFILE` to [profile.toml](profile.toml). This directory
contains data and documentation only.

| File | Purpose |
| --- | --- |
| [profile.toml](profile.toml) | Player identity, Unity and Steam releases, omitted Windows plug-ins, package versions, renderer checks and protected co-op data |
| [Windows inventory](checksums/windows-26728037.json) | Sizes and SHA-256 digests of the executable and 227 data files for build `26728037` |
| [expected.json](expected.json) | Regression checks for the offline build, including assembly origins, shader placements, meshes, warmup and co-op |
| [Graphics notes](GRAPHICS.md) | Rendering behavior and measured results for this release |
| [Sources](SOURCES.md) | Provenance, license notices and dependency pins |

The profile keeps the bundle ID `local.foy.prototype`. The native player
therefore uses the existing Mac save location. It also checks the
`build_name` resource for `Coop_1842` and preserves six gameplay and
networking assemblies byte for byte. Test a real session with the
[Windows co-op checklist](../../diagnostics/CROSSPLAY.md) before release.

Use `make test-app` with the original Windows installation and a populated
cache to check this profile. See [developer checks](../../RELEASE.md#developer-checks)
for the environment variables and [the profile guide](../../cli/README.md)
for other games.
