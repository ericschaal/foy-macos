# Co-op receive patch

If a guest sees the house appear slowly, try the patch on the **guest**.
It only helps the Mac running it process incoming messages. A host alone
uses the original dispatch rate. Steam, Photon regions and room codes work
as usual.

Quit the game. With the Windows build under `game/`, run these commands
from the converter root.

```sh
./foy convert --launcher --shader-backend rust --coop-patch
./foy verify --offline --json
./foy play
```

The regular app in `out/` uses the existing saves. Back up the entire
`saves_coop/` folder, including `players/`, before testing a real world.
The verification report shows `crossplay.coop_patch`. Include the flag
on each rebuild. Omitting it restores the stock dispatch rate.

The [builder](../../src/coop.rs) adds `FoyCoop.dll` and its startup
registration before signing. It checks the DLL against the
[title profile](../../../titles/foy/profile.toml). The original gameplay
and Photon DLLs stay unchanged.

After loading ends, the [callback](ReceivePump.cs) runs in `LateUpdate`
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
