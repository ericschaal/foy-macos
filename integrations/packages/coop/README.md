# Co-op patch

* **Materials fall through a floor when a guest joins.** Patch the sender,
  usually the host. A patched host can send supports first to a stock guest.
  If different players own the plank and the floor, patch the player
  sending the plank and the joining player.
* **A plank hangs in the air after demolition.** Patch the player who owns
  the plank. Either player can acquire ownership, so patch both if possible.
* **A house takes a long time to appear.** Patch both the host and guest
  for fast join. A guest alone can still process more messages per frame.
  A host alone can recover from short stalls.
* **A boat jumps at the pier after fast travel.** Patch the player at the
  helm, normally the host. A stock guest understands the [docking update](#boat-docking).
* **A player wakes up on the roof.** Update each sleeper's game. The host
  and guest handle [bed exits](#bed-exits) locally.

Steam, Photon regions and room codes stay the same.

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
Set `coop = false` under `[patches]` in the
[profile](../../../titles/foy/profile.toml) and reconvert to omit the
co-op package. The report then shows `false` and the app has no `FoyCoop.dll`.
Disable [automatic lights](../../../titles/foy/README.md#automatic-lights)
as well to keep both original Windows startup files.

The [builder](../../src/foy.rs) adds `FoyCoop.dll` and its startup
registration before signing. It checks the DLL against the
title profile. This package leaves the gameplay and Photon DLLs unchanged.
The separate [saw rack fix](../../../titles/foy/README.md#saws-on-weapon-racks)
edits the Mac gameplay DLL. Store saws on racks only if every player has that fix.

## Bed exits

The co-op sleep page releases the player from the bed before advancing
time. On a stick bed, the normal exit puts the player's feet about 1.42 m
above the floor. The movement controller looks down from another 2 m up.
If that probe starts above the slope, it can pick the roof as the ground.

[BedExit](BedExit.cs) checks for a solid normal or improved slope in that
space when the player lies down. If blocked, it temporarily sets that bed's
exit to the position the player started from. The game still releases the
player, and the original offset is restored after rest. Flat roofs, clear
exits and forced follow restoration keep their original behavior. This is
independent of the [roof placement fix](../../../titles/foy/README.md#sloped-roofs).

## Boat docking

When two piers face different directions, a regular movement update can
put the guest's hull across the destination pier before it turns. A seated
passenger follows the hull. Local docking now uses the same reliable
`RaftSyncer.SyncHardPosition()` call as travel between regions. The fifth
field of event 41 tells the guest to apply both position and rotation
immediately. Reliable delivery of the four-field update alone still lets
the hull hit the pier.

The [receive pump](ReceivePump.cs) checks the active helm while interactions
are blocked. The docking coroutine moves the rigidbody between `Update` and
`LateUpdate`, after sailing physics and before the next regular send.
Only the owner can send the correction. Passengers still leave their own
seats. See the [replay and live checks](../../../diagnostics/PHOTON.md#boat-docking).

## Fast join

The host and each guest negotiate separately. A stock guest or a different
version still asks for the scene with event 11. The default patch also
adds optional fields to existing game messages. Set `coop = false` under
`[patches]` when you need the exact original format.

To keep the physics and pacing fixes but disable fast join, quit the game
and launch from the repository root with this setting. It lasts one launch.

```sh
/usr/bin/open --env FOY_FAST_JOIN=0 "out/Survival Fountain of Youth.app"
```

The [host](SceneStream.cs) appends a version and a fresh ticket to the
joining player's targeted spawn (4). A matching guest uses reliable
event 195 to request the host's objects. Other owners still send their
own objects normally. A normal request retires the offer. Leaving the room
or replacing the peer invalidates its ticket.

The [queue](SceneQueue.cs) uses the game's own create and initialization
methods. It shares the pending and sent IDs used by immediate ownership
and support sends. It scores objects incrementally, visits the priority
scene IDs first and ranks each nearest group of 30 by the game's tiers.
It recomputes distance after the guest moves 30 metres.

Each [packet](ScenePacket.cs) uses reliable event 196 on channel zero
and holds at most 12 creations or 36 events in **less than 960 serialized
payload bytes**. The guest validates the entire packet before dispatch
through the normal Photon callbacks. The allowed messages are object
creation (1/2), initial building state (22/23/24/26/28) and an empty
building resource snapshot (31). Other messages, including populated
inventories, flush earlier work and follow the ordinary path in order.

The guest returns credit every two applied packets using 195. The host
rotates between guests, limits each to 16 unconfirmed packets and checks
a shared 1 ms budget between steps. Individual callbacks can exceed it.
Bulk work pauses at 100 sends over the last second, more than three
queued outgoing commands or 48 unacknowledged reliable commands. This
leaves room for gameplay but cannot cap unrelated room traffic. After
ten seconds without a due receipt, the game resumes the unsent objects
at its original pace. The host marks the end of batching with 195.

The [Unity test](../../../experiments/coop/bench/README.md#mixed-scene-in-unity)
times the scene request through object creation and initial state. Disk
loading, rendering and time to player control need separate measurements.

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

This only orders one sender's queue. If a remote player has no registered
avatar yet, the sender leaves the queue alone because the game's immediate
send can otherwise discard that player's pending object.

[Photon orders reliable messages per sender and channel](https://doc.photonengine.com/realtime/v5/reference/low-level-transport).
When another player owns the support, the item owner appends the support
and actor IDs to the targeted create or scene initialization (1/2).
The [receiver](PendingSupports.cs) checks the source, object and ownership
before letting the stationary body sleep while the support is missing.
It releases the item on support arrival, removal by its owner, movement,
departure or room change. A missing support times out after 30 seconds
without another confirmed scene object from the expected support owner.
This never sets a position, changes gravity or grants ownership.
It cannot recover an item that already fell. The original handlers in
build `27697416` ignore these optional fields.

The [owner's rest check](RestCheck.cs) runs before the game's position
check. When a loose item's linear kinetic energy per unit mass exceeds its
[Unity sleep threshold](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/Rigidbody-sleepThreshold.html),
the old rest timer expires. The game still sends movement and the final
reliable position. The check uses the pinned game's registered syncers and
only inspects bodies due for a position check.

The [pacing check](JoinPacing.cs) uses the game's existing reliable ping
and reply (164/165). After two matching replies within 50 ms of the
session's best round trip, the host can reduce the game's wait by one step
down to its configured minimum. At a higher round trip it waits for six
consecutive replies spanning less than 50 ms, two full game sample windows.
[Unacknowledged reliable commands](https://doc.photonengine.com/realtime/v5/reference/traffic-stats-cs)
must not grow from the start to the end of the window. Missing replies,
reliable retransmissions, an outgoing queue or a busy receiver interrupt
recovery. A guest with
sustained backlog can append one byte of queue depth to the reply. The
pinned Windows handler reads only the first two fields. This hint can only
veto a speedup. It never advances an ownership or inventory operation.

Following [Photon's queue guidance](https://doc.photonengine.com/realtime/v5/reference/performance-tips),
the [receive pump](ReceivePump.cs) runs in `LateUpdate` after loading ends
when the local player has spawned and the room has at least two players.
It normally processes up to three additional commands. After a successful
local ownership request, a backlogged guest can dispatch up to 31 extra
commands in order. Catch-up ends when the queue drains or after one second,
matching the game's request cooldown. The same 1 ms check between calls
applies throughout and cannot interrupt a long callback. The game still
sends objects in stages. This adds no requests or retries.
Ownership rules, movement interpolation and saving are unchanged.

Look for `[FoyCoop] Enabled` in
`~/Library/Logs/Odinsoft/Survival Fountain of Youth/Player.log`. Compare
the first and last visible pieces with and without the patch at the same
guest frame rate. The five-second summaries show extra commands, peak
reported queue depth, frames reaching the time budget and longest pass.
Keep the full log private. See the [two-client measurements](../../../diagnostics/LAN.md#which-mac-needs-the-patch).
