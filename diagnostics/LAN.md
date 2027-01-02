# A local co-op server for Survival: Fountain of Youth

27 December 2026 · Steam build **27436499** · **Coop_1854** · Apple Silicon macOS

**Build the LAN mode around [LuxonServer](https://github.com/niansa/LuxonServer), running as a separate process on the host Mac.** A native build from [revision `4579c68`](https://github.com/niansa/LuxonServer/tree/4579c68317f3d9a7725912a438f8789c2b3dbdef) worked with the game's Photon libraries on loopback. A guest found a private room by code, joined and exchanged data. The main work left is directing each game client to the LAN, handling disconnects and testing synchronization and saves in a live world.

This would let two to four players use a local lobby and relay. The host still runs the game and saves the world. Guests [save their own characters](https://steamcommunity.com/app/1967630/allnews/#:~:text=The%20host%20saves%20both). FoY records the designated host separately from Photon's [master client](https://doc.photonengine.com/realtime/v5/gameplay/hostmigration). The game can pause when that host leaves even if Photon selects a new master. Running the relay overnight cannot keep the island running.

## What has to work

The [current profile](../titles/foy/profile.toml) identifies the six protected assemblies. All six and the startup scene matched in the comparison below, which predates the [saw rack fix](../titles/foy/README.md#saws-on-weapon-racks). The live results in [CROSSPLAY.md](CROSSPLAY.md) cover an earlier build.

| Step | What this build expects |
| --- | --- |
| Connect | Photon Realtime 5.1.5, UDP, GpBinaryV18. The Name Server supplies regions and directs the client to a Master Server. That server maintains lobbies and selects a Game Server for the room. One process can run all three roles. |
| Host | Join the named default-type lobby `defaultLobby`. Try joining by name first. If the room is missing (`32758`), create an open, visible room for four. A private game sets `pub=false`. |
| Join by Code | Publish `pub`, `cpg`, `rc`, `hn` and `hirm` to the lobby. FoY's `RoomListHelper` normalizes the code, looks it up in the local list and joins by **room name**. A relay that omits lobby properties breaks private joining. |
| Synchronize | Preserve actor numbers, host ID (`haid`), readiness (`hir`), host presence (`hirm`), scene (`cs`), weather (`wi`), ID allocation (`nid`), player properties and changes for late arrivals. Support master changes and joins/leaves. |
| Relay | Keep sender, recipients, delivery mode and data types intact. Route to selected actors, others, all or the master. Preserve vectors, quaternions and FoY's `CGUID` (type 71, 18 bytes). The game defines 187 event IDs, including 200–202. The relay can forward the payloads without implementing each gameplay action. |

The SDK supplies additional operations behind these game calls. I found no direct requirement for Photon Chat, Friends or WebRPC in this path. See Photon's [lobby model](https://doc.photonengine.com/realtime/v5/matchmaking/matchmaking-and-lobby), [custom properties](https://doc.photonengine.com/realtime/v5/gameplay/custom-properties) and [transport](https://doc.photonengine.com/realtime/v5/reference/low-level-transport).

## How to point the clients at the host

On this build the working UDP ports were **27000** for Name, **27001** for Master and **27002** for Game. Port 5058 was unnecessary. The settings below come from the standalone client test. The game has no corresponding command-line switch that I could identify.

| Setting | Tested value | LAN setup |
| --- | --- | --- |
| `AppSettings.Server` | `127.0.0.1` | Use the host Mac's numeric LAN IPv4 address on **every** machine. |
| `UseNameServer`, `Port`, `Protocol` | `true`, `0`, `Udp` | Keep the three default ports. A numeric address used the SDK's UDP path with the default authentication mode. The server logged encryption and authentication. No WebSocket proxy was needed. |
| `FixedRegion`, `EnableProtocolFallback` | `eu`, `false` | Configure one local region (`europe` in Luxon). The region is a label on this server. Choosing EU in the ordinary game still selects the online service. |
| `AppIdRealtime`, `AppVersion` | Synthetic shared ID, `Coop_1854` | Give all peers the same separate test ID. Keep the real game version. |
| Luxon endpoints | Three `external_address` entries on loopback, matching the ports above | Advertise the host's reachable LAN address for **all three**. A guest following a loopback redirect would connect to itself. |

The LAN server must only be reachable by the intended peers. The [advertised address](https://github.com/niansa/LuxonServer/blob/v1.6.1/config.md#L3-L9) does not limit the [socket bind](https://gitlab.com/luxon_project/Luxon/-/blob/815d87d774703d6d27e1dbba45824c052b7fb07d/src/enet/udp_socket.cpp#L202-221). Restrict the sockets to a trusted interface and peers, keep HTTP off and avoid public forwarding. [The release example](https://github.com/niansa/LuxonServer/blob/v1.6.1/config.example.yml#L59-L62) enables an HTTP endpoint on all interfaces. Private room codes are in the lobby data and provide no access control. Use short-lived logs without identities or codes.

## Evidence on this Mac

I ran the server and synthetic clients in separate macOS processes restricted to localhost. The test did not launch the game, load a world, use Steam identities, read saves or change the installed app. I used the original `PhotonClient`, `Photon.Realtime`, `Assembly-CSharp` and `Assembly-CSharp-firstpass` libraries under .NET 11 with minimal stand-ins for Unity components. The two- and four-process tests exercised FoY's actual `RoomListHelper`, custom ID serializer, send options and four-player limit. The Unity frame loop, identities, event contents and send rates were simulated.

| Check | Result |
| --- | --- |
| Native footprint | [v1.6.1 release](https://github.com/niansa/LuxonServer/releases/tag/v1.6.1) was 3,320,048 bytes. The unmodified December source built locally at 2,287,408 bytes. Both were arm64 Mach-O executables linked only to libc++ and libSystem. Three expanded room runs on the local build peaked at 8.2–8.8 MiB server RSS. A 41.9 s mixed traffic run used 0.23 s of CPU and peaked at 9.1 MiB. Measurements exclude clients and Unity. |
| Region lookup | Both returned `eu` at `127.0.0.1:27001`. The release showed 800 ms in a slow region probe. The newer build reported 0 ms on loopback after the [upstream ping change](https://github.com/niansa/LuxonServer/commit/9e4649e62bf3690f463e8d9e64e592fdea6e90b4). These are SDK probe results. |
| Private host and guest | On v1.6.1, 12/12 fresh-room cycles completed with the guest starting after host readiness, six each with 16 and 33 ms sleeps. The guest found the code, joined, got the correct 8 KiB payload and persistent object ID, replied and left. The host observed the exit. |
| Expanded SDK scenario | One process drove multiple SDK clients. In completed runs, four joined, a fifth got `32765`, and `Coop_1842` could neither see nor directly join the room. Properties, audience selection, master transfer, host departure and guest reconnection with a new actor number worked. Only 1/3 release runs completed. Two disconnected during handoff. The local build completed 3/3. |
| Independent processes | A separate six-case run of the local build completed 4/6. One guest disconnected before reaching Master and another timed out waiting for the host's acknowledgment. The first failing case passed on retry. Intermittent failures remain unresolved. |
| Lobby updates | Both builds listed rooms after a batch delay of about five seconds. FoY merged two rooms and handled removals. When only `rc` and `hirm` changed, a waiting observer retained stale data after 6.7 s while a fresh observer saw the update. |
| Exit | Both builds rejected SDK operation 218 (`ServerSettings`) with `-2` yet proceeded. After `OpLeaveRoom(false)` guests reported `DisconnectByServerReasonUnknown`. FoY's `OnDisconnected` can attempt an autosave and raise a reconnect prompt in a loaded session. Confirm the full exit flow with disposable profiles. |

### Why four clients need a real gameplay test

Each process sent 100 synthetic navigation events (13) and five reliable unsequenced interactions (175) to its three peers. A complete run delivered 1,200 navigation events and 60 interactions. It also checked that codes 200–202 reached the other clients. The following measurements are from v1.6.1, where every run in the table delivered all the small messages by the end of the drain period.

| Pause per tick | Updates per sender | Processing per tick | Runs | Slowest client's 95th percentile for navigation, per run |
| --- | --- | --- | --- | --- |
| 16 ms | 10 Hz | One dispatch and send | 3 | 93, 88, 99 ms |
| 16 ms | 20 Hz | One dispatch and send | 3 | 1,469, 1,440, 1,530 ms |
| 33 ms | 10 Hz | One dispatch and send | 2 | 2,309, 2,345 ms |
| 16 ms | 20 Hz | SDK `Service()` | 3 | 47, 48, 56 ms |

These times run from the sender creating an event until the receiver's callback, including scheduling, batching and queueing. `PhotonNetworkManager.Update` calls dispatch and send once per frame. `Service()` loops over both queues. The difference suggests queueing can dominate even on loopback. Measure the live queues and frame times before changing client behavior. The synthetic rates do not establish the game's actual traffic.

In a separate stress case, all 60 expected deliveries of 8 KiB reliable **sequenced** bursts arrived on each server build. The same payload with **reliable unsequenced** delivery reached 0/60 on each, including an extra 4.2 s for processing after the send loop. A small unsequenced stress round also timed out on the local build. The two direct uses I found in FoY, `EcoEntitySyncer.SendNavigationEvent` and `WeaponDispatcherSyncer.SendInteractionStateUpdate`, carry small updates. The large-message case is an interoperability issue to investigate. I found no evidence that these call sites send that much data.

### Two experimental fixes

I made a local test patch against [`4579c68`](https://github.com/niansa/LuxonServer/tree/4579c68317f3d9a7725912a438f8789c2b3dbdef) in the server only.

* [`Game::insert_game_props`](https://github.com/niansa/LuxonServer/blob/4579c68317f3d9a7725912a438f8789c2b3dbdef/src/game.cpp#L634-L685) now queues a lobby update when a published custom key is touched. A waiting observer saw the old code disappear, saw the replacement and changed host presence, retained an unrelated room and then saw both removals. The [five-second batch interval](https://github.com/niansa/LuxonServer/blob/4579c68317f3d9a7725912a438f8789c2b3dbdef/src/handler_masterserver.cpp#L60-L97) is unchanged.
* The [leave handler](https://github.com/niansa/LuxonServer/blob/4579c68317f3d9a7725912a438f8789c2b3dbdef/src/handler_gameserver.cpp#L502-L525) now allows the SDK to process the success reply and close first. It ignores further room requests from that departing peer, with a two-second fallback disconnect. Both two-player checks returned to Master without an error, and the expanded test rejoined with a new actor number. A client that fails to close could occupy a slot during the grace period.

The patched helper was 2,290,224 bytes. It completed 5/6 independent process checks including both pairs and three four-player workloads. The 33 ms four-player case stalled at a host acknowledgment. A follow-up with an extra guest readiness message and 500 ms pause completed 5/5 workloads, including two repeats of the slow case. The latter still took over two seconds to deliver some updates. This small sample does not settle the transition failures. Operation 218, large unsequenced messages and slow queues remain open.

## Would a LAN server fix co-op synchronization?

**A shorter network path could reduce jitter. The first change I would test is how fast the guest processes incoming messages.** Two local clients reproduced a growing delay under synthetic building traffic. Neither a real save nor the full game was involved. The two available Mac player logs contained no matching co-op join trace, so the cause in the reported session remains open.

| Symptom | What the current build does | What to check in a live session |
| --- | --- | --- |
| The house appears wall by wall | `NetworkSceneManager.SendSortedObjectsCoroutine` prioritizes buildings among nearby candidates. It takes groups of ten but **waits between individual objects**, including children. The delay depends on distance, initial sync components and an adaptive multiplier. `BuildingSyncer.SendFullSync` can send several reliable messages per piece. | Stay still near the house while joining. Time the first and last pieces. If the house eventually matches the host, gradual delivery is a better explanation than loss. |
| A chest or building appears locked | `InteractionManager` checks ownership and can refuse an interaction while requesting a transfer. The building edit window locks the object while open. Unlocking has a short cooldown. Looking at an object can also request ownership. | Have the host close inventory, storage and edit windows, turn away and move roughly 25 m away. Give the guest a few seconds to try alone. This tests a proximity-dependent path. It cannot release every lock. |
| A remote player jumps | `PhysicsMotorSyncer` can send nearby movements at roughly 0.2 s intervals. It uses unreliable unsequenced updates. `RemoteRigidbodyShifterForceTorque` can snap a proxy back when position error grows. | Compare walking at the base during the initial load with the same route later and then open ground. Compare both clients' Photon ping and frame times. Our test did not simulate physics or reproduce a teleport. |
| Objects disappear | The guest can be behind on creation, state changes or removal. Some callbacks with a missing receiver return without applying the event. [Earlier local diagnostics](ERRORS.md#host-freezes) saw such warnings. They do not prove an item was deleted. | Check the same item on both screens. If only the guest is missing it, try a guest rejoin while the host stays. If both lose it, protect the existing save before experimenting. Loss that survives reloading is a separate persistence concern. |

### Two-player test on one Mac

The original `PhotonNetworkManager.Update` makes one [dispatch call](https://doc.photonengine.com/realtime/v5/connection-and-authentication/realtime-workflow-cs) per frame for the main client. The bundled UDP implementation can hand off one application command per call. A low server ping cannot clear an application queue. The in-game session label shows the region and the client's ping to Photon. It omits the time an update spends waiting on the other machine.

The test used the patched helper, two client processes and a 16 ms pause per tick. The host sent 36 simulated pieces at one per three ticks, with six reliable messages per piece, plus 18 motion updates at 5 Hz. The guest sent six ownership-style requests, and the host replied immediately without checking locks. The rates and simplified payloads are test inputs. I measured creation to callback for each message and round trip for the requests.

| Three runs per case | 95th percentile of building-message delay in each run | Slowest reply in each run |
| --- | --- | --- |
| No building messages | — | 168, 70, 128 ms |
| One guest dispatch per tick | 2,435, 2,403, 2,795 ms | 640, 625, 613 ms |
| Up to four guest dispatches per tick | 83, 113, 103 ms | 75, 103, 62 ms |

All expected messages arrived. Movement callbacks stayed below 160 ms in these runs. In a separate comparison, the time from the first to last create callback was 4.35 s with one dispatch, 1.97 s with up to four, 8.46 s with only the guest pause raised to 33 ms and 4.37 s with only the host pause raised to 33 ms. The guest processing limit can matter even on localhost. A real game has much more expensive callbacks. Measure a bounded dispatch loop against frame times before considering a client change.

A separate check called the game's `ReliableQueueDelayManager.UpdateAdaptiveMetrics` using its constructor defaults. Stable synthetic samples of 15 ms and 130 ms both held the multiplier at one. A jump from 15 to 98 ms raised it to three. Stable latency still affects round trips. Reducing spikes could help the host avoid extra waits, while the base pacing remains.

### Which Mac needs the patch?

**For faster scene transfer, update both peers.** The measurements below predate [fast join](../integrations/packages/coop/README.md#fast-join) and cover extra dispatches on the receiving Mac. For items falling through a floor on join, install the [co-op patch](../integrations/packages/coop/) on the **sender**, usually the host. It sends pending supports ahead of the items resting on them.

I repeated the two-client test with the compiled add-on. The test supplied a Unity lifecycle stub, registered a synthetic spawn with the game and invoked the add-on after the normal receive and send calls. Each cell below is the median of three runs with a 16 ms pause per tick. The first column of measurements uses the 95th percentile of the 216 simulated building messages in each run.

| Patched clients | Building delay, p95 | First to last piece | Slowest ownership-style reply |
| --- | ---: | ---: | ---: |
| Neither | 2,422 ms | 4,365 ms | 640 ms |
| Host only | 2,427 ms | 4,387 ms | 642 ms |
| Guest only | 90 ms | 1,982 ms | 73 ms |
| Both | 89 ms | 1,986 ms | 62 ms |

With the guest pause raised to 33 ms, a separate pair measured 6,500 ms and 191 ms building delay, respectively, with neither client patched and only the guest patched. All 14 runs delivered all expected messages. A slower or faster reply here measures delay only. The test host granted every request. It cannot establish that the patch resolves actual ownership locks, movement corrections or item loss.

The co-op package selected by `patches.coop` adds one assembly and registers one callback before signing the app. The separate `patches.saw_rack` setting controls the edit to the gameplay assembly. Extra dispatch waits for a second player, a local spawn and the end of the loading transition. Negotiation and scene sends can begin earlier. The 1 ms check runs between dispatches and cannot interrupt a costly callback. Check frame times and both players' views in a disposable world before relying on it.

The [210-piece replay](PHOTON.md#large-base-replay) compares guest frame rates before support ordering and pacing recovery. The [interaction test](PHOTON.md#interactions-during-a-join) measures ownership requests behind queued scene messages with and without the new catch-up behavior.

### Related reports

A [23 November player review](https://steamcommunity.com/profiles/76561198046563181/recommended/1967630/) describes partial bases on joining, disappearing inventory and carts jumping. A [two-player report](https://steamcommunity.com/app/1967630/discussions/2/574932879693398517/) describes blocked chests. The [15 November hotfix](https://steamcommunity.com/gid/103582791471812651/announcements/detail/688648135317128203) covered one misleading building-edit warning and object synchronization. [Players also reported losing bases after travel](https://steamcommunity.com/app/1967630/discussions/0/574931717228652306/). The [18 November hotfix](https://steamcommunity.com/gid/103582791471812651/announcements/detail/679641571029680237) addressed specific save problems. These reports predate the tested build and cannot establish a shared cause.

For this Mac, the source-only two-player runner is in `.build/foy-sync-check-20261227/`. Its `HOWTO.txt` describes the synthetic inputs and the local command. No game files or connection settings were changed.

## Smallest useful in-game prototype

1. **Run one native helper.** Start it explicitly on the host before co-op. Use one explicit host IP, three UDP endpoints and a single local region. Skip automatic discovery, plugins, a database and a dashboard. Terminate it when the session ends. The console test's .NET SDK is unnecessary for the native helper.
2. **Use a separate test build for each participant.** The game exposes `PhotonNetworkManager.AppSettings`. Its main client uses those settings and a separate region probe copies them. Register a dedicated startup callback using the [receive patch's registration](../integrations/src/foy.rs) as an example. Apply the opt-in LAN address after manager initialization and before either connection. Keep region selection local, reject unexpected redirects and fail closed if the helper is unavailable. Test that a normal launch still uses the original online path. I found no stock host-address field in the co-op menu.
3. **Keep release verification intact.** [The profile](../cli/src/profile.rs#L225-L241) requires the original networking assemblies and [the verifier](../cli/src/verify.rs#L81-L156) checks startup files and inventory. Use an isolated test bundle, a reviewed test-only startup registration and disposable worlds. Leave [Steam ownership checks](../runtime/native/README.md#when-steam-is-closed) in place. A stock Windows guest would still use the online service and needs its own opt-in path. No DNS or hosts-file changes are required.
4. **Prove it on two machines.** With separate licensed accounts, verify the local endpoints used by both clients. Join before and after the host loads the island. Exercise building, inventory transfers, time, travel and reconnects. Save, quit, reopen and check both characters and the world. Disconnect the host with a guest present. Repeat with four players and measure message queues during loading. Test both host directions before claiming Mac/Windows support.

**Estimated effort.** With two suitable machines and the current toolchain, one engineer could aim for a first two-client in-game attempt in 2–5 working days. Allow roughly 1–3 additional weeks for cross-platform integration, packaging and reliability tests if no deeper transport or save issue appears. A new implementation would likely take several weeks to months. It would have to match Photon connection negotiation, reliable UDP, fragmentation, V18 serialization, three roles, lobbies, actor and room state, routing, leave and reconnect behavior. No in-game integration work was timed.

## Open-source choices

[Official Photon Server](https://doc.photonengine.com/server/v5/getting-started/photon-server-versions) lists Windows and Linux x64 distributions. For native macOS, LuxonServer has the closest match among the projects reviewed. [Release v1.6.1](https://github.com/niansa/LuxonServer/releases/tag/v1.6.1) includes arm64 and x86_64 macOS executables. I tested only arm64. FoY is absent from the [release compatibility list](https://github.com/niansa/LuxonServer/blob/v1.6.1/compatibility.txt).

The [Luxon library](https://gitlab.com/luxon_project/Luxon/-/blob/815d87d774703d6d27e1dbba45824c052b7fb07d/README.md#features) provides the reliable UDP transport and [V18 codec](https://gitlab.com/luxon_project/Luxon/-/blob/815d87d774703d6d27e1dbba45824c052b7fb07d/src/ser/ser_gp_binary_v18.cpp#L608-641). LuxonServer adds [regions](https://github.com/niansa/LuxonServer/blob/v1.6.1/src/handler_nameserver.cpp#L24-L63), [matchmaking](https://github.com/niansa/LuxonServer/blob/v1.6.1/src/handler_masterserver.cpp#L281-L436), [property updates](https://github.com/niansa/LuxonServer/blob/v1.6.1/src/handler_gameserver.cpp#L528-L596) and [event routing](https://github.com/niansa/LuxonServer/blob/v1.6.1/src/game.cpp#L284-L375). The tested December revision also includes changes to [empty custom arrays](https://github.com/niansa/LuxonServer/commit/a68e1b2c1fe8b45c2d9504c2599b74ececa7ec33), [timeouts](https://github.com/niansa/LuxonServer/commit/b5cf048bf012a71b68e19d41e283d33122c7ab26) and [leave cleanup](https://github.com/niansa/LuxonServer/commit/640f77a4f35838850753bf4fa62f5fc815595b5d). Their individual effects were not isolated.

Both the [server](https://github.com/niansa/LuxonServer/blob/4579c68317f3d9a7725912a438f8789c2b3dbdef/LICENSE) and [library](https://gitlab.com/luxon_project/Luxon/-/blob/28f04c8d06582599ad427f09d73e82008eadd7f5/LICENSE) are BSD-3-Clause. The project has separate [clean-room contribution rules](https://github.com/niansa/LuxonServer/blob/4579c68317f3d9a7725912a438f8789c2b3dbdef/CLEAN_ROOM.md). This investigation inspected proprietary client internals. Keep its compatibility findings, tests and patch out of upstream submissions. Review game and SDK terms separately before distributing an integration.

The other projects were reviewed from source and documentation only.

| Other project | Fit for FoY |
| --- | --- |
| [Segually/photon-server](https://github.com/Segually/photon-server/blob/94894b7ea8d60a0308aff11773bc9a02bf2e7f8b/README.md) | [.NET 10](https://github.com/Segually/photon-server/blob/94894b7ea8d60a0308aff11773bc9a02bf2e7f8b/photon-server.csproj), UDP, V16/V18. Its [lobby list](https://github.com/Segually/photon-server/blob/94894b7ea8d60a0308aff11773bc9a02bf2e7f8b/PhotonServer.cs#L1233-L1248) omits custom fields including FoY's join code. The [license](https://github.com/Segually/photon-server/blob/94894b7ea8d60a0308aff11773bc9a02bf2e7f8b/LICENSE) is GPLv3. The README also requests private, noncommercial use. |
| [pyPhotonRealtime 0.2.0](https://github.com/Michael-K-Stein/pyPhotonRealtime/blob/19ddba82cf9e50d4519eddc9c75eace8f7c6239d/README.md#self-hosted-server) | V16/V18 with a TCP-only server and [Windows SDK tests](https://github.com/Michael-K-Stein/pyPhotonRealtime/blob/19ddba82cf9e50d4519eddc9c75eace8f7c6239d/tests/e2e/test_sdk_demos_local.py). No reuse license found in the [release tree](https://github.com/Michael-K-Stein/pyPhotonRealtime/tree/19ddba82cf9e50d4519eddc9c75eace8f7c6239d). |
| [55GMS multiplayer](https://github.com/55gms/multiplayer/blob/73f6112e403c72a790570258cdd4fd25301f8b3b/README.md#L5-L13) | [MIT per package metadata](https://github.com/55gms/multiplayer/blob/73f6112e403c72a790570258cdd4fd25301f8b3b/package.json#L9). Game-specific PUN2 V18 over WebSocket. Lacks the required UDP gameplay path. |
| [albion-rust-photon](https://github.com/yusakman/albion-rust/blob/71d86a28a30d1edbbc84a0c6c893bc5af4b1953c/README.md#L137-L139) and [PhotonPackageParser](https://github.com/0blu/PhotonPackageParser/blob/37ac7beed721aaee2a98b3741142ccae98246904/README.md) | Parsers for [V18 (MIT)](https://github.com/yusakman/albion-rust/blob/71d86a28a30d1edbbc84a0c6c893bc5af4b1953c/LICENSE) and [V16 (MIT)](https://github.com/0blu/PhotonPackageParser/blob/37ac7beed721aaee2a98b3741142ccae98246904/LICENSE) respectively. Neither serves rooms. |
| [ENet](https://github.com/lsalzman/enet), [LiteNetLib](https://github.com/RevenantX/LiteNetLib), [Nakama](https://github.com/heroiclabs/nakama) | Useful networking libraries or backends. None supplies the complete Photon Realtime endpoint this game expects. Using them would require a compatibility layer or extensive client changes. |

## Reproducing the native build

I used Apple Clang 21, CMake 4.5.1 and Ninja on arm64. The [server build definition](https://github.com/niansa/LuxonServer/blob/4579c68317f3d9a7725912a438f8789c2b3dbdef/CMakeLists.txt) requests mbedTLS 3.6.5 through Luxon, commoncpp 1.2.1, magic_enum 0.10.0 and Boost.PFR 1.93.0. I staged those sources in private temporary directories and passed their paths to CPM for an offline compile. This equivalent fresh checkout lets CPM fetch them.

```sh
git clone https://github.com/niansa/LuxonServer.git
cd LuxonServer
git checkout --detach 4579c68317f3d9a7725912a438f8789c2b3dbdef
git submodule update --init Luxon tracy
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=MinSizeRel \
  -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_EXE_LINKER_FLAGS=-Wl,-dead_strip \
  -DLUXON_SERVER_ENABLE_WEBSERVER=OFF -DLUXON_SERVER_ENABLE_MULTIPROCESSING=OFF \
  -DLUXON_SERVER_ENABLE_SETTINGS_DATABASE=OFF -DLUXON_SERVER_USE_SPDLOG=OFF \
  -DLUXON_SERVER_USE_SANMAKE=OFF -DLUXON_SERVER_USE_TCMALLOC=OFF
cmake --build build --target luxon_server
```

The accompanying local test archive contains only source, a patch, a license notice, a restricted loopback configuration and instructions. It requires the user's own libraries from [build 27436499](https://github.com/ericschaal/foy-macos/blob/727cd39441d5babbc8952147bbb645f69ace4b02/titles/foy/checksums/windows-27436499.json) and a separately sourced server. No release binaries or game files are included.

On the research Mac, `.build/foy-lan-check-20261227/local/README.txt` gives a one-command test using the retained patched executable. The last check of this local copy passed lobby refresh, clean leave, private joining and the slower four-player readiness test. It delivered all 1,260 measured updates with a maximum navigation delay of 2.385 s. These generated files are ignored by Git and can disappear in a clean build.
