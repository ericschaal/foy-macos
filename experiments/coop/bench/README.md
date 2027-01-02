# One-Mac co-op testbench

Run the game's managed networking code in separate host and guest processes
on one Apple silicon Mac. The host uses a synthetic base with the same
aggregate size and component mix as the large-base test. The guest has to
apply the updates. [Baseline and limitations](BASELINE.md) · [CSV](baseline.csv)

**No save or Steam account is needed.** The bench never launches the installed app,
opens a save, redirects the installed game, or connects to Photon Cloud.
It reads five pinned DLLs from the original game and the compiled
`FoyCoop.dll` from the Mac port. The live patch stays unchanged.

## Run from the repository root

Use the full Git checkout, Apple silicon macOS with `/usr/bin/sandbox-exec`,
Python 3.9+ and the arm64 .NET 11 SDK on `PATH` outside your home directory.
The C# compiler runs directly, with no package restore. Supply Steam build
`27697416` (`master_1861`) in `game/` and a default `./foy convert` build in
`out/`. Use `--managed` and `--patch` to select other locations.

```sh
bench=experiments/coop/bench
/usr/bin/python3 -B -m unittest discover -s "$bench"
/usr/bin/python3 -B "$bench/run.py" --case logic
```

The first command tests the UDP relay, input checks and reporting. The
second checks the sandbox, dispatch guard, [automatic lights](../../../integrations/packages/lights/AutoLightsTests.cs)
and managed game logic without a server. The remaining commands need the [local server](#local-server)
and free UDP ports 27000–27003. Run one suite at a time.

```sh
# One guest, two ownership requests. Keep the summary on stderr.
make -s test-coop >/dev/null

# Broader checks and ten two-peer trials.
make test-coop-smoke

# Two headless Unity players. Use Python 3.10+ with UnityPy (tested with 1.25.4).
python3 -B "$bench/run.py" --case items --profile direct typical
python3 -B "$bench/run.py" --case demolition --variant stock host guest both --fps 30 60 120

# Check both mixed pairs, both stock and both patched at three frame rates.
python3 -B "$bench/run.py" --case items --variant host both stock guest \
    --profile direct typical poor stress --fps 30 60 120

# Three guests request the same scene together.
python3 -B "$bench/run.py" --case items --players 4 --variant host both

# An existing guest sends a plank before the host sends its floor.
python3 -B "$bench/run.py" --case split --players 3 --variant stock host sender receiver guest both

# Delay that floor for over 30 seconds with a continuous scene transfer.
python3 -B "$bench/run.py" --case split --players 3 --variant both --pieces 990 --fps 30

# Three matched comparisons with adaptive pacing, including host-only.
/usr/bin/python3 -B "$bench/run.py" --case adaptive --pieces 210 --rows 220 \
    --profile direct typical --variant stock host guest both --repeat 3

# Request two unlocked items, one during initial sync and one after it.
/usr/bin/python3 -B "$bench/run.py" --case joining --profile direct typical --repeat 3

# Request the first item as soon as the loading transition ends.
/usr/bin/python3 -B "$bench/run.py" --case restore --pieces 96 --variant both \
    --fps 30 60 --profile direct typical --repeat 3

# Full reference suite. Use a fresh results file and check the exit status.
mkdir -p .build
results="$(mktemp .build/coop-results.XXXXXXXX)"
/usr/bin/python3 -B "$bench/run.py" --baseline > "$results" &&
    /usr/bin/python3 -B "$bench/report.py" --baseline < "$results"
```

`make test-coop` runs the managed checks and one 64-piece join with a
patched guest on the typical link. It took about nine seconds on the
reference Mac. It prints grant times during and after loading, queue
depth, host timeout and overlap. Use it for quick iterations. The full
222-trial baseline is a separate, longer run.

Live trials load the built DLL. Rebuild the patch after changing its
sources. To test a trusted candidate, pass both
`--patch PATH` and `--patch-sha256 HEX` via `COOP_BENCH_ARGS` or directly
to the runner. Keep the same server and workloads. Compare the CSV
against the [reference](baseline.csv). Investigate correctness failures
before comparing timings. No fixed wall-clock threshold determines success.

The runner prints progress and errors on stderr, with one JSON object per
completed trial on stdout. A disconnect, timeout, malformed report, failed
game invariant or relay error stops the suite. No trial is silently retried.
`report.py` accepts a subset of runs by default. With `--baseline` it requires
all 222 distinct trials. Both modes reject duplicate trials and mixed builds.

## Packed building experiment

Only the console workloads use this prototype. To test fast join from the
installed patch, run [the mixed Unity scene](#mixed-scene-in-unity).

Compare the same two patched clients in alternating order. Run only on
the private test server. This variant changes the test players' protocol.
Neither the converter nor the installed co-op patch sends these messages.

```sh
/usr/bin/python3 -B "$bench/run.py" --case adaptive --pieces 350 \
    --variant both packed --profile direct typical --fps 60 --repeat 5 --seed 20
/usr/bin/python3 -B "$bench/run.py" --case joining restore --pieces 721 \
    --variant packed --profile direct typical --fps 30 60 --repeat 2
/usr/bin/python3 -B "$bench/run.py" --case stalled --pieces 721 \
    --variant packed --profile direct typical poor stress --fps 30 60 --repeat 2
```

The [experiment](Snapshot.cs) drives the same scene coroutine and replaces
its per-component delays with a target of 200 buildings per second.
Each reliable message carries up to three buildings. The guest applies the
seven original updates in order and acknowledges every six buildings.
The host pauses at 48 outstanding buildings, a nonempty outgoing queue or
48 reliable commands in flight. A fragmented building message fails the run.
The normal deletion snapshot can still fragment.

Compare `drainMs` (first create sent to final state received), `p95Ms`,
`slowTicks` (simulated frames taking over 1 ms) and ownership timings.
`messages` counts logical updates and `waits` counts coroutine yields.
`extraBuildings` counts dispatches carrying scene data through the pump.
`roomPeakBound` estimates application messages per second by adding each
client's busiest second of event requests and their targeted deliveries.
The test rejects 500 or more, following [Photon's room traffic guidance](https://doc.photonengine.com/realtime/v5/troubleshooting/faq).
It does not measure Cloud counters or model other players' traffic.
Use at least 640 pieces for a packed ownership test so the transfer is
still active after the three-second spawn hold. A slow link can leave too
few waiting events to test catch-up with `restore`. Use `stalled` to force
a backlog. Both cases require more than three queued commands.

## Mixed scene in Unity

Run two headless Unity players with the same patch. Use Python with
UnityPy as for `items`. The two variants alternate which runs first.

```sh
python3 -B "$bench/run.py" --case scene --variant both packed \
    --profile direct typical --fps 60 --repeat 5 --seed 40
python3 -B "$bench/run.py" --case scene --variant both packed \
    --profile poor stress --fps 60 --repeat 3 --seed 40
python3 -B "$bench/run.py" --case scene --variant packed \
    --profile direct typical poor stress --fps 30 60 120 --repeat 2 --seed 10
python3 -B "$bench/run.py" --case scene --variant packed \
    --players 4 --profile direct typical poor stress --fps 60
python3 -B "$bench/run.py" --case scene --variant packed \
    --pieces 5053 --profile direct typical --fps 60
```

The [Unity fixture](SceneTransfer.cs) starts the timer when the
guest asks for the scene. The guest must register all objects (350 by
default), apply six ordered updates including the empty resource container
on each of 197 buildings, and verify all are online. `drainMs` ends there.
The first guest asks for a plank while the scene is arriving.
`createdAtAsk` records how many objects it already has. `grantMs`
ends when it owns both planks. The stack, drop and floor removal
checks from `items` run afterward.
The host builds the fixture before registering the players as spawned
so initial broadcasts cannot substitute for the requested scene.

`both` uses the ordinary game coroutine. `packed` uses the installed
[fast join path](../../../integrations/packages/coop/README.md#fast-join).
The host sends a targeted spawn and the guest must request the scene
using the offered ticket. A batch can carry up to 12 simple creations or
36 events. It must stay below 960 serialized bytes and uses targeted,
ordered delivery. The host stops at 16 unconfirmed batches,
48 reliable commands in flight or more than three queued outgoing
commands. The guest acknowledges every second batch after application.
The test checks the final marker, each guest's digest of the ordered
packet bytes, the room traffic estimate and zero outgoing fragmentation.
Compare `worstStepMs` and `worstAfterFirstMs` on the guest to separate
the first batch from later work. The host tracks `p99HostMs` and
`maxHostMs` across late frame callbacks, including the receive pump.
Individual callbacks can take longer than the budget. Three and four
player tests require `packed`. Use `--pieces` up to 10,000 with
`packed` alone to exercise large queues with more simple bodies.

Both variants run the real receive pump and the game's adaptive
pings. The test requires a pacing reply and checks that the ordinary
guest dispatched multiple incoming events in a frame during transfer.
The loader reports a completed transition. The test uses simplified
colliders and excludes login, disk loading, production prefabs and
graphics.

## Workloads

| Case | What runs |
| --- | --- |
| `logic` | Always runs first. Includes the existing receive-pump tests, ordering, movement during a join, a vanished object, a departing requester, stale ping replies, pacing recovery, lock cooldowns, competing owners, late parent registration, rejected inventory changes and invalid payloads. |
| `adaptive` | Two players. FoY's `SendObjectsOnScene` coroutine, `ReliableQueueDelayManager` and ping events 164/165 run live. The receiver checks the ordered stream and applies building and resource state. |
| `joining` | During the adaptive stream, request an already registered, unlocked object after the game's three-second guest spawn hold. Ask for an identical second object after the last update and drain. Require both grants, confirmations and final ownership. |
| `restore` | Run the same handoffs while the guest's loading transition blocks extra dispatches up to the first request. Check that the normal three extra calls cannot clear the initial backlog in one frame. |
| `stalled` | After the first building arrives, suspend guest dispatch until the spawn hold ends. Keep the Photon connection active. Test whether the sender bounds outstanding work and the guest can catch up before the ownership timeout. |
| `world` | Two to four players. Records the same game-generated messages and waits at minimum pacing, then replays them at fixed times. Use this to separate receiver throughput from host feedback. |
| `ownership` | The host denies a locked request. The guest checks cooldown suppression, requests the unlocked object and returns it. After 1,250 ms without a grant the fixture simulates a deliberate second click using the reliable option. |
| `inventory` | Move a single item from a shared chest to the guest's bag, back to the chest and into the host's bag. Verify both peers, reliable echoes and the full correction after an excessive withdrawal. |
| `items` | Before connecting, each patched Unity player checks bed exits under both slope tiers, a high roof and an unrelated collider. Two to four players then check the plank stack, ownership transfers during and after a join, a deliberate drop and removal of a support. |
| `scene` | Compare native and negotiated transfers with two patched Unity players. Up to three guests can join together on the fast path. The default mix has 197 buildings, four planks and 149 other bodies. |
| `demolition` | Remove a floor 190–250 ms before the next owner position check. The unpatched owner must sleep in midair. With a patched owner, all peers must see the plank on the ground and receive the reliable final update. |
| `split` | Player 2 sends a resting plank to player 3 and hands over ownership while the host is still sending the scene. Require the floor to arrive over 250 ms late, all players to agree on the height, and the plank to fall after demolition. |
| `rejoin` | Receive a deletion snapshot, disconnect the guest, wait for the host to observe departure, reconnect with a new actor number, reconstruct the scene and receive a fresh snapshot and fixed building stream. |

With no scenario options the runner compares stock and guest-only in
`adaptive`, `ownership` and `inventory` on direct loopback. `--variant guest`
patches all guests. `--variant both` patches everyone. In `split`, `sender`
patches only the existing guest and `receiver` only the joining guest.
Both one-sided controls must reproduce the fall. The console tests
call the compiled pump after join and simulated spawn. Every loaded patched
guest in the large building streams must process building events through it.

The [items check](ItemPhysics.cs) uses a trusted local conversion (`--player`)
for its Unity runtime and physics settings. It builds a separate app with an
empty scene, no original startup callbacks and one process per player.
The host runs the game's scene sender with 30 nearer objects ahead of two
supports. Each guest creates test colliders and enables each floor when
the game's building syncer receives its online status. The fixture keeps
the production login loop inactive. Every client dispatches once per frame
to isolate send order from extra receive calls. All guests request the same
scene. The first takes ownership and the others observe both transfers.

With a stock sender, the first floor must arrive at least 250 ms after
the last plank. Both transferred planks must reach the lower surface three
metres below on every client. With a patched sender, each floor must be
active before its items arrive, including the bottom plank before the top
one. The check rejects even a temporary fall. An unrelated building with
an overlapping trigger must stay in the normal queue. Finally, the owner
moves one plank and syncs the other just before its floor is disabled.
This keeps demolition separate from a stock bug where an item checked
within its first 50 cm of free fall can go to sleep in midair. Both items
must stay on the ground for half a second on all clients within ten seconds.
Non-owners also wait for the owner's reliable resting update. This uses
synthetic objects and does not test the original prefab loader or a Steam
session.

The default world has 36 pieces and 220 deletion rows. Select 0–1,000 pieces
and 0–2,048 rows. Selecting `joining`, `restore` or `stalled` defaults to 210 pieces and
requires at least 64 to keep the stream active for the first request.
Use `--case world --pieces 0 --rows 0` for motion alone.
Each piece emits create event 1 followed by 22, 23, 24, 26, 28 and 31.
Real syncers apply state to in-memory objects. Event 28 checks dispatch
without a placement graph. The fixture supplies empty building containers.
The independent inventory case exercises populated ones.

Event 153 uses FoY's sorted deletion snapshot and object handler. The wire
cases use registered IDs. Offline checks also include unregistered, missing
and already removed IDs with unrelated controls. Straight-line movement
uses event 5 at 5 Hz. Position identifies a sample without adding a field.
The game decodes the position, rotation, velocity, input and speed. The
offline check includes a three-axis turn and exponential smoothing.
Missing unreliable samples are measured.

Both handoff comparisons use FoY's reliable request option both times so
that a dropped first click cannot explain the difference. It checks events
8 (request), 6 (grant) and 7 (confirmation), then the game's actual
ownership and transfer guards. The spawned-player registry is complete.
Offline tests separately withhold the host from that registry or delay the
guest's grant receiver. These are deliberately injected conditions.

## Network and timing

Each peer uses the game's Photon Realtime client and GpBinaryV18 serializer.
Joining uses the real private room-code lookup. Initial login and final
departure use clean loopback. A UDP relay on 27002 forwards opaque datagrams
to the game server on 27003, with a separate socket per client. Impairment
starts when everyone is ready and continues through acknowledgments.

| Profile | Client–server RTT | Jitter | Loss per datagram |
| --- | ---: | ---: | ---: |
| direct | 0 ms | 0 | 0 |
| lan | 2 ms | 0 | 0 |
| good | 30 ms | 0 | 0 |
| typical | 80 ms | ±15 ms | 0.5% |
| poor | 150 ms | ±30 ms | 2% |
| stress | 250 ms | ±50 ms | 5% |

Each leg independently drops packets or delays them by half the profile
RTT plus half a uniform jitter sample. Jitter can reorder datagrams.
A host–guest round trip traverses four legs. Link labels are test settings.
Each repeat increments the seed (starting at 7) and reverses the order of
variants. Seeds reproduce loss decisions for the same packet stream.
Scheduling, retransmissions and game feedback can change that stream.

Each simulated frame dispatches once and sends once, then optionally
runs the compiled pump's `LateUpdate`. The host targets a 6.5 ms frame so
a 10 ms coroutine wait spans two ticks. Guests target 30, 60 or 120 fps
with `--fps` (default 60). Cross-process timings use the same Mac's uptime.
Only `items`, `demolition` and `split` use a headless Unity player and physics.
No case runs the original prefab loader, Steam login or save system, or
connects to a remote server. See the [measurement
notes](BASELINE.md) before interpreting the results.

## Isolation

The parent stages checksum-verified inputs, compiles the stand-ins and
creates a disposable workspace under `/private/tmp`. Child processes use a
private home and temporary directory. The [client policy](client.sb)
blocks reads from user homes and restricts file writes to scratch space.
The [server policy](server.sb) allows the configured server to write its
open log. Both restrict network traffic to loopback UDP.

Every invocation checks both policies before executing test assemblies.
A shell must be able to write its allowed output while failing to read or
write a decoy home, overwrite staged input or write through a symlink.
Failure aborts the run. There is no unsandboxed fallback. The parent stops
the children and removes its temporary files on normal exit and exceptions.

## Local server

The reference Mac already has the verified arm64 executable at
`.build/foy-lan-check-20261227/local/luxon_server`. It is ignored by Git.
For a fresh build, use CMake, Ninja, Xcode command line tools and the
pinned [LuxonServer revision](https://github.com/niansa/LuxonServer/tree/4579c68317f3d9a7725912a438f8789c2b3dbdef).
The [BSD-licensed](luxon/LICENSE) [server changes](luxon/loopback.patch)
refresh published lobby properties and defer forced disconnect on leave.

```sh
root="$PWD"
mkdir -p .build
src="$(mktemp -d .build/coop-server.XXXXXXXX)"
git clone https://github.com/niansa/LuxonServer.git "$src"
cd "$src"
git checkout --detach 4579c68317f3d9a7725912a438f8789c2b3dbdef
git submodule update --init --depth 1 Luxon tracy
git apply "$root/experiments/coop/bench/luxon/loopback.patch"
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=MinSizeRel \
    -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_EXE_LINKER_FLAGS=-Wl,-dead_strip \
    -DLUXON_SERVER_ENABLE_WEBSERVER=OFF -DLUXON_SERVER_ENABLE_MULTIPROCESSING=OFF \
    -DLUXON_SERVER_ENABLE_SETTINGS_DATABASE=OFF -DLUXON_SERVER_USE_SPDLOG=OFF \
    -DLUXON_SERVER_USE_SANMAKE=OFF -DLUXON_SERVER_USE_TCMALLOC=OFF
cmake --build build --target luxon_server
server="$PWD/build/luxon_server"
digest="$(shasum -a 256 "$server" | cut -d ' ' -f 1)"
cd "$root"
/usr/bin/python3 -B experiments/coop/bench/run.py --server "$server" --server-sha256 "$digest"
```

Only provide a digest for a build you trust. It pins the selected bytes
for the run. Start the server through the runner. The server binds wildcard
sockets and relies on the sandbox to restrict traffic to this Mac.
