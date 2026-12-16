# Survival: Fountain of Youth adapter

Start at the [repository root](../../README.md#convert) with `./foy`.
The [shared crates](../../compiler/crates/) handle Unity data, shader translation
and macOS packaging. This directory owns the title's conversion decisions,
runtime helpers and tests.

| Task | Where to look |
| --- | --- |
| Validate a Windows build | [Source checks](src/source.rs) and [input inventory](checksums/windows-26728037.json) |
| Assemble a player | [Conversion order](src/convert.rs), [Unity runtime](../../compiler/crates/packager/src/runtime.rs) and [shader profile](profile.json) |
| Rebuild managed packages | [Build recipes](src/packages/), [Steamworks](packages/steam/), [TextMesh Pro](packages/text/), [Input System](packages/input/) and [post-processing](packages/postprocessing/) |
| Change startup or settings | [Native launcher and player entry](launcher/), [Rust builder](src/launcher/) and [preference format](src/options.rs) |
| Check the resulting app | [Verification](src/verify.rs), [Metal probes](compatibility/) and [GPU results](src/gpu/) |
| Upgrade and recover | [Commands](src/workflow.rs), [installation transactions](src/publish/) and [CLI tests](tests/) |
| Investigate a freeze | [Local report reader](src/hangs/) and [diagnostic notes](../../diagnostics/ERRORS.md#host-freezes) |

Use the [compiler tests](../../compiler/README.md#tests) when changing an adapter.
The [release checklist](../../RELEASE.md) covers a fresh conversion,
settings persistence, physical M1 hardware and Windows co-op.
