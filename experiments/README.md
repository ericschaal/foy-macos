# Prototype research

These files document the work that led to the [Rust converter](../compiler/README.md).
They stay out of the release archive and the default app. Build and verify
the current player with the [release checklist](../RELEASE.md#repeatable-checks).

The [guest kit exporter](coop/) packages the receive patch for a second
Mac after a default `./foy convert` build.
The [co-op testbench](coop/bench/) runs the game's managed code against
synthetic scenes and a local UDP relay. See the [baseline](coop/bench/BASELINE.md)
before changing the patch.

| Area | Contents |
| --- | --- |
| [Player](player/) | C# observers for private co-op, save and reload, shadow transitions, controls and timing |
| [Renderer](renderer/) | C# island viewer components and the native HDR readback experiment |
| [Frame pacing](renderer/pacing/) | Offline construction walk with Unity and macOS window frame-order checks |
| [Launcher](launcher/) | A small Mono host and C# workload used to validate managed hang reports |
| [Research](research/) | Initial [Windows inventory](research/build-inventory.json), [porting study](research/PORTING.md), [framework survey](research/FRAMEWORKS.md), [shader comparisons](research/SHADERS.md), [GPU measurements](research/GPU-PROFILE.md) and [upstream review](research/METALPORT-UPSTREAM.md) |

## Reproducing historical work

The other prototype sources are references. The automated test player and
island viewer depended on the old assembly process. Git revision `fec3113`
holds the matching runners and instructions. Inspect them without changing
the working tree.

```sh
git show fec3113:diagnostics/README.md
git show fec3113:diagnostics/VIEWER.md
git ls-tree -r --name-only fec3113 -- experiments
```

The current [private host checks](../diagnostics/README.md#private-mac-host)
use the normal menus. Keep test profiles separate and keep all game files,
traces, logs and account details local.
