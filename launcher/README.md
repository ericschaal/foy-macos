# FOY Launcher

The optional companion app sits beside the playable game, `manifest.json`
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
choice directly. The launcher never writes inside a game bundle or profile.

If another writer changed the file, reopen the launcher to load its latest
contents. If an upgrade was interrupted, use the converter's recovery command
before saving or playing.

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
