# Survival: Fountain of Youth on Apple silicon

`foy` is an unofficial converter that builds a native macOS app from your
Windows Steam copy of **Survival: Fountain of Youth**. It leaves the Windows
installation untouched. The game runs on Apple silicon with Metal, without
Wine or Rosetta.

This version supports **Steam build `27697416`** ([Hotfix 1861](https://steamdb.info/patchnotes/27697416/)).
You need to own the game and sign in to Steam on your Mac to play.
Keep the converted app for personal use. No game files are included.

## Convert

You’ll need an Apple silicon Mac with Metal, Xcode with the macOS 13 SDK or
newer, stable Rust with Cargo, CMake, Git and an ARM64 .NET runtime.
Allow room for a copy of the 24.4 GB game and about 4 GB of temporary Unity
downloads. The first conversion needs internet access.

Copy the Windows installation to your Mac. Keep `Survival Fountain of Youth.exe`
and `Survival Fountain of Youth_Data/` together. From the repository root,
set the path to the folder containing both and run the following commands.

```sh
export FOY_GAME_DIR="/path/to/Survival Fountain of Youth"
./foy doctor --full
./foy convert
./foy play --launcher
```

`doctor --full` checks your tools and hashes the game files.
If a hash fails, check the build number and restore any modified files.
Conversion builds the tools automatically and writes the app to `out/`.
To customize the build, edit [`titles/foy/profile.toml`](titles/foy/profile.toml)
and run `./foy convert` again. Quit the game first.

Click **Play** in the launcher. The first launch can take several minutes
while the game warms up shaders.
After that, open `out/Survival Fountain of Youth.app` in Finder for settings
or run `./foy play` to skip the launcher. Steam’s own **Play** button
targets Windows and can report “Invalid platform” on macOS.

## How it works

The [converter](titles/foy/README.md) pairs your game data with the ARM64
Unity 2022.3.7f1 player. Mono runs the game with the fixes selected in the
profile. The [shader compiler](titles/foy/GRAPHICS.md) translates
Direct3D bytecode to Metal, and the converter rebuilds platform-specific
packages, tests the shaders on your GPU and signs the app locally.

## What changes in the Mac build

The [FoY profile](titles/foy/profile.toml) enables these changes by default.
Edit `[patches]` to switch gameplay changes on or off independently.

| Area | Change |
| --- | --- |
| [Automatic lights](titles/foy/README.md#automatic-lights) | Fueled lamps and lanterns turn on at 9 p.m. and off at 6:30 a.m. in game. Manual changes last until the next switch or reload. Set `auto_lights = false` for manual control only. |
| [Co-op](integrations/packages/coop/README.md) | Protects resting items during joins, keeps items falling after supports are removed and speeds up [scene loading](integrations/packages/coop/README.md#fast-join) between patched players. Set `coop = false` to omit the co-op package. |
| [Weapon racks](titles/foy/README.md#saws-on-weapon-racks) | Store stone, obsidian, copper and iron saws upright. **Every co-op player needs this fix** to store saws safely. Remove saws before playing with an unpatched client or setting `saw_rack = false`. |
| [Boat docking](integrations/packages/coop/README.md#boat-docking) | The co-op patch sends the boat’s position and heading together when it snaps to a dock. This keeps the passenger’s copy from arriving sideways in the pier. |
| [Waking under a roof](integrations/packages/coop/README.md#bed-exits) | If a sloped roof blocks the usual bed exit, the sleeper gets up where they stood before lying down. Each co-op player needs the fix on their own Mac. |
| [Sloped roofs](titles/foy/README.md#sloped-roofs) | With `roof_valleys = true`, normal and improved slopes can meet at both peaks and valleys (`/\/\`). In co-op, have the player using the updated app place the roof. |
| [Frame pacing](runtime/native/README.md#metal-presentation) | Unity renders directly to the display surface to avoid showing older frames and limits buffering to reduce delay. |
| [Rendering](titles/foy/GRAPHICS.md#masked-volume-effects) | Preserves scene detail behind underwater fog and other masked effects. [TextMesh Pro](integrations/packages/text/README.md) skips unused glyphs that triggered Metal validation errors. |
| [Controllers](integrations/packages/input/README.md) | Maps Mac Xbox controller inputs to the game’s Windows bindings and keeps the original PlayStation layouts. |
| [Steam](integrations/packages/steam/README.md) | Uses the native Mac Steam library and prompts you to open Steam if it’s closed. |

### Build and launch settings

Under `[defaults]` in the profile, set `jobs` to limit parallel shader work,
`memory = "compact"` for smaller texture budgets or `launcher = false` to
omit the settings panel. Each conversion reads those choices.

The remaining defaults initialize a fresh install. Updates preserve the
settings you saved in the launcher or with `./foy fixes`.

| Option | Effect |
| --- | --- |
| MetalFX Spatial (`metalfx = true`) | Renders gameplay at 75% of each dimension and upscales it, keeping the HUD at full resolution. Requires macOS 13 or later and a supported GPU. |
| Warm up shaders (`prewarm = true`) | Moves some shader work to startup to reduce first-use stutter. The first pass can take several minutes. |
| Save local hang reports (`hang_reports = false`) | When enabled, records thread samples during long stalls. Run `./foy hangs` for a summary. Review raw reports for private paths before sharing. |

Use `./foy fixes --reset` to turn all three off without rebuilding.

## Known limitations

- **Co-op is experimental.** Match the Photon region and `master_1861` version.
  A Mac host saved and reloaded a private world, but [Windows cross-play](diagnostics/CROSSPLAY.md)
  remains unverified in both directions. Two [host freezes](diagnostics/ERRORS.md#host-freezes)
  required force-quitting. Back up your world before testing.
- Testing used an M5 Pro. Performance on an 8 GB M1 remains unverified,
  even with compact memory settings. A Bluetooth DualSense worked in play.
  Physical Xbox controllers and Steam Input remapping still need testing.

## Verify, update and recover

Keep the app and its companion files together in `out/`. With
`FOY_GAME_DIR` set, run `./foy verify --offline --gpu` to check the installation.
If an older installation fails verification, build in a fresh folder with
`./foy convert -o "ports/New Build"`. Pass the same `-o` path to
`verify`, `play` and other commands that use that installation.

Quit the game and launcher before rerunning `./foy convert` to update.
Use `./foy rollback` to restore the previous build and its settings, or
`./foy recover` after an interrupted update. Neither restores saved games.

In Finder, open **Go → Go to Folder** and enter
`~/Library/Application Support/local.foy.prototype/`. Back up `saves/` for
solo play and the entire `saves_coop/` folder, including `players/`, for co-op.

See `./foy --help` for commands, [release checks](RELEASE.md) for testing,
[dependency credits](titles/foy/SOURCES.md) for sources and notices, and
[the profile guide](cli/README.md) for adapting the converter to another game.

## License

The original code and documentation in this project are available under the
[MIT License](LICENSE). [Third-party components](titles/foy/SOURCES.md)
retain their own licenses. The MIT license does not cover the game or its assets.
