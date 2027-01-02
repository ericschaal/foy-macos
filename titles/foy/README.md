# Survival: Fountain of Youth profile

Run `./foy` from the [converter kit](../../README.md#convert). The shortcut
sets `UNITY_PORT_PROFILE` to [profile.toml](profile.toml). This directory
contains data and documentation only.

| File | Purpose |
| --- | --- |
| [profile.toml](profile.toml) | Player identity, game fixes, build settings, initial player preferences, package versions and co-op checks |
| [Windows inventory](checksums/windows-27697416.json) | Sizes and SHA-256 digests of the executable and 227 data files for build `27697416` |
| [expected.json](expected.json) | Regression checks for the offline build, including assembly origins, shader placements, meshes, warmup and co-op |
| [Graphics notes](GRAPHICS.md) | Rendering behavior and measured results for this release |
| [Sources](SOURCES.md) | Provenance, license notices and dependency pins |

The profile keeps the bundle ID `local.foy.prototype`. The native player
therefore uses the existing Mac save location. The converter checks the
`build_name` resource for `master_1861` and verifies all six gameplay and
networking assemblies, including the saw fix below. Test a real session with the
[Windows co-op checklist](../../diagnostics/CROSSPLAY.md) before release.

Use `make test-app` with the original Windows installation and a populated
cache to check this profile. See [developer checks](../../RELEASE.md#developer-checks)
for the environment variables and [the profile guide](../../cli/README.md)
for other games.

## Automatic lights

The [profile](profile.toml) enables `auto_lights = true` under `[patches]`.
After quitting the game, run `./foy convert` to install it. To remove it,
set the switch to `false` and convert again.

The [mod](../../integrations/packages/lights/AutoLights.cs) uses the game's
daylight hours. It lights fueled lamps at 9 p.m. and extinguishes them at
6:30 a.m., including during sleep. It also checks the time when you load
a region, finish a lamp or refill an empty one. You can still switch a lamp
manually. It stays that way until the next dawn, dusk or reload unless
weather or an empty tank puts it out.

This covers the Lamp, Primitive Lamp, Natives' Lamp, Pumpkin Lantern, Moon
Lantern and the Ark's wall lamps. Automatic ignition skips the fire-starting
action. Oil burns at the usual rate. Campfires, workstations, handheld
torches and fixed island and temple lights are unaffected.

In co-op only the player who owns a lamp can automate it. A new owner
may reset the lamp to match the time of day. Install the mod on each
player's Mac for coverage when ownership changes. It works with either
setting of `patches.coop` and uses the game's existing synchronization.
Check for `crossplay.auto_lights` in `./foy verify --offline --json`.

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

## Saws on weapon racks

The [profile](profile.toml) sets `saw_rack = true` under `[patches]`.
Run `./foy convert` after quitting the game to apply it.

The weapon rack normally accepts only items that can go in a hand slot.
The [patch](../../cli/src/saw_rack.rs) lets you store stone,
obsidian, copper and iron saws there. They remain crafting tools, keep their
durability and occupy one of the 13 slots each. The rack displays the blades
upright.

Only the Mac copy of `Assembly-CSharp.dll` changes among the six checked
assemblies. The converter checks the exact original and patched digests
and reads back the four display poses. Verification reports
`crossplay.saw_rack` as true and five matching assemblies.

This works independently of `patches.coop`. Use it in solo play or with
everyone on the same patch. An unpatched player can reject a saw when
receiving the rack's contents. Empty the rack of saws before returning
to a build with `saw_rack = false` or playing with Windows clients.

Run the inventory and signed app tests with a verified Windows installation
and a populated cache.

```sh
cargo test --locked --release -p unity-port saw_rack -- --ignored
make test-app
```
