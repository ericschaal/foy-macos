"""Make the Bimini sail's mesh available to Unity's CPU cloth simulation."""
from hashlib import sha256
import struct
import UnityPy

from runtime import digest

FILE = "sharedassets5.assets"
MESH = 556
ORIGINAL = "addb0be063fd53e02b3bbd08fdf1e29f62581fc38846d4a102cdcc159f929792"
VERTICES = "a648ec24e968add4d63d73eaaa122cc3e4795300cf0a7a7b18e744b01be44cd8"


def require(ok, message):
    if not ok:
        raise ValueError(f"Sail mesh conversion: {message}")


def read_mesh(source):
    file = UnityPy.load(str(source)).file
    require(file.header.version == 22 and file.header.endian == "<", "unexpected format")
    obj = file.objects[MESH]
    require(obj.type.name == "Mesh" and obj.peek_name() == "ParusB_2", "unexpected mesh")
    return file, obj


def convert(source, stream, destination):
    """Keep the original file's object offsets. Append one CPU-readable mesh."""
    file, obj = read_mesh(source)
    original = obj.get_raw_data()
    require(sha256(original).hexdigest() == ORIGINAL, "input mesh changed")
    mesh = obj.read_typetree()
    link = mesh["m_StreamData"]
    require(not mesh["m_IsReadable"] and not mesh["m_VertexData"]["m_DataSize"]
            and stream.name == link["path"] == FILE + ".resS"
            and link["size"] == 101376 and mesh["m_VertexData"]["m_VertexCount"] == 2112,
            "unexpected vertex storage")
    require(obj.save_typetree(mesh) == original, "mesh does not round-trip")
    with stream.open("rb") as f:
        f.seek(link["offset"])
        vertices = f.read(link["size"])
    require(sha256(vertices).hexdigest() == VERTICES, "vertex data changed")
    # Setting m_IsReadable alone still lets Unity discard asynchronously
    # uploaded vertices. Inline the original bytes, as for readable meshes.
    mesh["m_IsReadable"] = True
    mesh["m_VertexData"]["m_DataSize"] = vertices
    link.update(path="", offset=0, size=0)
    body = obj.save_typetree(mesh)
    data = bytearray(source.read_bytes())
    base = file.header.data_offset
    entry = struct.pack("<qqI", MESH, obj.byte_start - base, len(original))
    require(data.count(entry, 0, base) == 1, "ambiguous object table entry")
    offset = data.index(entry, 0, base) + 8
    data.extend(bytes(-(len(data) - base) % 8))
    struct.pack_into("<qI", data, offset, len(data) - base, len(body))
    data.extend(body)
    struct.pack_into(">q", data, 24, len(data))
    with destination.open("xb") as f:
        f.write(data)
    check, result = read_mesh(destination)
    require(file.objects.keys() == check.objects.keys() and result.get_raw_data() == body,
            "mesh readback failed")
    return dict(file=FILE, mesh=MESH, inline_bytes=len(vertices), vertices_sha256=VERTICES,
                original_mesh_sha256=ORIGINAL, sha256=digest(destination))
