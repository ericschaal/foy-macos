# TextMesh Pro on Metal

The supplied Windows player uses **TextMesh Pro 3.0.6**. Its managed assembly
reports version 0.0.0.0, but Unity's generated script paths identify the package
release. This build recompiles the matching public runtime sources and changes
which triangle indices the text component submits to Unity.

## Why the index range matters

TextMesh Pro reserves extra space for growth. It initializes spare glyphs with
zero positions and texture coordinates and includes them in its triangle
array. The original signed distance field vertex program divides by a scale
derived from the second UV channel. Spare glyphs can therefore produce infinite
values before rasterization discards their zero-area triangles.

An offscreen draw with the packaged vertex shader reproduced the
`TEXCOORD1` Metal validation error by adding a spare quad. The visible quad
had the same result in both draws. [Apple documents non-finite vertex
interpolants as undefined behavior](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage).
The original [Direct3D arithmetic](https://learn.microsoft.com/en-us/windows/win32/direct3d11/floating-point-rules)
permits infinite results for division by zero.

[The patch](active-quads.patch) records the first decoration vertex and the
final write position in both the world-space and Canvas text generators.
[The mesh helper](ActiveQuadIndices.cs) submits the glyph indices and each
material's actual decoration range. It preserves highlights, strikethroughs
and underlines on primary and fallback materials. A gap between glyphs and
decorations requires a compact index list. The normal contiguous case reuses
the capacity array. The arrays can grow again on subsequent text updates.
The shader calculations and runtime callbacks stay unchanged.

## Reproduce the build

```sh
./foy convert "/path/to/Windows install"
./foy verify "/path/to/Windows install" --offline
```

The [Rust package builder](../compiler/titles/foy/src/packages/unity.rs)
checks the original DLL and the SHA-256 of the
[3.0.6 archive](https://download.packages.unity.com/com.unity.textmeshpro/-/com.unity.textmeshpro-3.0.6.tgz).
It reconstructs [Unity's script manifest](../compiler/titles/foy/src/packages/scripts.rs)
from the installed assembly. This preserves the compilation order and
mappings for 56 source files and 118 script records. The builder applies
the source patch and uses Unity's pinned Roslyn through `dotnet`.
The resulting assembly must match the reviewed Mac build byte for byte.

[The CPU test](IndexTests.cs) compiles the patched mesh struct with a
recording implementation of `Mesh.SetTriangles`. It covers 9,873 combinations
of capacity, growth, glyphs, decorations and fallback materials. The
game and Steam stay closed during these checks.

The Mac DLL goes into `Contents/Resources/Data/Managed/`, with its license
in `Contents/Resources/Notices/`. The installation's `manifest.json`
contains the Windows and Mac hashes under `text`. Temporary source and
test files disappear when the build finishes.

## Upstream and notices

TextMesh Pro copyright © 2021 Unity Technologies ApS.
[Unity's package registry](https://packages.unity.com/com.unity.textmeshpro)
identifies release 3.0.6 as revision
`01e57e3b7de18af9dfe9baaa0a0ff5cc4765c899`.
The package uses the [Unity Companion License](https://unity.com/legal/licenses/unity-companion-license).
Its terms cover Unity-dependent use under a valid Unity engine license and
require accompanying copyright and license notices. The build preserves
the package license for the Mac app's notices.
