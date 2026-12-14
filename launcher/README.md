# FOY Launcher

Include this companion with `./foy convert "/path/to/Windows install" --launcher`.
Start it from Finder or run `./foy play --launcher`. It sits beside the playable game, `manifest.json`
and `steam_appid.txt`. Sign in to Steam first. Open **FOY Launcher**, choose
anti-aliasing, resolution and window mode, then select **Play**. Play saves
pending choices and opens the local game through macOS. **Save** records
the choices without starting the game. **Restore Defaults** sets all three
menus to **Use game setting** and saves that selection.

The launcher and [converter](../converter/settings.py) share
`foy-fixes.json` in the output directory. A missing file leaves all three
decisions to the game. The launcher retains a custom resolution set by the
CLI. It only supplies Unity's screen arguments when you choose a resolution
or window mode. The converted player's camera policy reads the anti-aliasing
choice directly at the next launch, even when you open the game in Finder.
The [AA override](../postprocessing/README.md) survives applying graphics
settings. The in-game menu can still show Off while TAA is active. Size
and window mode are startup requests. The game can change them during play.
The launcher never writes inside a game bundle or profile. Memory budgets
are baked into the app by the converter's `--memory` option.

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
settings formats in both directions, screen arguments, directory locking,
conflicting edits, malformed and linked files, interrupted upgrades and
diagnostic app rejection. Neither the game nor the launcher UI opens during
the build. An optional preview shows a disabled panel for four seconds
without reading installation settings or opening a game.

```sh
".build/launcher-example/FOY Launcher.app/Contents/MacOS/FOYLauncher" --preview
```

Run `python3.13 -B launcher/smoke.py` from a logged-in Mac desktop for an
end-to-end check. A disposable launcher and a small argument recorder use
unique bundle IDs in a private directory. The test operates the AppKit menus
and buttons, checks the saved settings and verifies what Launch Services
delivers to the recorder. Only the test panel is captured. Its PNG stays
under `.build/launcher/`. The recorder contains no game or Steam code.
