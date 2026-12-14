# Optional Unity startup and co-op smoke tests

Run `python assemble.py --diagnostic` to build a separate signed test player under
`.build/test`. The unique bundle identifier selects a dedicated Mac save root
under `~/Library/Application Support`. The Unity company and product also differ.
The normal app contains no test assembly. Without explicit menu automation the
test player only observes the existing clients and requests a normal exit at
the selected timeout.

Run the lobby check with a signed-in licensed Mac Steam client.

```sh
python assemble.py --diagnostic
python diagnostics/lobby.py
```

The second command verifies the signed bundle, runs the test in a 1280 × 720
window and writes an account-free summary to a private directory under
`.build/logs`. Its status is nonzero if the observed Steam identity, Photon
version, lobby state, game shutdown or isolation check fails. The raw Unity
log is private. Screenshots require an explicit `--capture` flag. The live
check succeeded on 14 December 2026 in the EU region with `Coop_1842`.

Set `FOY_PROBE_MENU=coop` for the optional lobby check. It requires the isolated
profile. The test sends a Submit action to the title menu and opens the game's
Multiplayer menu only after Steam reports a valid logged-in identity for the
expected app. The game performs its own networking. This check creates no room,
selects no character and opens no world. A successful lobby connection alone
cannot establish Windows gameplay compatibility.

## Private Mac host

Use the following sequence with a signed-in licensed Mac Steam client and no
other instance of the game running.

```sh
python assemble.py --diagnostic --fresh-profile
python diagnostics/host.py
python diagnostics/host.py --reload
```

For a graphics comparison on the same saved world, rebuild the diagnostic
app with `python assemble.py --diagnostic --reuse-profile`. This requires
the previous, signed diagnostic bundle. Then run
`python diagnostics/host.py --reload --validate --seconds 360` to collect
Metal API and GPU diagnostics inside the live game. This requires the
signed-in client again. Validation slows down rendering and compilation.
Keep those measurements separate from normal gameplay timing.

Each fresh build creates a random diagnostic bundle identifier. The host
runner checks the app signature and rejects linked paths, existing saves and
profiles outside that identifier. The observer checks the actual Unity save
root, the active profile and empty save folders again before the new-world
menu can clear any progress. Reload requires a saved co-op world. Both runs
use the game's normal menus and only accept its private setting. They stop if
another player appears. These tests use real Steam and Photon connections.

The test selects a character, checks that the sole player is the private
room's master, waits for spawning, exercises the forward action through the
HUD and measures motion. It checks 12 seconds of controllable gameplay. The
first process quicksaves to a vacant slot, checks the header and returns to
the menu. A second process checks the saved scene and the restored host
character. Rebuild with `--fresh-profile` for another new world. The scripts
leave earlier test profiles alone.

Inspect `summary.json` after each run. Its individual checks distinguish
functional progress from a clean run. Any logged Unity error, unexpected
termination or failed check makes the final status nonzero. A completed
quicksave can still be tested with `--reload` after a logged error. These
single-client observations do not test another player's ability to join,
see the same world state or restore their character.

## Observer

This observer is for **disposable test copies**. Leave it out of the playable build. Run `python3 diagnostics/install.py --check` from the workspace for a compile and manifest check using the supplied game assemblies, without modifying an app. Installing a probe requires a Mac player whose data and managed directories are real directories in the copy.

1. After copying the Mac assemblies, run `python3 diagnostics/install.py "/absolute/path/Disposable.app"`. The helper compiles against the app's managed references and atomically replaces each of two registration manifests and the observer DLL. Sign the app after this step.
2. Set `FOY_PROBE_DIR` to an absolute, private, writable directory for each run. Without this variable the observer stays dormant. Use a fresh folder because `events.jsonl` is appended and PNG names restart at 01.
3. Optionally set `FOY_PROBE_SECONDS=65` to request Unity's normal quit after 65 seconds of player time. Without a timeout the game continues running. A startup hang that prevents frame updates also prevents this timeout.
4. Set `FOY_PROBE_SCREENSHOTS=0` for telemetry alone. Otherwise, when Unity is rendering interactively, it takes game-frame PNGs at roughly 5, 15, 30 and 60 seconds and three seconds after a scene change. It coalesces rapid changes and caps output at 12 images at the actual render resolution. Images can include any visible game UI, such as a username or invite code. Keep them private.

Each JSON line records elapsed seconds and an event. Scene changes and five-second FPS windows show forward progress. Each error and the first warning in each category are recorded, with cumulative counts in frame reports. Raw messages, addresses, stack traces, IDs, player names and room codes are never logged by the observer. The game's own Unity log is independent and may include private data.

`steam_identity_verified` means the game has initialized callbacks and joined its platform, the local client reports app 1967630 and a logged-in valid individual identity. This checks local client state only. It does not authenticate a remote session or prove ownership. Photon state comes from the game's existing client. The active and configured version fields stay empty until the client supplies a recognized `Coop_<digits>` value. Idle main-menu state may legitimately be disconnected.
