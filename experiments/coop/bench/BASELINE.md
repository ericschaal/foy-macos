# Co-op baseline before further patch changes

27 December 2026 · Apple M5 Pro · macOS 27.2.1 arm64 · Python 3.9.6 · .NET SDK 11.0.101

The [testbench](README.md) runs Steam build `27436499` (`Coop_1854`) and
its Photon Realtime 5.1.5 libraries locally. The reference patch is the
existing receive pump at Git revision `6431133`. The unpatched control
performs one incoming dispatch and one outgoing send per simulated frame.
The installed patch can dispatch up to three additional commands within
its soft 1 ms budget.

**The largest delay was on the guest.** On the typical link at 60 fps,
the median time to take ownership while loading fell from 2,799 ms to
251 ms with the existing guest patch. Host-only took 2,818 ms. After
loading, the same comparison was 321 ms versus 315 ms. This explains
a temporary named-owner indication under load. A persistent lock still
needs a gameplay reproduction.

The [CSV](baseline.csv) covers 222 trials in 74 configurations with seeds
7–9. Two batches used the same game, patch and server. The first covered
162 adaptive, fixed, ownership and inventory trials. The second added
48 join-time ownership trials and 12 reconnects on direct and typical
links. The longer repeat was stopped after these groups. The reference
excludes larger worlds, extra players and poor or stress reconnects.

## Ownership while the house loads

**The guest can see a named host for several seconds on an unlocked
item.** The guest requested one registered item three seconds after
the workload started and another 750 ms after the reliable stream
finished. Both requests used reliable delivery. The bench verified that
the early request happened while the host was still sending pieces and
the guest was still receiving them.

Each row gives medians of three trials with 210 pieces, 220 deletions
and a 60 fps guest. The typical link adds 80 ms client–server RTT,
±15 ms jitter and 0.5% loss per datagram.

| Link | Patch | Queue at first request | Early grant | Later grant | Early item usable | Host guard expired early |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Direct | Stock | 136 | 2,600 ms | 148 ms | 2,702 ms | 3/3 |
| Direct | Host | 136 | 2,596 ms | 149 ms | 2,718 ms | 3/3 |
| Direct | Guest | 0 | 54 ms | 145 ms | 164 ms | 0/3 |
| Direct | Both | 0 | 51 ms | 146 ms | 168 ms | 0/3 |
| Typical | Stock | 134 | 2,799 ms | 321 ms | 2,916 ms | 3/3 |
| Typical | Host | 127 | 2,818 ms | 315 ms | 2,923 ms | 3/3 |
| Typical | Guest | 0 | 251 ms | 315 ms | 365 ms | 0/3 |
| Typical | Both | 0 | 237 ms | 336 ms | 347 ms | 0/3 |

With stock peers on the typical link, the early request reached the
host in a median 83 ms. The host took 3 ms to process it. From grant
enqueue to guest dispatch took 2,706 ms. That last interval includes
transport, the guest queue and frame scheduling. The corresponding
interval with the guest patch was 145 ms. Component medians were
calculated independently.

All 24 handoffs in the table during loading and all 24 after loading converged.
In these trials the host sometimes passed its local ownership check
again before seeing confirmation. We observed no overlap in usable
ownership at the sampled frames on these two links at 60 fps.

With the same 60 fps workload, the guest and host **both passed their
local ownership checks** for 43–50 ms on the poor link and 138–144 ms
on the stress link in all six stock early requests. None of the six
guest-patched trials showed overlap. The slowest patched stress grant
still took 1,916 ms. The host received confirmation about 1,939 ms after
processing that request, close to the two-second guard. These checks do
not demonstrate a duplicate interaction or a lost item.

Across all 48 paired trials the host's two-second guard expired 21 times
during loading, always with an unpatched guest, and never after loading.
On direct loopback at 30 fps the median early grant took 9,257 ms stock
and 99 ms with the guest patch. At 120 fps it took 89 ms and 50 ms.

## Building, movement and item state

The adaptive 210-piece workload at 60 fps on the typical link produced
these medians. Span measures the time between the first and last create
callbacks. The game also adjusts its sending rate as feedback arrives.

| Patch | Create span | Update p95 | Peak incoming queue | Host waits |
| --- | ---: | ---: | ---: | ---: |
| Stock | 27.515 s | 5,323 ms | 320 | 1,729 |
| Host | 27.519 s | 5,326 ms | 320 | 1,729 |
| Guest | 15.134 s | 184 ms | 17 | 1,175 |
| Both | 15.135 s | 180 ms | 13 | 1,175 |

With fixed sending times on direct loopback, stock and guest-patched
spans were 51.268 and 15.099 seconds at 30 fps, 25.636 and 15.071 at
60 fps, and 15.068 and 15.060 at 120 fps. Host pacing still spreads out
construction even when the guest keeps up. Adaptive timing varied.
One guest-patched direct trial took 31.334 seconds against a median of
15.748 seconds. Three repeats give limited evidence about rare stalls.

* All 170,604 reliable building updates across 24,372 pieces and 30,360
  deletion rows passed the checks. No unrelated control object was removed.
* The relay dropped 1,177 of 138,070 datagrams. Of 11,446 unreliable
  movement samples, 198 were missing and 11 arrived out of sequence.
  The bench does not measure visible teleporting.
* All 48 separate ownership trials and 48 inventory trials converged.
  Each inventory run preserved a single item through transfer and
  correction. The host received two resync requests per run.

## What “blocked by Host” can mean

Static inspection of `UI.HUD.InteractionHUD.ResolveOwnerLabel` shows that
the game can display **Host** for an unresolved owner (ID −1). It can
also show the actual owner's nickname. The label alone cannot distinguish
an explicit lock from a pending transfer. The bench verified that an item
with ID −1 as its owner can be unlocked and still direct its request to
the host. It does not render the HUD.

**A nickname narrows the diagnosis.** If the guest sees the host's actual
player name, the guest resolved that actor and still considers them the
owner. In `joining` the guest must resolve a synthetic host nickname on
every frame from request to grant, with the lock flag clear. The time to the grant
is the interval the guest still attributes the object to that host after
asking. A missed grant leaves the same named owner in the offline test.
Missing confirmation alone would leave the guest believing it owns the
object, so that failure is a weaker match for the named-host symptom.

The offline checks exercise two distinct registration failures in the
game's real ownership handlers. Each starts with an unlocked host item.

| State when the grant arrives | Guest after transfer delay | Host after two seconds |
| --- | --- | --- |
| Host and object receiver registered | Owns the item and sends confirmation | Recognizes the guest |
| Host missing from guest's spawned-player registry | Owns the item, sends no confirmation | Still considers itself the owner |
| Grant receiver missing on guest | Never applies the grant | Still considers itself the owner |

Registering the missing entry afterward did not automatically replay the
missed message in these checks. Requests and grants target one actor.
Confirmation goes to other spawned players. The isolated test advances
the game clock through the transfer timeout without playing the full
scene. The actual spawn flow normally sends reliable spawn messages.
These induced failures cannot establish how often either condition occurs
in play.

## Separate retry check

I ran 24 more stock ownership trials using the stress profile and seeds
10–33. The guest made a second, reliable request after 1,250 ms in four
trials. In one, the host saw only one of the two unlocked requests. In the
other three, the host saw both. All 24 transfers completed with exactly
one grant in each direction. Median time from the first unlocked request
to assignment was 682 ms, with a range of 531–1,867 ms. A timeout alone
cannot tell a missing request from a delayed reply.

These trials are separate from the reference CSV. Reproduce them with
`--case ownership --profile stress --variant stock --seed 10 --repeat 24`.
The second click is scripted test input. The receive patch adds no retries.

## Reading the CSV

[Aggregate measurements](baseline.csv) use milliseconds. The runner reports
per-peer JSON for each run. For each column the CSV takes the worst guest
within a run and then the median across repeats, except where noted.

* **waits** counts host coroutine yields. Each nominal 10 ms pause takes
  two simulated 6.5 ms host frames. The 210-piece fixed case uses 1,175
  waits. Feedback can change this count in `adaptive` and `joining`.
* **spanMs** measures first to last create callback. Minimum and maximum
  span show variation between runs. **drainMs** runs from the first host
  building enqueue to the last building callback. Neither is total join
  time or time to visible geometry.
* **p95Ms** is the per-run 95th percentile of enqueue-to-callback delay
  over all seven reliable updates per piece. **peak** samples Photon’s
  incoming queue before dispatch. The SDK excludes unsequenced traffic.
  **p99TickMs** covers guest networking and callbacks in the console loop.
  It excludes rendering, Unity physics and frame sleeps.
* **motionGapMs** and **motionMaxMs** are the longest interval between
  received movement samples and oldest delivered sample per run. Motion
  counts total expected copies, misses and sequence reversals across
  guests and repeats. Missing samples are allowed on this unreliable path.
* **grantMs** measures the normal unlocked request through assignment in
  `ownership`. **retries** totals deliberate second clicks. **inventoryMs**
  covers the guest's complete transaction script. **requests** counts
  application-level resync requests received by the host.
* **resends** totals SDK reliable command retransmissions from clients.
  **drops** and **datagrams** total losses and attempts through both
  relay directions while impairment is enabled, including the first
  snapshot and reconnect in `rejoin`. SDK counters there start after rejoin.
* **early** and **late** columns pair the two `joining` requests within one
  session. Queue depth is sampled when the guest asks. Request time ends at
  host dispatch. Host time covers the game handler that enqueues the grant.
  Reply time ends at guest callback entry. Grant time covers all three.
  Usable time also includes the 100 ms transfer guard and frame polling.
  Timeouts count runs where the host's two-second transfer guard expired
  before confirmation and it again passed the ownership check. Maximum
  overlap estimates how long both peers passed their local ownership
  checks, sampled at frame boundaries. No competing action is performed.
  A first request can include runtime initialization overhead.

## Reproducibility

The [original input manifest](https://github.com/ericschaal/foy-macos/blob/727cd39441d5babbc8952147bbb645f69ace4b02/titles/foy/checksums/windows-27436499.json)
pins the game libraries used for these measurements.
The server uses LuxonServer `4579c68` with the
[two loopback changes](luxon/loopback.patch). SHA-256 of the measured inputs
appears below.

| Input | SHA-256 |
| --- | --- |
| FoyCoop.dll | `0882b1d764690786e0937e4d67f882f8c6ca583c764d5945415056c661a49189` |
| luxon_server | `95d66db9e053bc957193e2a4c9f08503c75638a878ec802f9e7d65ad0c184d04` |

This bench covers the managed game paths named in the [workloads](README.md#workloads).
It cannot establish visible stalls, item loss after saving, concurrent
withdrawal behavior or results on Photon Cloud. During calibration a
graceful room leave under impairment produced `DisconnectByServerReasonUnknown`
on the local server. One immediate reconnect also failed under stress.
The same seed passed on repetition. Logs showed that a new login could
reach the server before the previous game connection closed. In the
measured case the guest deliberately disconnects, waits for the host to
observe departure, then reconnects with a new actor. Final graceful leave
is tested on clean loopback. Guests join sequentially before the workload.
