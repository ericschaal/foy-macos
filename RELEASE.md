# Release checks

Distribute the converter source only. Keep the Windows installation, converted
app, downloaded packages, saves, logs and captures private. Review the
[source notices](titles/foy/SOURCES.md) before publishing.

## Repeatable checks

Run from the repository root on Apple silicon with a new output directory.
Use the same directory for every command that operates on this build.

```sh
export FOY_GAME_DIR="/path/to/Survival Fountain of Youth"
candidate="ports/Release Test"
./foy doctor --full
./foy convert -o "$candidate"
./foy verify --offline --gpu --json -o "$candidate"
./foy play --launcher -o "$candidate"
```

1. Check `foy-checks.json` for ARM64 binaries, shaders, hardware results and
   the co-op audit. With the bundled profile, expect `crossplay.auto_lights`,
   `crossplay.coop_patch` and `crossplay.saw_rack` to be true, five matching assemblies and
   `crossplay.network_tested` to be false. Run GPU verification on each
   target Mac.
2. Confirm MetalFX and shader warmup are checked and hang reports are off.
   Open the app from Finder with Steam closed. Check the prompt, sign in
   and retry. Save launcher settings and confirm direct play uses them.
   Check [display preference isolation](diagnostics/README.md#isolating-display-preferences)
   before changing resolution.
3. Reconvert into the same folder and confirm saved preferences persist.
   Set `launcher = false` under `[defaults]` in the profile and rebuild.
   Run `./foy fixes --reset -o "$candidate"`, then `./foy rollback -o "$candidate"`.
   Check that the previous launcher and settings return. Restore the profile.

## Open gameplay checks

Earlier M5 Pro tests include prototype builds. Repeat these checks on the
release candidate with disposable saves.

- **Automatic lights** — Leave an oil lamp, an empty lamp and a campfire
  together. Only the fueled lamp should switch at dusk and dawn. Try a
  manual change, sleep through dawn and refuel an empty lamp at night.
  Confirm a guest sees the owner's changes.
- **Co-op** — Run the [Mac and Windows join matrix](diagnostics/CROSSPLAY.md)
  in both directions. Compare house loading and resting items with and without
  the [co-op patch](integrations/packages/coop/README.md). Investigate
  [host freezes and loading, save and exit errors](diagnostics/ERRORS.md).
- **Weapon racks** — With the saw fix on both Macs, store all four saws,
  check their placement, save and rejoin. Have the guest retrieve each saw
  and check its durability. Remove all saws before testing with Windows.
- **Memory** — On a physical 8 GB M1, compare `memory = "game"` and
  `memory = "compact"` under `[defaults]` on the same route with a guest.
  Measure frame times, memory pressure and swap during travel and reloading. See the
  [M1 checks](cli/compatibility/README.md) and [previous measurements](diagnostics/README.md#compact-memory-measurements).
- **Graphics** — Check [waterline crossings](diagnostics/README.md#underwater-camera),
  [ocean gaps](diagnostics/VIEWER.md#ocean-coverage), particle instancing,
  [selection outlines with MetalFX](diagnostics/README.md#selection-and-ambient-occlusion)
  and [cold and repeat shader warmup](diagnostics/README.md#measuring-shader-warmup).
- **Input** — Test the graphics menu with mouse and controller, a physical
  Xbox controller and [Steam Input remapping](integrations/packages/input/README.md#steam-input-and-live-verification).

## Developer checks

`./foy test` runs the Rust workspace checks, including tests for interrupted
installation, rollback, profile handling and input validation. Native
fixtures use temporary applications with a substitute Unity entry point.
`make test-ui` checks the same-process launcher handoff and signed rollback
between embedded and game-only layouts.
With a populated cache, `make test-app` builds an isolated, signed player
using the actual inputs and checks its contents. Set `UNITY_PORT_GAME_DIR` and
`UNITY_PORT_CACHE` to use paths outside the checkout. The defaults are
`game/` and `.build/`. Override `UNITY_PORT_PROFILE` to select another
profile. The test compares the result to the optional `expected.json`
beside the profile. It does not launch a player or need Steam.

The Git checkout keeps research and experimental source under `experiments/`.
The release kit excludes that directory. The old automated viewer and host
runners are in Git revision `fec3113`. Use the normal game menus for current
gameplay checks.

### Package the converter

```sh
git diff --check
make source
rev=$(git rev-parse --short HEAD)
(cd dist && shasum -a 256 -c "unity-mac-$rev.tar.gz.sha256" "foy-mac-$rev.tar.gz.sha256")
```

Each archive reflects committed sources only. Extract the framework kit alone
and run `make test test-native test-gpu` without a title checkout.
Extract the `foy-mac` converter kit into a separate directory
and repeat the checks above with the original Windows files outside the kit.
Verify with an empty translation cache and the pinned vendor inputs alone.
For an offline test, prepopulate Cargo and the vendor cache. No Python
interpreter, copied assemblies or previously converted app should be available.

## Supporting another build

A mismatched file is a reason to check the original installation. Never
accept a new version by changing the hash list alone. Reinspect the player
version, scripting backend, shader and compute layouts, package identities,
network version, scene inventory and Steam SDK. Reproduce the baseline
package behavior from source, then verify every intentional difference.
Review the [vendored sources](titles/foy/SOURCES.md) before updating them.
