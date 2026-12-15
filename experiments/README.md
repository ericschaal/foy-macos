# Developer experiments

These tools stay in the Git checkout. The release archive excludes this
directory. Start with a normal conversion and use the repository root
as your working directory.

| Area | Purpose | Where to start |
| --- | --- | --- |
| `player/` | Instrument a separate app under `.build/test` with a dedicated save root | [Private player and co-op tests](../diagnostics/README.md) |
| `player/metal_profile.py` | Read a local Xcode trace, rank pipelines and inspect shader counters | [GPU profiling](research/GPU-PROFILE.md) |
| `renderer/` | Exercise isolated scenes, water and warmup in `.build/renderlab` | [Island viewer](../diagnostics/VIEWER.md) |
| `research/` | Inspect historical approaches and reproduce early probes | [Porting notes](research/PORTING.md), [framework survey](research/FRAMEWORKS.md), [shader experiments](research/SHADERS.md) |

Use the [developer checks](../RELEASE.md#developer-checks) before launching
a lab. Private host tests use real Steam and Photon services. The viewer
has no login or networking. Keep traces, recordings, logs, test saves and
generated shader code local.
