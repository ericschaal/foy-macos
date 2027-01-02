# FoY co-op patch for Apple silicon

For the Mac port of Steam build `27697416` (`master_1861`). Patch the **host**
to send supports first and recover from short stalls. Patch the **guest**
to process incoming messages faster. Patch the player who owns a loose item
to keep it falling after demolition. If someone else owns the floor, the
item sender and joining guest both need the patch to handle a late floor.
Use the same patch on the host and joining guest for faster scene transfer.
Patch the player at the helm to sync the boat's heading on arrival at a pier.
Update each sleeper's game to prevent waking on top of a sloped roof.
Play through the usual Steam and Photon region menus.

## Build into the regular Mac app

With the Windows installation under `game/`, close the game and run
`./foy convert`. If all inputs are cached, add `--offline`. The app in
`out/` includes the patch. Launch it normally. The verifier reports
`crossplay.coop_patch` as true. Set `coop = false` under `[patches]` in
`titles/foy/profile.toml` and reconvert to omit the patch, including
optional fields on scene messages and pacing replies.

The converter also enables `patches.auto_lights` and `patches.saw_rack`.
The co-op ZIP requires the original startup files and gameplay DLL and
includes neither fix. Empty racks of saws before playing with someone
who only has the ZIP.

To turn off only fast join for one launch, quit the game and run this
from the converter root. Either player can opt out.

```sh
/usr/bin/open --env FOY_FAST_JOIN=0 "out/Survival Fountain of Youth.app"
```

## Install from FoyCoop.zip

Use the ZIP only for a Mac that has the unpatched app and no converter.

1. Quit the game and launcher. Unzip the kit. Keep the files together.
2. In Terminal, run the following command using the folder containing your
   original Mac app and `manifest.json`. You can drag the script and then the
   folder into Terminal after typing `/bin/zsh -f `.

   ```sh
   /bin/zsh -f "$HOME/Downloads/FoyCoop/install.zsh" "/path/to/foy-macos/out"
   ```

3. Open the **new** app at the printed path in `out-preview/coop.…/`.
   Keep it with its sidecar files. Close it before reopening the original.

The script copies your own port, checks its signature and game files, adds
one DLL, registers it in the copy's two Unity startup lists and signs the
copy locally. Allow up to 25 GB of free space if the volume can't share data
between copies. The original app and converter receipt stay in place.

**Both copies use the same saves.** Back up the save or use a disposable
world for the first session. To turn the patch off, quit and launch your
original app as usual. You can then remove the separate `coop.…` folder.

## What to check

Have the host and guest approach their beds from clear floor under a
sloped roof. Sleep, then swap beds and repeat. If the slope obstructs
the normal exit, each player should get up where they stood before
lying down. Check a bed in the open for the usual exit.

With a guest seated, fast travel between two piers on the same island
that face different directions. Check both screens as the host steps onto
the pier and the guest leaves the seat. The boat should stay alongside
the pier. Sail back and dock normally to check ordinary steering.

On a disposable world, leave a loose plank and a small stack on a raised
floor near a large construction. Join from the same spot twice and compare
both views. Check that the planks stay up through ownership changes and
still move if picked up or if the floor is removed. With three players,
have one guest place the plank on a host-owned floor before the other
joins. The joining client waits for the floor while its owner continues
sending scene objects. After 30 seconds without progress from that player,
the plank wakes up. Existing misplaced items stay where they are.

Look for `[FoyCoop] Enabled` in
`~/Library/Logs/Odinsoft/Survival Fountain of Youth/Player.log`. The receive pump
waits for at least two players in the room, the local player to spawn and
the loading transition to finish. A host alone uses the game's original
dispatch rate. The patch checks again after each extra dispatch in
`LateUpdate`. It stops on an empty dispatch, scene, room or client change.
It normally dispatches up to three extra commands. A local ownership
request raises that limit to 31 while the queue drains, for up to one
second. Both paths check a 1 ms budget between calls. A single callback
can take longer.
An exception disables extra dispatch for that launch.

Active five-second windows and scene or room exit can log the extra command count,
peak reported queue depth, frames reaching the budget and longest extra
pass in milliseconds. These lines contain no player or room identifiers.
Photon's queue count omits unsequenced messages.

To measure loading speed, keep the same host in a private session. Have the
guest join from the same spot with fast join on and off, keeping the
region and frame cap fixed. Record the time from the first to last visible piece, check
for hitches and compare a chest and a wall on both screens. Save just
the `[FoyCoop]` lines before relaunching. The full log can contain private
room details. The host still sends the house in stages. Ownership rules,
movement interpolation and saves are unchanged.

## Export the co-op ZIP

From the port root after the patched conversion, run
`/bin/zsh -f experiments/coop/build.zsh`. Optional arguments are the output
directory and the Windows `_Data` directory. This verifies the app, tests
the dispatch limits in Unity Mono, compares a fresh compile against the
installed DLL and prints the ZIP path. Only the ZIP needs to travel.
