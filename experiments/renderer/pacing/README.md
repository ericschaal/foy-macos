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
```

The lab closes automatically. Leave its window visible until it exits. Use the
same `--size`, `--floors` and `--frames` on both runs. The defaults are
2560x1440, five floors and 1,600 frames. Use `--uniform` to replace the
original materials with one shared material while keeping the same submeshes.
Use `--render-only` for Unity readback checks when window sampling is unavailable.
This mode still needs a graphical session.

## Reading a run

- `frames.csv` records Unity frame and camera position, timing, draw counts
  and a self-checking frame number. The marker passes through MetalFX when
  enabled. The native run has no intermediate input marker.
- `frames.csv.window` holds timestamps and marker IDs from ScreenCaptureKit
  for just the lab window. No images or sound are saved. An ID of -1 at the
  beginning or end falls outside measurement.
- A reversal means that a later sample contains an earlier frame ID. For
  example, 232, 233, 232, 235 is a reversal. Equal frames and forward gaps
  are counted separately. Missing samples make brief reversals easy to miss.
- Exit 0 means no reversal or mismatch was observed at the sampled stages.
  Exit 1 with a JSON summary means an ordering problem was observed. Treat
  any failure without a summary as an invalid run. Check the player and
  console logs before drawing conclusions.

Window capture and physical display can disagree. A reversed marker in the
window with correct Unity output narrows the search to presentation or capture.
Confirm with an independent presentation trace covering the same event before
attributing it to a particular component. Frame rates include readback overhead.
