# Checking frame order on macOS

This experiment drives a camera through a corridor built from the converted
game's construction meshes and materials. Each frame has a predetermined
position on the way out and back. The camera keeps facing forward for both
legs. Gameplay scripts, networking, controls and the saved player are
absent. A separate disposable player uses the bundle ID
`local.foy.render-pacing`. The conversion remains untouched.

Use a trusted local Mac conversion, an active desktop running macOS 14.4 or
later, Xcode command line tools, a .NET SDK, Python 3.10+ and UnityPy
(tested with 1.25.4). The large asset streams use APFS copy-on-write clones.
Keep the results in a new directory outside the app and outside Git.

```sh
python3 -m unittest discover -s experiments/renderer/pacing
python3 experiments/renderer/pacing/run.py \
    "out/Survival Fountain of Youth.app" /tmp/pacing-scaled
python3 experiments/renderer/pacing/run.py \
    "out/Survival Fountain of Youth.app" /tmp/pacing-native --native
python3 experiments/renderer/pacing/run.py \
    "out/Survival Fountain of Youth.app" /tmp/pacing-uncaptured --native --no-capture
```

The lab closes automatically. Leave its window visible until it exits. Use the
same `--size`, `--floors` and `--frames` on both runs. The defaults are
2560x1440, five floors and 1,600 frames. Use `--uniform` to replace the
original materials with one shared material while keeping the same submeshes.
Use `--no-capture` to check Unity and Metal with ScreenCaptureKit disabled.
Use `--render-only` to skip both presentation probes. All modes need a graphical session.

## Reading a run

- `frames.csv` records Unity frame and camera position, timing, draw counts
  and a self-checking frame number. The marker passes through MetalFX when
  enabled. The native run has no intermediate input marker.
- `frames.csv.window` holds timestamps and marker IDs from ScreenCaptureKit
  for just the lab window. No images or sound are saved. An ID of -1 at the
  beginning or end falls outside measurement.
- `frames.csv.window.metal` records each drawable's ID, surface, Metal presentation
  time and the previous marker on that surface. The lab observes only its own
  layer. It copies one strip on Unity's command queue when the surface becomes
  available again, before Unity can overwrite it. Reading at callback time can
  pick up a newer frame. The report joins markers to the previous drawable on
  the same surface, then sorts by presentation time. Zero means skipped.
  `content_mismatches` counts presented drawables with the wrong marker
  for their position in the sequence. A stale copy can repeat the last frame
  without going backwards. A skipped drawable contributes no visible image.
  If a surface is discarded or its marker cannot be recovered, discard the run.
- A reversal means that a later sample contains an earlier frame ID. For
  example, 232, 233, 232, 235 is a reversal. Equal frames and forward gaps
  are counted separately. Missing samples make brief reversals easy to miss.
- Exit 0 means no reversal or mismatch was observed at the sampled stages.
  Exit 1 with a JSON summary means an ordering problem was observed. Treat
  any failure without a summary as an invalid run. Check the player and
  console logs before drawing conclusions.

Compare `output_mismatches`, `presentation.reversals` and `window.reversals`.
Repeat with `--no-capture` before attributing an event to the recorder. Metal
timestamps and recovered markers describe the presented buffers. Physical
scanout remains unmeasured. Frame times include readback overhead.
This lab cannot reproduce player or camera simulation. Validate gameplay fixes
on the same route through a saved construction.

## Checking a private co-op walk

On the bundled Unity 2022.3.7f1 player, run once with
`UNITY_DISPLAYLINK_BLIT=1` in the launch environment and again with the
variable **unset**. An explicit value bypasses the entry's drawable limit.
Verify that VSync, resolution, quality and MetalFX stay the same.
See [Metal presentation](../../../runtime/native/README.md#metal-presentation).

Use an [isolated private host](../../../diagnostics/README.md#private-mac-host).
Walk through the same construction while a guest walks past the host.
Check movement received in both directions. A connected player count alone
cannot establish that both players moved. Repeat in clear weather and heavy
rain after the transition finishes. Check active rain particles and wetness
throughout each wet run. Keep blocked paths and first-launch stalls separate
from the matched walks.

The local test used a headless guest replaying a recorded walk over the
[co-op bench](../../coop/bench/)'s loopback link. The host tracked the remote
motor and the guest decoded host motion with the game's movement decoder.
The offline lab above does not connect to a room or load a save.
