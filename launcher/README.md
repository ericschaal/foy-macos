# FOY Launcher

Include this companion with `./foy convert "/path/to/Windows install" --launcher`.
Sign in to Steam, then open **FOY Launcher** in Finder or run
`./foy play --launcher`. Keep the launcher beside the game, `manifest.json`
and `steam_appid.txt`.

Under **Anti-aliasing**, choose **Use game setting** to follow the
in-game menu. Choose **TAA** to keep temporal
anti-aliasing active through graphics preset changes. **FXAA**, **SMAA**
and **Off** are also available. With an [override](../postprocessing/README.md)
active, the menu can still show the game's saved value.

**Warm up shaders** is off by default. Enabling it may reduce stutter
and increase loading time. You can try it with any anti-aliasing choice.
If the checkbox is unavailable, update the game with the converter.
For a one-time full pass, quit the game and run
`./foy play --prepare-shaders` from the converter directory. This opens
the game directly and may delay startup by several minutes. It does
not change the checkbox.

**Play** saves both settings and opens the local game through Launch
Services. **Save** records them without starting the game.
**Restore Defaults** saves **Use game setting** and turns off shader
warm-up. The game controls graphics presets, resolution and window mode.

Use the same settings from the CLI with `./foy fixes --prewarm`,
`./foy fixes --no-prewarm` or `./foy fixes --aa taa --prewarm`.
Each command preserves any choice you leave out. The same options work
during conversion. Use `./foy fixes --reset` to restore both defaults.

The launcher and [converter](../converter/settings.py) share `foy-fixes.json`
beside the game. Changes apply at the next launch, including when you
open the game directly in Finder. A missing file has the same effect as
`{"version":1,"aa":"game"}`. With shader warm-up enabled the file contains
`{"version":1,"aa":"game","prewarm":true}` for the default AA choice.
The optional `prewarm` field accepts only a JSON boolean. Omitting it
or setting it to `false` turns warm-up off. Use a regular UTF-8 file
up to 4 KiB. Rerun the converter to migrate an older
installation. The launcher never writes inside a game bundle or profile.

The converter builds a small [native player entry point](PlayerEntry.mm)
against the bundled Unity library. It uses the same [settings reader](ReadSettings.m)
as the launcher. With warmup enabled, it requests Unity's
[`-max-async-pso-job-count 1`](https://docs.unity3d.com/2022.3/Documentation/Manual/PlayerCommandLineArguments.html)
before entering the engine. This works from Finder and the CLI too.
Existing arguments pass through unchanged. An explicit job count takes
precedence. The renderer skips warmup if it cannot confirm a positive
count. It never falls back to running shaders on dummy geometry.

If another writer changed the file, reopen the launcher to load its latest
contents. If an upgrade was interrupted, use the converter's recovery command
(`./foy recover` with the same output directory) before saving or playing.

## Developer checks

The game [entry builder](entry.py) runs 21 checks with a
[stand-in for PlayerMain](EntryFixture.cpp). They cover the app folder,
missing or invalid settings, argument preservation, explicit overrides
and return codes. The converter records a digest of the signed executable
and checks it when verifying the warmup plan.

Build in a fresh staging directory on Apple silicon with Xcode selected.

```sh
python launcher/build.py .build/launcher-example
```

The builder runs a Foundation-only test program against a disposable
fixture before signing the ARM64 bundle. It checks the Python and native
settings formats in both directions, directory locking,
conflicting edits, malformed and linked files, interrupted upgrades and
diagnostic app rejection. Neither the game nor the launcher UI opens during
the build. An optional preview shows a disabled panel for four seconds
without reading installation settings or opening a game.

```sh
".build/launcher-example/FOY Launcher.app/Contents/MacOS/FOYLauncher" --preview
```

Run `python3.13 -B launcher/smoke.py` from a logged-in Mac desktop for an
end-to-end check. A disposable launcher and a small argument recorder use
unique bundle IDs in a private directory. The test checks all five AA choices,
the shader warm-up checkbox and all three buttons. It reads back both settings
and verifies that Launch Services supplied no game arguments. Only the test
panel is captured. Its PNG stays
under `.build/launcher/`. The recorder contains no game or Steam code.
