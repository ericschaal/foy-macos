"""Audit mesh consumers and serialize only required changes in a private build."""
import argparse
from hashlib import sha256
import json
from pathlib import Path

import UnityPy

from .mesh_access import Access, Mesh, analyze


def stream_bytes(data, relative, link):
    """This backend supports loose .resS files relative to the owning serialized file."""
    location = Path(link["path"])
    folder = (data / relative).resolve().parent
    stream = (folder / location).resolve()
    if (location.name != link["path"] or "\\" in link["path"] or location.suffix != ".resS"
            or stream.parent != folder or not stream.is_relative_to(data.resolve())):
        raise ValueError(f"Unsupported mesh resource path in {relative}")
    offset, size = link["offset"], link["size"]
    if offset < 0 or size <= 0 or offset + size > stream.stat().st_size:
        raise ValueError(f"Invalid mesh byte range in {relative}")
    with stream.open("rb") as f:
        f.seek(offset)
        content = f.read(size)
    if len(content) != size:
        raise ValueError(f"Short vertex read in {relative}")
    return content


def prepare(tree, access, read_stream):
    """Apply the strongest required access once. Never expose a native-only read to scripts."""
    if access == Access.DRAW:
        return {}
    vertices = tree["m_VertexData"]
    link = tree["m_StreamData"]
    result = {}
    if link["size"]:
        if vertices["m_DataSize"] or tree["m_MeshCompression"] or not vertices["m_VertexCount"]:
            raise ValueError("Ambiguous streamed mesh storage")
        payload = read_stream(link)
        if len(payload) != link["size"]:
            raise ValueError("Unexpected vertex payload size")
        vertices["m_DataSize"] = payload
        link.update(path="", offset=0, size=0)
        result.update(inline_bytes=len(payload), vertices_sha256=sha256(payload).hexdigest())
    elif link["path"] or link["offset"]:
        raise ValueError("Empty mesh stream with a nonempty resource reference")
    if not vertices["m_DataSize"] and not tree["m_CompressedMesh"]["m_Vertices"]["m_NumItems"]:
        raise ValueError("A CPU mesh consumer has no vertex data")
    if access == Access.READ:
        tree["m_IsReadable"] = True
    elif not tree["m_IsReadable"]:
        tree["m_KeepVertices"] = tree["m_KeepIndices"] = True
    return result


def convert(source, data, relative, destination, edits):
    """Use a full Unity serializer. The original, streams and shader overlays are read-only."""
    if not edits:
        raise ValueError("Expected at least one mesh requiring conversion")
    if destination.exists() or destination.is_symlink():
        raise FileExistsError(destination)
    original = UnityPy.load(str(source)).file
    updates = {}
    records = []
    for pid, (expected, usage) in sorted(edits.items()):
        obj = original.objects[pid]
        if obj.type.name != "Mesh" or Mesh.from_object(obj) != expected:
            raise ValueError(f"Stale mesh analysis for {relative}:{pid}")
        if expected.satisfies(usage.access):
            raise ValueError(f"Unnecessary mesh change in {relative}:{pid}")
        tree = obj.read_typetree()
        if obj.save_typetree(tree) != obj.get_raw_data():
            raise ValueError(f"Lossy Unity mesh round trip in {relative}:{pid}")
        info = prepare(tree, usage.access, lambda link: stream_bytes(data, relative, link))
        updates[pid] = obj.save_typetree(tree)
        records.append(dict(path_id=pid, reasons=sorted(usage.reasons), access=usage.access.name,
                            source_sha256=expected.sha256, sha256=sha256(updates[pid]).hexdigest(), **info))
    with destination.open("xb") as f:
        f.write(original.save())
    result = UnityPy.load(str(destination)).file
    if (original.objects.keys() != result.objects.keys()
            or [e.path for e in original.externals] != [e.path for e in result.externals]):
        raise ValueError(f"Changed Unity object table or dependencies in {relative}")
    for pid, obj in original.objects.items():
        other = result.objects[pid]
        expected = updates[pid] if pid in updates else obj.get_raw_data()
        if obj.type != other.type or expected != other.get_raw_data():
            raise ValueError(f"Unexpected serialized object change in {relative}:{pid}")
        if pid in edits and not Mesh.from_object(other).satisfies(edits[pid][1].access):
            raise ValueError(f"Mesh access requirement unmet in {relative}:{pid}")
    return records


def main():
    from paths import DATA_NAME, get_game
    parser = argparse.ArgumentParser(description=__doc__)
    root = Path(__file__).resolve().parents[1]
    parser.add_argument("--data", type=Path, default=get_game() / DATA_NAME)
    parser.add_argument("--native-only", action="store_true", help="Exclude managed assembly analysis")
    parser.add_argument("--json", type=Path, help="Record a full audit under .build")
    args = parser.parse_args()
    report = analyze(args.data, native_only=args.native_only).report()
    if args.json:
        path = args.json.resolve()
        if path.suffix != ".json" or not path.is_relative_to((root / ".build").resolve()):
            parser.error("Choose a JSON file inside .build")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
    print(f"{len(report['files'])} files, {report['meshes']} meshes, "
          f"{report['streamed']} streamed ({report['streamed_bytes']:,} bytes)")
    for role, count in sorted(report["unique_per_role"].items()):
        print(f"  {role}  {count:,} distinct meshes")
    print(f"{report['changed']} need conversion, {report['inline_bytes']:,} bytes to inline")
    print(f"{report['unclassified_meshes']} have no known consumer. No files converted.")


if __name__ == "__main__":
    main()
