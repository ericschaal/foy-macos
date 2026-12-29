# Photon Realtime and co-op delays in Survival: Fountain of Youth

27 December 2026 · Steam build **27436499** · **Coop_1854** · [Realtime 5.1.5, UDP, GpBinaryV18](LAN.md#what-has-to-work)

**For faster scene transfer, update both peers.** [Fast join](../integrations/packages/coop/README.md#fast-join) requires matching versions. A patched guest can still help a stock host. In the [initial loopback test](LAN.md#which-mac-needs-the-patch), extra guest dispatches cut building-message delay from 2,422 to 90 ms (median 95th percentile across three runs). Patching only the host gave 2,427 ms. The simulated host granted every request.

**For falling materials, patch the sender.** The [scene sender](../integrations/packages/coop/) can send a pending support before the item resting on it. If two players own those objects, the item sender and the joining player need the patch. A separate owner-side check keeps falling items awake after demolition.

The full Git checkout includes a one-Mac testbench in `experiments/coop/bench/`. It exercises the game's adaptive sender, ownership checks, inventory corrections and movement decoder over impaired loopback links. See `BASELINE.md` there for the results with synthetic scenes and the existing receive patch. The earlier fixed-rate measurements below isolate guest throughput.

FoY also spaces out the creation of each piece. For a nearby standalone building, the host waits at least once for distance, then once per distinct initial sync component at the default minimum multiplier. Each wait yields a Unity coroutine for 10 ms and resumes on an eligible [later frame](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/WaitForSeconds.html). A single component can send several events. Measure time from the first to last create separately from the delay on individual messages. A guest that keeps up can still watch the house appear in stages.

## Boat docking

Local fast travel calls `RaftMotorBehaviour.StartDocking`. The owner aligns both
docking sockets, but the next ordinary event 41 only snaps the guest's position
over long distances. The hull can hit the pier before it turns. Sending those
four fields reliably produced the same collision. The [co-op patch](../integrations/packages/coop/README.md#boat-docking)
calls `RaftSyncer.SyncHardPosition` on the warp frame, just as travel between
regions does. The guest applies both position and heading before physics runs.

An offline Unity replay used the original canoe, pier, buoyancy and docking
coroutine, flat water and in-memory event delivery. Each run tested 16 initial
headings spaced 22.5° apart for 16 simulated seconds.

| Arrival | Headings that hit the pier before the fix | With the fix |
| --- | ---: | ---: |
| 90° pier, 60 fps | 15 of 16 | 0 of 16 |
| 90° pier, 120 fps | 15 of 16 | 0 of 16 |
| Return to 337.5° pier, 30 fps | 15 of 16 | 0 of 16 |

With the earlier add-on, 14 headings hit on the first physics step after
delivery. The opposite heading hit later. Removing the pier stopped the jump.
In a separate test, handing ownership to the guest after arrival could send
the bad pose back to the host. A transfer is not required for the guest to
hit the pier.

For a live check, seat the guest and fast travel between differently oriented
piers in the same region. Check both screens as the host walks away and the
guest leaves the seat. Repeat in reverse and check ordinary sailing. A stuck
exit control needs its own guest-side evidence. Check the passenger's follow
target (134) separately from boat movement (41) and ownership (6 and 7).

## Large base replay

Two local Photon clients exchanged a 220-row removal snapshot and 210 simulated building pieces over loopback. The host sent seven reliable messages per piece, with 1,175 waits of 13 ms spread over the stream. The guest ran the compiled patch in a simulated Unity frame loop. The table measures the time between the first and last creation callbacks. It excludes rendering and the rest of the join.

| Guest target | Original | Patched | Peak queued commands, original → patched |
| --- | ---: | ---: | ---: |
| 30 fps | 51.41 s | 15.17 s | 1,091 → 11 |
| 60 fps | 25.70 s | 15.15 s | 641 → 12 |
| 120 fps | 15.18 s | 15.27 s | 14 → 12 |

Each 60 fps result is the median of three runs. The other settings ran once each. All ten runs delivered all 1,470 building messages. At 60 fps, the 95th percentile of building-message delay fell from 10,236 to 111 ms. At 120 fps the original guest already kept up with the host. A two-player game is still needed to measure visible loading and the cost of the callbacks on frame time.

## Interactions during a join

The host can grant ownership immediately and still time out waiting for the guest to confirm. A grant can sit behind hundreds of scene messages queued during loading. The [receive pump](../integrations/packages/coop/ReceivePump.cs) drains them in order after the guest requests ownership. It checks the same 1 ms budget between calls. After one second or an empty queue, the usual three extra calls per frame apply again.

The `restore` test holds the loading transition for three seconds while the game dispatches normally. The guest then requests a known, unlocked object during a transfer of 96 pieces and 220 removal rows. Both clients use the patch. The comparison covers `34612ef` and `545071b`. Each timing is the median of three trials from the request until the guest applies the grant.

| Guest | Link | Before | With catch-up | Host timeouts before → after |
| --- | --- | ---: | ---: | ---: |
| 30 fps | Direct | 2,000 ms | 232 ms | 3 → 0 |
| 30 fps | Typical | 2,067 ms | 235 ms | 3 → 0 |
| 60 fps | Direct | 601 ms | 64 ms | 0 → 0 |
| 60 fps | Typical | 651 ms | 217 ms | 0 → 0 |

The typical link adds 80 ms client-to-server round trip with ±15 ms jitter and 0.5% packet loss. These simulated frame loops exercise real Photon clients and the game's reliable request path. They exclude rendering, prefab work and total world load time.

The [`stalled` workload](../experiments/coop/bench/README.md#workloads) also suspends guest dispatch after the first piece until the spawn hold ends. In four trials at 30 and 60 fps on direct and typical links, 287–294 commands were waiting. With 96 buildings, the unpatched guest received its grant after 5.58–11.40 s. With both peers patched the grant took 166–334 ms and all four host timeouts disappeared. Timeouts remain possible. In 24 additional `restore` trials with 2% or 5% datagram loss, one grant took 2.97 s. Both peers eventually agreed on the owner.

## Can initial scene transfer run ten times faster?

For the installed path, run [the mixed Unity scene](../experiments/coop/bench/README.md#mixed-scene-in-unity). Its guest verifies six updates on each building, including the resource container. It uses the actual patch and records per-guest packet digests. The measurements below describe the earlier prototypes.

### Building-only prototype

The [two-client benchmark](../experiments/coop/bench/README.md#packed-building-experiment) uses a separate test-only sender. Both clients use the same co-op patch. The experimental sender replaces waits between components with short batches of up to three buildings. It stops at 48 buildings awaiting application by the guest. The receiver checks the original seven updates per building in order.

Five pairs on each link used seeds 20–24, a 60 fps guest, 350 synthetic buildings and 220 removals. Each pair alternated which variant ran first. Times cover the first create sent through the final state received. Startup, rendering and prefab loading are outside this measurement.

| Link | Ordinary schedule, median | Packed, median | Paired speedups | Median p95 event delay |
| --- | ---: | ---: | ---: | ---: |
| Direct | 49.31 s | 1.77 s | 14.3–38.8× | 150 → 32 ms |
| Typical | 26.29 s | 2.03 s | 11.8–13.7× | 184 → 166 ms |

On direct loopback, the ordinary sender took 1,959–5,309 waits with zero retransmissions. Application ping variation can trigger additional waits even locally. The best direct result overstates the gain on a steady link. Guest work can also arrive in bursts. The median worst tick on the typical link rose from 5.61 to 6.26 ms.

### Earlier mixed-object prototype

This earlier test timed the guest's request through creation of 350 objects, all five initial updates for each of 197 buildings, and two ownership transfers. Each trial also checks that the stack stays up and the planks fall after demolition. These are headless players with simplified colliders. Both variants use the game's adaptive pings and the patch's receive pump. The ordinary guest must dispatch multiple events in a frame. Limiting it to one made the ordinary sender look much slower.

The experimental sender sizes each batch by bytes, checks its work budget between coroutine steps and stops at 16 unconfirmed batches. A guest acknowledges every second batch after applying it. These receipts measure something [Photon transport acknowledgements](https://doc.photonengine.com/realtime/v5/reference/low-level-transport) cannot tell the sender on their own.

At 60 fps the test alternated which variant ran first. Seeds started at 40. Times are medians, with separate ratios for the individual pairs. The links simulate client-to-server RTT, jitter and independent datagram loss.

| Link | Pairs | Ordinary | Batched | Ratio of medians | Paired speedups |
| --- | ---: | ---: | ---: | ---: | ---: |
| Direct | 5 | 12.295 s | 0.931 s | 13.2× | 13.1–13.4× |
| 80 ± 15 ms, 0.5% loss | 5 | 12.420 s | 1.198 s | 10.4× | 9.2–16.5× |
| 150 ± 30 ms, 2% loss | 3 | 14.142 s | 2.203 s | 6.4× | 5.9–7.8× |
| 250 ± 50 ms, 5% loss | 3 | 14.507 s | 4.470 s | 3.2× | 2.6–4.9× |

Across the first two links and 24 further batched runs at 30, 60 and 120 fps, the largest serialized batch was 872 bytes. No batch fragmented. The highest estimate was 194 application messages in a second for these two players, counting requests and deliveries against [Photon's room guidance](https://doc.photonengine.com/realtime/v5/troubleshooting/faq). The first batch took up to 7.39 ms on the host and 6.24 ms on the guest. Later batches stayed below 0.83 ms in this fixture.

These results exclude disk loading, actual prefab creation and rendering. Measure time to control and interaction separately in a private game.

## What this build sends

In the shipped `OwnerSyncer.AskOwnershipViaEvent`, request **8** defaults to unreliable, unsequenced delivery. Looking at an object and deliberately interacting can share this method's one-second cooldown. `InteractionManager.CanAddInteraction` and `BuildingBehaviour.ValidateOwnershipForChange` use the default. The hook and winch already request reliable delivery. Transfer **6** is reliable. FoY counts send attempts without checking the `OpRaiseEvent` result.

For deliberate interactions, test the existing [reliable option for one-off events](https://doc.photonengine.com/realtime/v5/getting-started/quick-start). Keep the separate two-second per-object throttle on requests triggered by looking. Trace cooldown suppression, enqueue result, receipt, [lock decision](LAN.md#would-a-lan-server-fix-co-op-synchronization), transfer and applied owner. Count repeated requests per object and owner. Reliable delivery cannot help a request suppressed before sending. Preserve lock checks and never replay inventory changes on a timer.

## What to measure

Compare both clients during a base join and after loading. Time each request and reply pair on one clock. Keep timings and counts without identities or payloads.

The [v5 traffic counters](https://doc.photonengine.com/realtime/v5/reference/traffic-stats-cs) below are present in the bundled `client.RealtimePeer.Stats`. Both queue counts are on the peer itself. Compare numeric snapshots over nonzero intervals. Start over on reconnect or server switch. The [v5 migration guide](https://doc.photonengine.com/realtime/v5/getting-started/migration-v4-to-v5) supersedes the [4.1.4.8 .NET reference](https://doc-api.photonengine.com/en/dotnet/current/index.html).

| Observation | Next check |
| --- | --- |
| Guest delay grows despite low ping | Sample `QueuedIncomingCommands` before and after the [receive pump](../integrations/packages/coop/ReceivePump.cs). Track frames hitting its limits. In 5.1.5 this count excludes unsequenced traffic and the pending command queue. Zero can hide work. |
| Replies wait after a callback | Check `QueuedOutgoingCommands` after the stock send and late callbacks. It excludes acknowledgements. [Look for regular returns to zero](https://doc.photonengine.com/realtime/v5/reference/low-level-transport). |
| Loading freezes | Compare frame gaps with `LongestDeltaBetweenDispatchCalls` and `LongestDeltaBetweenSendOutgoingCalls`. These are maxima. `LastDispatchDuration` covers only the latest call. |
| Calls stay regular but latency jumps | Compare live `RoundtripTime`, `RoundtripTimeVariance` and `UdpReliableCommandsInFlight` with interval changes in `UdpReliableCommandsResent`, `UdpFragmentsIn`, `UdpFragmentsOut`, `BytesIn` and `BytesOut`. Resends indicate late or missing acknowledgements. |

## When queues grow

1. **Check the send phase.** Photon's [C# workflow](https://doc.photonengine.com/realtime/v5/connection-and-authentication/realtime-workflow-cs) describes 30 full `Service()` cycles per second or one per frame as common. Each cycle repeats `DispatchIncomingCommands()` while true, then does the same for `SendOutgoingCommands()`. When splitting them, dispatch early and send after game updates. FoY's extra dispatch runs after the stock send. If data remains, test a late main-thread send and repeat only while true, counting the stock call toward [three consecutive sends](https://doc.photonengine.com/realtime/v5/reference/performance-tips). Compare reply time, packet count and frame time against receive-only.
2. **Reduce repeated state.** [Coalesce redundant samples and interpolate movement](https://doc.photonengine.com/realtime/v5/reference/performance-tips). Preserve creates, deletes and transactions. [UDP channels](https://doc.photonengine.com/realtime/v5/reference/low-level-transport) sequence independently and lower numbers send first. Missing reliable commands can stall later sequenced updates on their channel. Keep dependent reliable building events (1, 22–24, 26, 28) ordered. Nearby movement event 5 is already unreliable and unsequenced. The inspected path has no explicit per-sample sequence or time in the movement payload. Measure arrival gaps and existing position corrections before changing the send rate or adding another smoothing step.
3. **Check size before batching.** The [default 1,200-byte datagram includes overhead](https://doc.photonengine.com/realtime/v5/reference/performance-tips). Oversized events need reliable fragments and wait for reassembly. The [8 KiB unsequenced failure](LAN.md#why-four-clients-need-a-real-gameplay-test) involved synthetic data on LuxonServer. Photon Cloud remains untested.

### Testing two extra sends

I used an earlier build of the receive patch on both synthetic clients. The host tried up to two extra sends after its normal send, only for queued data and within a 1 ms soft limit. It repeated only while the prior extra call returned true. Results are medians of three runs of the 36-piece loopback test per setting. The figures measure creation to callback, including scheduling.

| Six reliable events per piece | Usual host send, p95 | With extra sends, p95 |
| --- | ---: | ---: |
| Small events queued before the usual send | 87 ms | 85 ms |
| The same events queued after it | 108 ms | 89 ms |
| 650 extra bytes per event to force separate packets | 1,984 ms | 55 ms |

The last row deliberately overloaded the sender. The peak remaining queue dropped from 115 to four commands. Neither case recorded resends or fragmentation. Check whether a real join leaves outgoing data queued across frames before adding more calls. The [pacing check](../integrations/packages/coop/JoinPacing.cs) uses the existing join probes to recover after a short stall. It adds no send calls.

### Removed objects on join

The host handles request **11** by starting the object stream and sending a targeted, reliable **153** snapshot. Request **152** also has a snapshot handler. The presence of that handler alone cannot establish that the guest asks twice. The snapshot sorts deletions by distance and contains a nested array of scene ID and position per row. The receiver reads the first field. This is separate from Photon's room cache.

Two effects are worth measuring independently.

* **Delivery.** With 1,024 artificial rows, the original shape took 17 reliable fragments. Keeping only the ID in each nested row took five. The game handler accepted both shapes and removed only the expected test objects with stub Unity objects. More send calls drained the original queue sooner but left the fragment count unchanged. Keep the original format until compatibility, ordering and other client builds have been checked.
* **Processing.** The guest checks its live network objects and scene registry first. For each unresolved ID, `NetworkEventHandlerObjects.FindSceneIdIncludingInactive` calls [Unity's scene-wide search](https://docs.unity3d.com/2022.3/Documentation/ScriptReference/Object.FindObjectsOfType.html). A found object can be registered. A genuinely absent ID can cause another full scan. In a separate Unity startup test with thousands of temporary components, repeated misses scaled up to a visible hitch. Registered lookups took microseconds.

Log the snapshot count per scene, rows, hits in each registry, fallback scans, unresolved IDs and elapsed time. If misses repeat, test one fallback scan on the first miss per snapshot. Keep the existing removal and ordering rules and discard temporary results immediately. Verify inactive objects, duplicate IDs, deleted objects and a scene change. A receive budget cannot interrupt an expensive callback.

## Scene transitions and errors

Keep the game's [send and acknowledgement path active during loads](https://doc.photonengine.com/realtime/v5/reference/performance-tips). The [receive patch](../integrations/packages/coop/ReceivePump.cs) also checks the player count, spawn registry and loading transition. A private Steam host test showed that local spawn event 4 can execute during restoration and take over 200 ms at the original rate. The game initializes scene and entity synchronization in that callback. Trace missing receivers against object creation. If [room caching](https://doc.photonengine.com/realtime/v5/gameplay/cached-events) is in use, properties precede cached events and live traffic can wait. Early operations can return `-3`. Actor-targeted events bypass that cache. [Master changes](https://doc.photonengine.com/realtime/v5/gameplay/hostmigration) do not redirect events already addressed to the old master.

Record operation failures, disconnect causes and the first callback exception. [An uncaught exception can skip later listeners](https://doc.photonengine.com/realtime/v5/connection-and-authentication/dotnet-callbacks) for that callback. The [SDK release notes](https://doc.photonengine.com/realtime/v5/getting-started/release-notes) list later fixes for concurrent UDP sends and fragment numbering in 5.1.10, delta formatting in 5.1.12 and acknowledgement processing in 5.1.15. Their impact on FoY is unknown.
