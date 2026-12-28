# Co-op patch

* **Materials fall through a floor when a guest joins.** Patch the sender,
  usually the host. A patched host can send supports first to a stock guest.
* **A house takes a long time to appear.** Patch the guest to process more
  incoming messages per frame.

Steam, Photon regions, room codes and the network message formats stay the same.

Quit the game. With the Windows build under `game/`, run these commands
from the converter root.

```sh
./foy convert
./foy verify --offline --json
./foy play
```

The regular app in `out/` uses the existing saves. Back up the entire
`saves_coop/` folder, including `players/`, before testing a real world.
The verification report shows `crossplay.coop_patch` as true by default.
Use `./foy convert --no-coop-patch` to omit both changes. The report then
shows `false`, the app has no `FoyCoop.dll` and both startup files match
the Windows installation.

The [builder](../../src/coop.rs) adds `FoyCoop.dll` and its startup
registration before signing. It checks the DLL against the
[title profile](../../../titles/foy/profile.toml). The original gameplay
and Photon DLLs stay unchanged.

## How the patch works

The game selects 30 nearby objects before ranking buildings first within
that group. It can also send an item immediately to transfer ownership.
Either path can put a loose item in the guest's physics simulation before
the floor exists. A guest that takes ownership can send the lower position
back to the host.

The [sender](SceneSender.cs) checks targeted creation messages at the
game's `OpRaiseEvent` call. For a sleeping, gravity-driven inventory item
it looks for active supports around the bottom of its colliders. It uses
the game's own `CheckIfNeedToSendAndSync` to send pending supports, including
their initial state, before forwarding the item. The same check applies to
lower items in a pile. Each step must have a lower centre of mass.

This orders objects in the same sender's queue. It cannot order packets
from different owners or recover an item that already fell. If a remote
player has no registered avatar yet, it leaves the queue alone because the
game's immediate send can otherwise discard that player's pending object.
The patch never sets positions, toggles gravity or freezes items.

After loading ends, the [receive pump](ReceivePump.cs) runs in `LateUpdate`
when the local player has spawned and the room has at least two players.
It processes up to three additional commands. The 1 ms check between calls
cannot interrupt a long callback. The game still sends objects in stages.
Ownership, movement and saving are unchanged.

Look for `[FoyCoop] Enabled` in
`~/Library/Logs/Odinsoft/Survival Fountain of Youth/Player.log`. Compare
the first and last visible pieces with and without the patch at the same
guest frame rate. The five-second summaries show extra commands, peak
reported queue depth, frames reaching the time budget and longest pass.
Keep the full log private. See the [two-client measurements](../../../diagnostics/LAN.md#which-mac-needs-the-patch).
