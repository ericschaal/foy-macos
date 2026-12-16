# Loading, saving and returning to the menu

> These notes document the original instrumented builds. The experimental
> scripts require a full development checkout and their historical dependencies.
> They are excluded from the Rust source kit. Use the [current release checks](../RELEASE.md#repeatable-checks)
> for the playable app.

The reproducible errors in the 14 December 2026 Mac tests came from the
original game and Photon code. The scene data explains the physics and
save messages. A lifetime mismatch explains the exit messages. The frame
when a timer fires or ocean data becomes available can differ by platform.
We still need a Windows run of the same host sequence to measure that.

## Host freezes

Two separate co-op sessions on the M5 host stopped responding while the
host was walking. In both, macOS recorded a spin and then a user force-quit.
The first spin preceded the quit request by about 21 seconds and the second
by 33 seconds. The system declined to sample both hangs. The nearest CPU
resource report covered a much earlier interval, with no action taken.
No GPU reset, process crash or memory-pressure termination appeared in the
checked incident windows. This evidence does not establish a cause.

A launch between sessions rotated away the earlier gameplay log. The
remaining log ends with ownership and transform warnings and AI area
synchronization. The original `PhotonEventManager.OnEvent` code logs
and returns when a receiver is missing. This session logged 27 ownership
events and two transform events without a receiver. The final AI batch
messages are written after attempts to queue a peer update. None of those
messages establishes that the host blocked there. The application in use
at the time predated the shader warmup feature.

### Temporary job allocations

The 15 December M5 log contained 136 Unity `JobTempAlloc` warnings and
115 late frees. The freed allocations were 5–15 frames old against a
four-frame limit. The earlier log contained one late free. A private
85-second walking test with `-diag-job-temp-memory-leak-validation`
reported one late free at age six, without a usable allocation stack.
The host covered 401 metres, then exited normally. There was no guest.

One allocation can stay overdue across several frames. Subtracting these
counts cannot identify outstanding allocations. Neither a leak nor a link
to the host freezes has been established. In a developer checkout, run

```sh
python experiments/player/errors.py "$HOME/Library/Logs/Odinsoft/Survival Fountain of Youth/Player.log"
```

The `job_temp` section separates warning lines from explicit late frees
and their age range. The private host summary also records it after exit.
An interrupted diagnostic event file retains its valid prefix in the
analysis. A malformed record fails `telemetry_intact` even if a later
record says the game quit cleanly.

### Next incident

Enable [local hang reports](../launcher/README.md#local-hang-reports) on the
host before play. Preserve the newest report and the time of the incident.
Before another launch, preserve the current Unity log locally if needed.
Unity rotates that log and it can contain player identifiers and room data.
Do not post it unredacted. Compare the main thread, graphics worker and job
queues. Check for sustained CPU use versus waiting, and inspect recent
memory changes. Mono JIT addresses are specific to that launch. The
[managed index](../launcher/README.md#local-hang-reports) travels with the
sample. The CLI uses independently verified local libraries for method names.

Use a separate private world for reproduction with an authenticated peer.
Compare a stationary guest, a guest walking while the initial scene
synchronizes and the same route after synchronization. Repeat with host
and guest exchanged. A useful lead is the initial sync queue, which can
re-sort after the requesting character moves 30 metres. The code also
transfers ownership as players move. The [single-player host test](README.md#walking-a-private-host)
covered 856.7 metres without a stall. It cannot exercise those
peer-dependent paths.

### Checking the recorder

The disposable Unity player deliberately blocked its main thread for
13 seconds at the sign-in screen. With eager symbol loading, the report
registered the stall but its most frequent branch was normal Unity frame
pacing. This illustrated the risk of collecting stacks after recovery.
The recorder now lets the system collect stacks before resolving symbols.

On the repeat, the detector fired after 8.029 seconds without a heartbeat.
All 150 main-thread samples showed the planned Mono `Thread.Sleep` call.
The report included 72 threads. CPU use during that pause averaged 2.96%
of a core across the process, down from 81.83% over the preceding window.
The graphics and Metal submission threads waited for commands. All 16
foreground and 16 background job workers waited on semaphores. This is
a baseline for a deliberate main-thread sleep. A similar wait on its own
would be insufficient evidence of a graphics fault.
A separate synthetic process confirmed that the blocked function remained
in the call graph after a forced exit. Full shader preparation did not
produce a report.

On 15 December another two isolated Unity launches tested the C# lookup.
At the sign-in screen the normal exit retained 148 main-thread samples.
A forced exit about one second into sampling retained 74. All samples
in both reports showed the intentional sleep. The normal CLI resolved
`mscorlib!Thread.Sleep` from the Mac runtime. A test supplying the exact
private diagnostic assembly also identified `StartupProbe.Update`.
The forced exit left the report without its footer. Neither launch joined
a room. These deliberate pauses validate the recorder and leave the two
actual incidents unexplained.

The [standalone C# check](../launcher/README.md#developer-checks)
exercised the other case, a main thread busy in a loop. The most
frequently sampled branch contained the planned `BusyLoop` method in
180 of 182 observations. Process CPU use averaged 99.5% of one core
during that stall, compared with 3.04% during the forced-exit sleep.
The CPU measurement covers all process threads. Even a high reading
can include work unrelated to the stalled main thread.

Run `./foy hangs` to [summarize the newest local sample](../compiler/titles/foy/src/hangs/).
The command checks each native image's ARM64 identifier against the local
Unity symbol files. It reports the most frequent sampled paths separately.
An absent footer can mean that the player exited before recording the
sampler's status. In that case the measurements and any available stacks
can still help. No sample can recover a call stack from a past session
that wasn't recorded.

## Measurements

These were single-client private hosts on an M5 Pro, on build 26728037
(`Coop_1842`) at Low 720p, capped at 30 FPS. The second row had both Metal
API and shader validation enabled for 30 seconds of control. Neither layer
reported a fault. Other rows had 12 seconds of control. The last two used
a new diagnostic profile and the original Windows post-processing package.

| Run | Loading | Control | Saving | Leaving | Game process |
| --- | ---: | ---: | ---: | ---: | --- |
| Reload with optional AA support | 11 | 0 | – | 9 | Normal exit |
| Reload with Metal validation | 10 | 0 | – | 9 | Normal exit |
| New world and quicksave | 14 | 0 | 5 | 9 | Normal exit |
| Restore that quicksave | 11 | 0 | – | 9 | Normal exit |

All four passed the individual host checks, including movement, private
room, save or restore and shutdown. **All four failed the strict error
check.** The observer keeps the original Unity severity. It never dismisses
an error just because the category is familiar. An independent session in
the playable app also logged the load and exit categories.

All 87 errors resolved to callers in the pinned Windows `Assembly-CSharp`,
`PhotonClient` or `Photon.Realtime` assemblies. Those assemblies and
`Crest` were byte-identical across the local original, the test copies and
the playable Mac app. The observer invoked the regular quicksave menu
action, which appears as an outer caller for the five save messages. The
loading and exit stacks did not include the observer as a caller. Matching
bytes establish the source of a message. They cannot establish identical
platform timing.

## What triggered each message

* **Joining a missing room, twice.** The host first tries to rejoin by
  name. Photon and the game's callback logged the same
  [32758 response](https://doc.photonengine.com/realtime/v5/troubleshooting/analyzing-disconnects)
  on the same frame. The host then created a private room and became
  master. A failed join without that recovery would be a different result.
* **Early manager access, zero to four times here.** `TimeSyncer.Update`
  called `SendSync` on its three-second timer before `GameManagerAdapter`
  was initialized. A longer introduction allowed more ticks.
* **One placement and one level query.** `PlayerController.OnEnable`
  tried a ground raycast before the island level was present. A
  [Windows D3D11 report](https://steamcommunity.com/app/1967630/discussions/2/586182995821602844/)
  also contains the placement message. Later the HUD requested the level
  inside `GameSceneManager.Init`. The reference already existed, but its
  initialized flag was still false. The host subsequently spawned and moved.
* **Three physics errors.** The byte-identical Island of Hope scene has
  1,273 `RigidbodyFxFollower` components. Two affected objects have no
  rigidbody and one has interpolation disabled. The original `Awake`
  removes the two visual followers and enables interpolation on the third.
* **Three or four ocean errors.** The first calls from `Ocean.Update`
  had fewer than two asynchronous displacement results. Crest needs both
  to compute velocity. On the very next frame after the last error, the
  observer saw both results and a complete 512-point batch. Across four
  short observation windows, 19,968 points passed broad height, normal
  length and velocity checks. These checks detect missing or implausible
  data, not numerical parity. A [2023 game report](https://steamcommunity.com/app/1967630/eventcomments/6960929220472914681/)
  contains the same message. Investigate any recurrence during control.
* **Five empty child names on save.** The original serializer reports a
  missing name and still stores the child. A null name selects restoration
  by index. Each affected parent had just one child. Both before exit and
  after a new process loaded the save, all five child identities matched
  the saved entries and all 15 packet types matched registered components.
  Individual packet values were not compared.
* **Nine missing player controllers on exit.** The in-world controller
  was alive before opening the exit menu. During return to the title,
  network cleanup destroyed the player before the island unloaded. The
  ocean stayed active. Every frame, `InfiniteTankBehaviour.OnUpdate`
  asked `GlobalResourcesProvider` for the controller. The managed reference
  was still present, but the Unity object had been destroyed. This continued
  for nine frames in each run, stopped on island unload and preceded the
  quit request. It concerns the in-world player, not a physical gamepad.

## Reproduce locally

Follow the [private host safety checks](README.md#private-mac-host).
Use the converter's Python environment. Each invocation prints its run
directory. Resolve traces while the corresponding test app is still present.

```sh
python assemble.py --diagnostic --fresh-profile --memory game
python -m experiments.player.host --low-memory --trace-errors --seconds 360
# Check the private host, save, completion and game return code in summary.json.
python -m experiments.player.error_trace .build/logs/host-EXAMPLE --playable "out/Survival Fountain of Youth.app"
python -m experiments.player.host --low-memory --trace-errors --reload --seconds 270
python -m experiments.player.error_trace .build/logs/reload-EXAMPLE --playable "out/Survival Fountain of Youth.app"
```

The optional observer records the first 64 error call chains as allowlisted
module names and method row numbers, with a limit of 24 methods per chain.
It reads the existing scene, query results and saved child identities.
The offline report resolves method names only from hash-verified code.
`all_resolved` describes trace coverage. `strict_host_passed` preserves
the separate host verdict. A missing or changed assembly, unknown error
or incomplete trace requires review.

For comparison on an unmodified Windows installation, use the same build,
private room, scene, settings and menu sequence. Run this standard-library
script locally on the [Unity player log](https://docs.unity3d.com/2022.3/Documentation/Manual/LogFiles.html)
before relaunching the game.

```powershell
py -3 experiments/player/errors.py "$env:USERPROFILE\AppData\LocalLow\Odinsoft\Survival Fountain of Youth\Player.log"
```

It prints fixed category counts and version hints. A text match alone
does not identify the severity, phase or exact caller. Keep the original
logs, game files, screenshots, account data, save data and room codes private.
