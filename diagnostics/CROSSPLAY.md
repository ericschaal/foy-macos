# Steam co-op between Mac and Windows

The Rust converter checks the original gameplay and networking assemblies
and preserves the Photon version. No operating-system restriction appeared
in the inspected join path. A second licensed Windows player is still needed
to verify both directions.

On 14 December 2026 the [single-client prototype checks](README.md)
reached the EU lobby, hosted a private room on the Island of Hope, saved and
reloaded on Mac. After the [text package rebuild](../integrations/packages/text/README.md),
both Metal validation layers reported zero errors. Unity still reported
errors during loading and exit.

## Repeat the offline comparison

After assembling the [playable app](../README.md), verify it from the
source kit. The default destination is `out/`. The Windows installation
defaults to `FOY_GAME_DIR` or `game/`. Use the same `-o` as conversion
for a different destination.

```sh
./foy verify --offline --json
./foy verify "/path/to/Windows installation" -o "/path/to/candidate" --offline --json
```

The `crossplay` object records the Photon version, Steam ID and build,
17 scenes and five streams. The bundled profile enables the
[saw rack fix](../titles/foy/README.md#saws-on-weapon-racks). Expect
`saw_rack` to be true and five matching assemblies. The verifier checks
the Mac gameplay DLL against a separate digest. Setting `saw_rack = false`
under `[patches]` keeps all six assemblies identical to Windows.
Remove saws from racks before testing with unpatched players. The verifier sets
`network_tested` to false. Only a separate live test can establish that
both directions work.

The verifier prints a JSON report and returns status 1 on a failed check.
It launches no app, contacts no service and reads no saves. It verifies
the app's local code signature and nested resource seals through macOS
`codesign`. The signature establishes local integrity. The following
checks compare the signed contents with independent release inputs.

* The [tracked release checksums](../titles/foy/checksums/windows-27697416.json) cover
  the original managed DLLs, startup files, Windows Steam library, scene
  files, streams and two Unity files used to resolve the build name.
  Changing the same file on both sides fails this comparison.
* The verifier derives the 148 baseline DLL digests from the Windows release,
  pinned Unity inventories and reviewed package recipes. It also checks the
  manifest against that result. The six gameplay and
  networking assemblies below (except the optional saw rack edit), `app.info`,
  levels and scene streams must match the original bytes. The two Unity resource
  files are compared with the converter's output hashes. The check resolves
  the Photon version, scene order and Unity player identity on each side.
* With both `coop = false` and `auto_lights = false` under `[patches]`,
  both startup manifests must match the Windows bytes. Otherwise the verifier
  appends the selected [co-op](../integrations/packages/coop/) and
  [lights](../titles/foy/README.md#automatic-lights) callbacks to the original
  lists in that order. It checks both lists and each added DLL's exact digest.
  The report shows `crossplay.coop_patch` and `crossplay.auto_lights`.
  This verifies installation. Each guest negotiates [fast join](../integrations/packages/coop/README.md#fast-join)
  separately at runtime. Only a matching host and guest use events 195 and 196.
* The [Steamworks.NET build](../integrations/packages/steam/README.md) pins the wrapper and
  original universal Steam library. During conversion the builder compares the native imports
  and tests callback packing. The verifier checks the reviewed wrapper. It hashes the ARM64
  library against the upstream slice, excluding the local signature and
  three signature-dependent size fields. It checks the plug-in metadata,
  license notice, recorded export coverage and adjacent Steam app ID.
* An optional Steam manifest under the supplied installation is checked
  for its public app and build numbers. If absent, the tracked inventory
  supplies the expected numbers.

The [native compatibility checks](../cli/compatibility/README.md) cover other
ARM64 binaries and GPU requirements. Passing these offline checks leaves
both two-player tests below open.

## What matched in the playable bundle

For Steam build **27697416** (Hotfix 1861), five of the six protected
assemblies match Windows byte for byte. The saw rack fix changes only
`ResourcesContainer.GetFreeSpace` in `Assembly-CSharp.dll`. The Windows
digest starts with `1db767ba67bc9010` and the patched Mac digest starts
with `a34ac6b7901ab053`.

The local co-op tests used the Windows gameplay assembly and the rebuilt
Mac co-op patch. In the four-player fast-join test, all three guests
received 350 creations and 197 updates each. The loopback server and
synthetic scene do not exercise Steam matchmaking or Windows clients.

| Managed file | SHA-256 prefix on both platforms |
| --- | --- |
| `Assembly-CSharp-firstpass.dll` | `f84043b1ad9c015c` |
| `Photon.Realtime.dll` | `509c3ea90fe86009` |
| `PhotonClient.dll` | `b551b383869ea210` |
| `Photon.Chat.dll` | `40e1573a1b99c091` |
| `Newtonsoft.Json.dll` | `a56146202232958f` |

- [x] All 17 level files and five scene streams match byte for byte. The
  app keeps the original scene order, script list and startup callbacks,
  then adds the co-op and automatic lights assemblies and their callbacks.
  The playable app contains no diagnostic assembly.
- [x] The executable, Unity player, Mono runtime and native Steam library
  have ARM64 slices. The [Mac Steam wrapper](../integrations/packages/steam/README.md) and native
  library match the verified Mac build. The Mac wrapper uses four-byte
  packing for local Steam callbacks. Photon serializes gameplay separately.
- [x] The startup scene supplies the same Photon Realtime application
  settings. `BuildInfo` resolves the embedded build name to **master_1861**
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
