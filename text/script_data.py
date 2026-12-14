"""Reproduce the installed Unity MonoScript manifest in generated C# source."""
from hashlib import sha256
import struct


def static_arrays(pe):
    """Roslyn stores initialized byte arrays in fields named by their SHA-256."""
    tables = pe.net.mdtables
    sizes = {row.ClassSize for row in tables.ClassLayout.rows}
    for row in tables.FieldRva.rows:
        for size in sizes:
            data = pe.get_data(row.Rva, size)
            if sha256(data).hexdigest().upper() == str(row.Field.row.Name):
                yield data
                break


def string(data, index):
    length, = struct.unpack_from(">I", data, index)
    start = index + 4
    return data[start:start + length].decode(), start + length


def emit(pe, package, sources, output):
    """Parse both tables and use the exact source order recorded by Unity."""
    prefix = f"\\Library\\PackageCache\\{package}\\Scripts\\Runtime\\"
    arrays = list(static_arrays(pe))
    files, = (b for b in arrays if prefix.encode() in b)
    types, = (b for b in arrays if b"TMPro|" in b)
    order = []
    i = j = total = 0
    while i < len(files):
        count, = struct.unpack_from(">I", files, i)
        path, i = string(files, i + 4)
        name = path.split("\\")[-1]
        if path != prefix + name or name not in sources or name in order:
            raise ValueError(f"Unmatched MonoScript source {path}")
        order.append(name)
        for _ in range(count):
            if types[j] not in (0, 1):
                raise ValueError("Unexpected MonoScript type flags")
            type_name, j = string(types, j + 1)
            if not type_name.startswith("TMPro") or "|" not in type_name:
                raise ValueError(f"Unexpected MonoScript type {type_name}")
            total += 1
    if i != len(files) or j != len(types):
        raise ValueError("Incomplete MonoScript tables")
    write_manifest(output, files, types, len(order), total)
    # AssemblyInfo and editor-only files have no player script entries.
    return order + sorted(set(sources) - set(order)), {"files": len(order), "types": total}


def write_manifest(output, files, types, count, total):
    """Write Unity's generated MonoScript metadata for a player assembly."""

    def array(data):
        return "new byte[] { " + ",".join(map(str, data)) + " }"

    # This is the contract of Unity's MonoScriptInfoGenerator. No input DLL
    # methods are copied into the rebuilt assembly.
    output.write_text(f"""using System.Runtime.CompilerServices;
[CompilerGenerated]
[System.ComponentModel.EditorBrowsable(System.ComponentModel.EditorBrowsableState.Never)]
[System.CodeDom.Compiler.GeneratedCode("Unity.MonoScriptGenerator.MonoScriptInfoGenerator", null)]
internal class UnitySourceGeneratedAssemblyMonoScriptTypes_v1
{{
    private struct MonoScriptData
    {{
        public byte[] FilePathsData, TypesData;
        public int TotalTypes, TotalFiles;
        public bool IsEditorOnly;
    }}

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static MonoScriptData Get() => new MonoScriptData {{
        FilePathsData = {array(files)},
        TypesData = {array(types)},
        TotalFiles = {count},
        TotalTypes = {total},
        IsEditorOnly = false
    }};
}}
""")
