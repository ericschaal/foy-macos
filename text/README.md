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

Use the project's Python environment and a .NET runtime. Run these commands
from the repository root with the original Windows data in `game/`.

```sh
python runtime.py
python text/build.py
python -m unittest -v text.test_build
```

The first command provisions the pinned Unity editor compiler and runtime
components under `.build/runtime/`. The text build checks all five compiler
files and invokes Unity's Roslyn 4.1.0 through `dotnet`. It fetches the
[Unity registry archive](https://download.packages.unity.com/com.unity.textmeshpro/-/com.unity.textmeshpro-3.0.6.tgz)
and checks its pinned SHA-256 and published SHA-1. For an offline build, retain
the verified compiler and `.build/text/com.unity.textmeshpro-3.0.6.tgz`.

The [source builder](build.py) extracts runtime C# files, package metadata and
the license into a temporary directory under `.build/text/`. It verifies
the installed assembly hash, then [regenerates Unity's script manifest](script_data.py)
from the installed file and type records. This preserves the original
compilation order and mappings for 56 source files and 118 script records.
The player build uses `ENABLE_INPUT_SYSTEM` and the Unity version conditions
listed in `build.py`. The unmodified package generates warnings about obsolete
texture APIs and unused fields.

[Verification](verify.py) requires a clean rebuild to match all 1,607 original
method bodies byte for byte. It checks type identity, assembly references,
field order, attributes, method signatures and static array data. It accepts a
different reference scope only when the installed library forwards that type.
The compiler can produce different debug data, module identifiers and ordering
of equivalent interface declarations. The resulting DLL has its own hash.

After applying the patch to the temporary sources, the verifier allows changes
to the two text generation methods and one added internal mesh helper.
[The CPU test](IndexTests.cs) compiles the patched mesh struct with a recording
implementation of `Mesh.SetTriangles`. It covers 9,873 combinations of
capacity, growth, glyphs, decorations and fallback materials. The integration
tests also check all 2,433 references to eight TextMesh Pro types in the
supplied loose assets and scenes. These checks do not start a player.

The verified outputs are `.build/text/Unity.TextMeshPro.dll`,
`.build/text/verification.json` and `.build/text/LICENSE.md`. The report
includes the hashes of the original and rebuilt assemblies, source inputs
and compiler. Keep the assembly and the original script data local.

## Upstream and notices

TextMesh Pro copyright © 2021 Unity Technologies ApS.
[Unity's package registry](https://packages.unity.com/com.unity.textmeshpro)
identifies release 3.0.6 as revision
`01e57e3b7de18af9dfe9baaa0a0ff5cc4765c899`.
The package uses the [Unity Companion License](https://unity.com/legal/licenses/unity-companion-license).
Its terms cover Unity-dependent use under a valid Unity engine license and
require accompanying copyright and license notices. The build preserves
the package license for the Mac app's notices.
