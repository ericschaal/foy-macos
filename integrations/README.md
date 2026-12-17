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

| Integration | What changes |
| --- | --- |
| [TextMesh Pro](packages/text/) | Submit only the indices that belong to active text geometry. |
| [Input System](packages/input/) | Use Mac HID layouts and preserve Windows Xbox control paths. |
| [Post Processing](packages/postprocessing/) | Support optional anti-aliasing overrides and shader warmup through the native runtime. |
| [Steamworks.NET](packages/steam/) | Rebuild the managed wrapper and include the matching signed ARM64 library. |

The `FOY` symbol names, settings filename and warmup resource keys in the
managed code are part of the existing runtime interface. Changing them would
also require updating the native entry, shader tags and assembly checksums.
