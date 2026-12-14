# FOY Launcher

Include this companion with `./foy convert "/path/to/Windows install" --launcher`.
Sign in to Steam, then open **FOY Launcher** in Finder or run
`./foy play --launcher`. Keep the launcher beside the game, `manifest.json`
and `steam_appid.txt`.

The launcher has one optional **Anti-aliasing** control. Choose **Use game
setting** to follow the in-game menu. Choose **TAA** to keep temporal
anti-aliasing active through graphics preset changes. **FXAA**, **SMAA**
and **Off** are also available. With an [override](../postprocessing/README.md)
active, the menu can still show the game's saved value.

**Play** saves your selection and opens the local game with no launch
arguments. **Save** records the selection without starting the game.
**Restore Defaults** saves **Use game setting**. The game remains in
control of graphics presets, resolution and window mode.

The launcher and [converter](../converter/settings.py) share `foy-fixes.json`
beside the game. The camera reads it at the next launch, including when you
open the game directly in Finder. A missing file has the same effect as
`{"version":1,"aa":"game"}`. The launcher accepts only these two fields in
a regular UTF-8 file up to 4 KiB. Rerun the converter to migrate an older
installation. The launcher never writes inside a game bundle or profile.

If another writer changed the file, reopen the launcher to load its latest
contents. If an upgrade was interrupted, use the converter's recovery command
(`./foy recover` with the same output directory) before saving or playing.

## Developer checks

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
unique bundle IDs in a private directory. The test checks all five choices
and all three buttons, reads back the saved selection and verifies that
Launch Services supplied no game arguments. Only the test panel is captured. Its PNG stays
under `.build/launcher/`. The recorder contains no game or Steam code.
