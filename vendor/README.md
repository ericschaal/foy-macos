# Source provenance

The local shader compiler forks start at commit `2912079`. The converter
builds the translators from these sources. Review changes with
`git diff 2912079 -- vendor`. See the [graphics guide](../graphics/README.md#sources-and-credits)
for the translation rules and tests.

| Source | Imported revision | Notices |
| --- | --- | --- |
| [MetalPort](https://github.com/zeriaxdev/metalport) shader tools and tests | `b1c006bd5b59985a47bb9a93dc695355236e9b2b` | [License](metalport/LICENSE), [notices](metalport/THIRD-PARTY-NOTICES.md), [compute helpers](metalport/tools/shaderconv-LICENSE.txt) |
| [Unity HLSLcc](https://github.com/Unity-Technologies/HLSLcc) | `3ea1fcd6bd0ac445bc078de0bf32f0950188577b` | [HLSLcc and bstring](hlslcc/license.txt) |
| [Steamworks.NET](https://github.com/rlabrecque/Steamworks.NET) [startup source](steamworks.net/Steam.cs) | `53d17180582752d7d8c9a757742da3a52dfc33d4` | [MIT](steamworks.net/LICENSE.md) |

Review the Mac startup change against the imported source with
`git diff e6a9a5d -- vendor/steamworks.net`.

The retained MetalPort code consists of native translators, the Metal
entry-point reader and two readback programs. The Rust workspace handles
Unity serialization, reflection and orchestration. The upstream notice
lists the original toolkit’s dependencies. Its full tool list does not
describe this checkout's build requirements.

## Inputs obtained during conversion

The converter verifies the following inputs. The local cache keeps the
selected runtime and package dependencies. Fresh installer downloads are
temporary.

* [Unity runtime](../compiler/crates/packager/src/runtime.rs) selects the Apple silicon player from
  2022.3.7f1, the corresponding player update, Mono libraries and Roslyn.
  Extracted components are checked against the [runtime inventory](../checksums/unity-runtime.json).
* The remaining [Steamworks.NET](../compiler/titles/foy/packages/steam/README.md) sources use upstream 20.1.0 at
  `53d17180582752d7d8c9a757742da3a52dfc33d4` and the matching ARM64 Steam
  library slice. A fresh cache checks out only the repository's top-level
  files, including its license. The converter extracts the Unity package
  directly from the pinned commit. Existing full checkouts also work offline.
* [TextMesh Pro 3.0.6](../compiler/titles/foy/packages/text/README.md), [Input System 1.6.3](../compiler/titles/foy/packages/input/README.md)
  and [Post Processing 3.0.1](../compiler/titles/foy/packages/postprocessing/README.md) are built from
  verified package sources with reviewed source changes. The assembled app
  includes their notices and the Steamworks.NET notice in `Contents/Resources/Notices`.
* [Cargo.lock](../compiler/Cargo.lock) pins Rust dependencies and registry
  checksums. The managed metadata reader `dotnetdll` 0.5.1 declares GPL-3.0+
  in its crate metadata. Review the dependency licenses before distribution.
* The [Windows inventory](../checksums/windows-26728037.json) records file
  names, lengths and digests. The user supplies the original installation.
