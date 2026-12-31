# Managed package integrations

Select the matching entries in the title profile. With no packages selected,
the builder skips downloads, compilation, fixtures and staging.

```toml
[packages]
textmeshpro = "3.0.6"
input_system = "1.6.3"
postprocessing = "3.0.1"
steamworks = "20.1.0"
```

Each recipe pins a specific build of a package. A matching version number
alone cannot prove that a DLL uses the same compiler symbols and script
tables. The [builder](src/lib.rs) checks the selected versions before doing
work. The [Unity recipes](src/unity.rs) verify the Windows DLL, source archive
and rebuilt assembly against their recorded digests. The [Steam recipe](src/steam.rs)
checks SDK and wrapper compatibility against the original Windows player.
Different inputs need a separate recipe review.

Fountain of Youth also loads [automatic lights](../titles/foy/README.md#automatic-lights)
and the [co-op patch](packages/coop/) as separate assemblies. Under
`[patches]`, set `auto_lights = false` or `coop = false` to omit either.
The [builder](src/foy.rs) checks each DLL and adds its startup callback.

| Integration | What changes |
| --- | --- |
| [TextMesh Pro](packages/text/) | Submit only the indices that belong to active text geometry. |
| [Input System](packages/input/) | Use Mac HID layouts and preserve Windows Xbox control paths. |
| [Post Processing](packages/postprocessing/) | Add the signed MetalFX Spatial plug-in and optional shader warmup. |
| [Steamworks.NET](packages/steam/) | Rebuild the managed wrapper and include the matching signed ARM64 library. |

The game and the [native runtime](../runtime/native/README.md) share the
`UnityPort` entry points, `unity-port-fixes.json` and the warmup resource
names. Changes to that interface require rebuilding the affected packages
and checking their assembly digests.
