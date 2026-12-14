# Steam co-op between Mac and Windows

**Status on 14 December 2026** — The Mac and Windows builds use the same
Photon matchmaking and gameplay protocol. No operating-system restriction
appeared in the inspected join path. A second licensed Windows player is
still needed to verify both directions.

The [single-client checks](README.md) reached the EU lobby, hosted a private
room on the Island of Hope, saved and reloaded on Mac. After the
[text package rebuild](../text/README.md), both Metal validation layers
reported zero errors. Unity still reported errors during loading and exit.

## Repeat the offline comparison

After assembling the [playable app](../README.md), run these commands from
the repository root with the build's Python environment.

```sh
python -m diagnostics.crossplay
python -m unittest diagnostics.test_crossplay
```

The first command reads the Windows files, the Mac app and the build
inventories. It prints a JSON report and exits with status 1 if a required
check fails. It launches no app, contacts no services and reads no saves.
The second command checks the verifier against synthetic files, including
changed assemblies, reordered scenes, an injected probe and stale metadata.

The report compares the six assemblies below, startup manifests, `app.info`,
ordered scenes and scene streams. It resolves the Photon version through
Unity's resource table on each side. It also checks the playable bundle's
identity, the adjacent `steam_appid.txt`, the Mac wrapper digest and the
presence of the native Steam library. If the copied installation includes
its Steam manifest, the report checks its public app and build numbers.
Otherwise `source_steam_manifest` is false and the tracked inventory supplies
the expected numbers. The [native compatibility checks](../compatibility/README.md)
cover ARM64 slices separately. A passing report still leaves the two-player
tests below open.

## What matched in the playable bundle

The comparison used the supplied Steam build **26728037** under `game/` and
`out/Survival Fountain of Youth.app`. Full SHA-256 digests matched for the
files below. These prefixes identify the compared revisions.

| Managed file | SHA-256 prefix on both platforms |
| --- | --- |
| `Assembly-CSharp.dll` | `5b83e186f6621aab` |
| `Assembly-CSharp-firstpass.dll` | `f84043b1ad9c015c` |
| `Photon.Realtime.dll` | `509c3ea90fe86009` |
| `PhotonClient.dll` | `b551b383869ea210` |
| `Photon.Chat.dll` | `40e1573a1b99c091` |
| `Newtonsoft.Json.dll` | `a56146202232958f` |

- [x] All 17 level files and five scene streams match byte for byte. Scene order,
  the scripting assembly list and startup callback registrations match too.
  The playable app contains no diagnostic assembly.
- [x] The executable, Unity player, Mono runtime and native Steam library
  have ARM64 slices. The [Mac Steam wrapper](../steam/README.md) and native
  library match the verified Mac build. The Mac wrapper uses four-byte
  packing for local Steam callbacks. Photon serializes gameplay separately.
- [x] The startup scene supplies the same Photon Realtime application
  settings. `BuildInfo` resolves the embedded build name to **Coop_1842**
  on both platforms. `NetworkConnectionManager.MaintainConnection` supplies
  this value as the Photon app version. The Photon client library version
  is **5.1.5.0**. Its `RealtimeClient` selects **GpBinaryV18**. Both builds
  request Name Server authentication over secure WebSocket and UDP for
  gameplay, with protocol fallback enabled.
- [x] `CustomTypesUnity` and `CustomTypesProject` encode fields individually.
  Two- and three-component vectors occupy 8 and 12 bytes, quaternions 16
  bytes and project object identifiers 18 bytes. The custom float codec
  handles byte order explicitly. The ordinary Protocol18 float path uses
  native byte order, which is little-endian on both targets. These checks
  cover the inspected formats. They cannot establish identical physics
  or message timing under load.

## How the room is found

`CooperativeMenuWindow` opens **Join World** directly into the code dialog.
`JoinByCodeWindow` looks up the current code in `RoomListHelper`'s cached
Photon lobby updates, checks that the room is open and has space, then joins
by room name. The host sets a four-player limit. The public browser
separately requires a public, open room with the host present, at least
one player and space for another.

Leave the game's cross-platform setting at its default. In this build
`ServerSettingsWindow` reports it disabled. Neither inspected filter
compares client operating systems or requires that flag. After entry,
`PhotonNetworkManager` publishes **PC** for Steam as a player display
property. The PC icon alone cannot prove compatibility.

**Privacy matters.** Private rooms are hidden from the normal public list.
The host still advertises lobby metadata including its display name and
join code. Share the code only with the intended tester. Keep raw logs and
screenshots private.

## Two-player acceptance checklist

Use the [playable Mac app](../README.md) and an unmodified Windows Steam
installation on separate licensed accounts. Open the Mac bundle directly
with Steam signed in. Steam's Play button still reports an invalid platform
for this Windows listing. The island viewer has no networking, and the
automated host check stops when a guest appears.

**Protect existing worlds.** Use an empty, disposable save profile and test
characters on each machine. Confirming new-world difficulty clears the
selected profile's co-op maps. For the reload check, use **Load Game**.

1. Match the game build and select the same Photon region manually on both
   machines. Allow reconnection and confirm the displayed region. Automatic
   selection can send the two players to different regions.
2. The host chooses **Multiplayer → Host World**, creates a private test
   world and activates a character. Wait for the host to move on the island.
   The guest selects a test character and uses **Multiplayer → Join World**
   with the current invitation.
3. Run each check below, then swap roles in a separate test world.

| Pass condition | Mac hosts | Windows hosts |
| --- | :---: | :---: |
| Both players enter the same island, see each other and control their characters. | ☐ | ☐ |
| Movement, time and weather update on both screens. A resource moved through shared storage is neither lost nor duplicated. | ☐ | ☐ |
| Both see the same placed structure, including after the guest leaves and rejoins. | ☐ | ☐ |
| Both see consistent swimming, raft motion and arrival after island travel. | ☐ | ☐ |
| Host saves, both quit normally, host reloads and guest rejoins with the same character. Check world changes and each inventory separately. | ☐ | ☐ |
| Both exit cleanly. Record any crash, disconnect, rendering error or persistent state divergence. | ☐ | ☐ |

If the code is missing, verify build, actual region and a fresh lobby update.
If the room is found but loading returns to the menu, distinguish a guest
character load failure from a host readiness timeout. The guest's
`LoadManager` waits up to 30 seconds for the host during the final loading
stage. Successful entry still leaves object ownership, late-join snapshots
and raft replication to test. Record the two builds, region, host direction,
hardware and failing step without account details or invitation data.
