# Source provenance

The local HLSLcc fork starts at commit `2912079`. Review changes with
`git diff 2912079:vendor/hlslcc HEAD:compiler/vendor/hlslcc`. See the [graphics guide](GRAPHICS.md#sources-and-credits)
for the translation rules and tests.

| Source | Imported revision | Notices |
| --- | --- | --- |
| [MetalPort](https://github.com/zeriaxdev/metalport) inherited HLSLcc fixes and compute adapter | `b1c006bd5b59985a47bb9a93dc695355236e9b2b` | [License](../../compiler/notices/MetalPort-MIT.txt), [notices](../../compiler/notices/MetalPort-upstream.md), [compute helpers](../../compiler/notices/shaderconv-LICENSE.txt) |
| [Unity HLSLcc](https://github.com/Unity-Technologies/HLSLcc) | `3ea1fcd6bd0ac445bc078de0bf32f0950188577b` | [HLSLcc and bstring](../../compiler/vendor/hlslcc/license.txt) |
| [Steamworks.NET](https://github.com/rlabrecque/Steamworks.NET) [startup source](../../integrations/vendor/steamworks.net/Steam.cs) | `53d17180582752d7d8c9a757742da3a52dfc33d4` | [MIT](../../integrations/vendor/steamworks.net/LICENSE.md) |

Review the Mac startup change against the imported source with
`git diff e6a9a5d:vendor/steamworks.net HEAD:integrations/vendor/steamworks.net`.

The [translator](../../compiler/graphics/translate.cpp) calls HLSLcc directly. We retain
the structured-buffer, multisample, precision and layout fixes imported in
`0c0fa30` along with the later local changes. The upstream notice documents
the original toolkit. Its other dependencies are unnecessary here.

## Inputs obtained during conversion

The converter verifies the following inputs. The local cache keeps the
selected runtime and package dependencies. Fresh installer downloads are
temporary.

* [Unity runtime](../../compiler/crates/packager/src/runtime.rs) selects the Apple silicon player from
  2022.3.7f1, the corresponding player update, Mono libraries and Roslyn.
  Extracted components are checked against the [runtime inventory](../../compiler/runtime/2022.3.7f1-mono.json).
* The remaining [Steamworks.NET](../../integrations/packages/steam/README.md) sources use upstream 20.1.0 at
  `53d17180582752d7d8c9a757742da3a52dfc33d4` and the matching ARM64 Steam
  library slice. A fresh cache checks out only the repository's top-level
  files, including its license. The converter extracts the Unity package
  directly from the pinned commit. Existing full checkouts also work offline.
* [TextMesh Pro 3.0.6](../../integrations/packages/text/README.md), [Input System 1.6.3](../../integrations/packages/input/README.md)
  and [Post Processing 3.0.1](../../integrations/packages/postprocessing/README.md) are built from
  verified package sources with reviewed source changes. The assembled app
  includes their notices and the Steamworks.NET notice in `Contents/Resources/Notices`.
* The [compiler](../../compiler/Cargo.lock) and [converter](../../Cargo.lock) each pin
  Rust dependencies and registry checksums. The managed metadata reader `dotnetdll` 0.5.1 declares GPL-3.0+
  in its crate metadata. Review the dependency licenses before distribution.
* The [Windows inventory](checksums/windows-27436499.json) records file
  names, lengths and digests. The user supplies the original installation.
