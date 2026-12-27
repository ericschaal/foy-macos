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

The [co-op receive patch](packages/coop/) is an optional additional assembly.
Its digest comes from the title's `[coop]` table. Request it explicitly with
`convert --coop-patch`.

| Integration | What changes |
| --- | --- |
| [TextMesh Pro](packages/text/) | Submit only the indices that belong to active text geometry. |
| [Input System](packages/input/) | Use Mac HID layouts and preserve Windows Xbox control paths. |
| [Post Processing](packages/postprocessing/) | Support optional anti-aliasing overrides and shader warmup through the native runtime. |
| [Steamworks.NET](packages/steam/) | Rebuild the managed wrapper and include the matching signed ARM64 library. |

The game and the [native runtime](../runtime/native/README.md) share the
`UnityPort` entry points, `unity-port-fixes.json`, the shader capability
tag and the warmup resource names. Changes to that interface require
rebuilding the affected packages and checking their assembly digests.
