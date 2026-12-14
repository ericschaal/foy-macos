"""Determine Unity mesh access from serialized consumers, across scene and asset files.

The graph uses Unity PPtrs. An ID is meaningful only within its target file.
No object names, scene indices, path IDs, or game-specific hashes participate in
selection. One mesh may serve several consumers with different requirements.
"""
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from enum import IntEnum
from functools import lru_cache
import gc
from hashlib import sha256
import math
from pathlib import Path
import struct

import UnityPy


class Access(IntEnum):
    DRAW = 0
    RETAIN = 1  # native simulation or physics, no public Mesh API access
    READ = 2    # scripted Mesh reads require isReadable


Ref = tuple[str, int]
DEFAULT_COOKING = 2 | 4 | 8 | 16  # Unity 2022 MeshColliderCookingOptions
MESH_RENDER_MODE = 4
MESH_SHAPES = {6: "m_Mesh", 13: "m_MeshRenderer", 14: "m_SkinnedMeshRenderer"}
# Ignore quaternion/scale roundoff. This is a geometric tolerance, not a
# claim about the private tolerance used in any particular PhysX build.
SHEAR_EPSILON = 1e-5


@dataclass(frozen=True)
class Mesh:
    sha256: str
    readable: bool
    vertices_kept: bool
    indices_kept: bool
    vertex_count: int
    streamed: int
    compressed: bool

    @classmethod
    def from_object(cls, obj):
        t = obj.read_typetree()
        count = (t["m_VertexData"]["m_VertexCount"] or
                 t["m_CompressedMesh"]["m_Vertices"]["m_NumItems"] // 3)
        return cls(sha256(obj.get_raw_data()).hexdigest(), t["m_IsReadable"],
                   t["m_KeepVertices"], t["m_KeepIndices"],
                   count, t["m_StreamData"]["size"], bool(t["m_MeshCompression"]))

    def satisfies(self, need):
        if need == Access.DRAW:
            return True
        if self.streamed:
            return False
        return self.readable or (need == Access.RETAIN and self.vertices_kept and self.indices_kept)


@dataclass
class Usage:
    access: Access = Access.DRAW
    roles: Counter = field(default_factory=Counter)
    reasons: set = field(default_factory=set)

    def add(self, role, access):
        self.roles[role] += 1
        self.access = max(self.access, access)
        if access > Access.DRAW:
            self.reasons.add(role)


@dataclass
class Graph:
    files: list[str]
    meshes: dict[Ref, Mesh] = field(default_factory=dict)
    uses: dict[Ref, Usage] = field(default_factory=lambda: defaultdict(Usage))
    components: Counter = field(default_factory=Counter)
    nulls: Counter = field(default_factory=Counter)
    review: Counter = field(default_factory=Counter)
    schemas: dict = field(default_factory=dict)
    managed: dict = field(default_factory=dict)

    def record(self, ref, role, access=Access.DRAW):
        if ref is None:
            self.nulls[role] += 1
        else:
            self.uses[ref].add(role, access)

    def validate(self):
        missing = self.uses.keys() - self.meshes.keys()
        if missing:
            raise ValueError(f"{len(missing)} unresolved mesh references, e.g. {min(missing)}")

    def changes(self):
        self.validate()
        edits = defaultdict(dict)
        for key, use in sorted(self.uses.items()):
            mesh = self.meshes[key]
            if not mesh.satisfies(use.access):
                name, pid = key
                edits[name][pid] = mesh, use
        return dict(edits)

    def report(self):
        edits = self.changes()
        uses = Counter()
        unique = Counter()
        access = Counter()
        rows = []
        for key, usage in sorted(self.uses.items()):
            uses.update(usage.roles)
            unique.update(usage.roles.keys())
            access[usage.access.name] += 1
            if usage.access > Access.DRAW:
                name, pid = key
                mesh = self.meshes[key]
                rows.append(dict(file=name, path_id=pid, access=usage.access.name,
                                 reasons=sorted(usage.reasons), uses=usage.roles,
                                 vertices=mesh.vertex_count, readable=mesh.readable,
                                 streamed=mesh.streamed, compressed=mesh.compressed,
                                 change=pid in edits.get(name, {})))
        return dict(files=self.files, components=self.components, schemas=self.schemas,
                    meshes=len(self.meshes), streamed=sum(bool(m.streamed) for m in self.meshes.values()),
                    streamed_bytes=sum(m.streamed for m in self.meshes.values()),
                    unclassified_meshes=len(self.meshes.keys() - self.uses.keys()),
                    no_known_consumer=[dict(file=f, path_id=p, readable=self.meshes[f, p].readable,
                                            streamed=self.meshes[f, p].streamed)
                                       for f, p in sorted(self.meshes.keys() - self.uses.keys())],
                    references=uses, unique_per_role=unique, access=access,
                    null_slots=self.nulls, review=self.review, managed=self.managed,
                    decisions=rows, changed=sum(map(len, edits.values())),
                    inline_bytes=sum(m.streamed for group in edits.values() for m, _ in group.values()))


def serialized_files(data):
    """Find loose player files by serialized header, including the built-in resources."""
    for path in sorted(data.rglob("*")):
        rel = path.relative_to(data)
        if rel.parts[0] in {"Plugins", "Managed"} or not path.is_file():
            continue
        if path.suffix in {".resS", ".resource"} or path.name.startswith("."):
            continue
        with path.open("rb") as f:
            header = f.read(48)
        if header.startswith((b"UnityFS", b"UnityWeb", b"UnityRaw")):
            raise ValueError(f"Bundle needs a separate mesh inventory: {rel}")
        if header[8:12] == b"\x00\x00\x00\x16":
            if len(header) != 48 or struct.unpack_from(">Q", header, 24)[0] != path.stat().st_size:
                raise ValueError(f"Invalid Unity file size: {rel}")
            yield rel.as_posix()
        elif path.suffix == ".assets" or path.name.removeprefix("level").isdigit():
            raise ValueError(f"Expected Unity serialized format 22: {rel}")


def resolve(files, pptr):
    pid = pptr["m_PathID"]
    if not pid:
        return None
    fid = pptr["m_FileID"]
    if fid not in files:
        raise ValueError(f"Invalid external file index {fid} in {files[0]}")
    return files[fid], pid


def mesh_fields(node):
    """Read the actual type tree so newly encountered native consumers are visible."""
    if node.m_Type == "PPtr<Mesh>":
        yield ()
    for child in node.m_Children:
        for tail in mesh_fields(child):
            yield (child.m_Name,) + tail


def pointers(tree, path):
    if not path:
        yield tree
    elif path[:2] == ("Array", "data"):
        for element in tree:
            yield from pointers(element, path[2:])
    else:
        yield from pointers(tree[path[0]], path[1:])


def dot(u, v):
    return u[0]*v[0] + u[1]*v[1] + u[2]*v[2]


def basis(rotation, scale):
    """Columns of the local rotation and scale transform."""
    x, y, z, w = (rotation[c] for c in "xyzw")
    k = 2 / (x*x + y*y + z*z + w*w)
    columns = ((1-k*(y*y+z*z), k*(x*y+w*z), k*(x*z-w*y)),
               (k*(x*y-w*z), 1-k*(x*x+z*z), k*(y*z+w*x)),
               (k*(x*z+w*y), k*(y*z-w*x), 1-k*(x*x+y*y)))
    return tuple(tuple(value * s for value in col) for col, s in zip(columns, scale))


def compose(parent, local):
    return tuple(tuple(dot(row, col) for row in zip(*parent)) for col in local)


def shear(columns):
    norms = [math.sqrt(dot(c, c)) for c in columns]
    if min(norms) < 1e-12:
        return None
    return max(abs(dot(columns[i], columns[j])) / (norms[i]*norms[j])
               for i, j in ((0, 1), (0, 2), (1, 2)))


def collider_requirements(t, reflected, skew):
    if t["m_CookingOptions"] != DEFAULT_COOKING:
        yield "MeshCollider.custom_cooking"
    if t["m_Convex"] and reflected:
        yield "MeshCollider.mirrored_convex"
    if skew is not None and skew > SHEAR_EPSILON:
        yield "MeshCollider.shear"


def direct_access(kind, t, path):
    if kind == "ParticleSystem":
        shape = t["ShapeModule"]
        if shape["enabled"] and shape["type"] == 6 and path == ("ShapeModule", "m_Mesh"):
            return "ParticleSystem.mesh_shape", Access.RETAIN
    if kind == "ParticleSystemRenderer" and t["m_RenderMode"] == MESH_RENDER_MODE:
        if not t["m_EnableGPUInstancing"]:
            return "ParticleSystemRenderer.cpu_mesh", Access.RETAIN
        return "ParticleSystemRenderer.instanced_mesh", Access.DRAW
    return ".".join((kind, *path)), Access.DRAW


def scan_file(graph, data, name, names, deferred):
    file = UnityPy.load(str(data / name)).file
    if file.header.version != 22 or not file.unity_version.startswith("2022.3."):
        raise ValueError(f"Unsupported Unity player format in {name}")
    objects = file.objects
    files = {0: name}
    for i, ref in enumerate(file.externals, 1):
        files[i] = names.get(ref.name.casefold(), ref.path)

    def local(pointer):
        if pointer["m_FileID"] or pointer["m_PathID"] not in objects:
            raise ValueError(f"Broken component hierarchy in {name}: {pointer}")
        return objects[pointer["m_PathID"]]

    def sibling(owner, types):
        go = local(owner)
        if go.type.name != "GameObject":
            raise ValueError("Invalid component owner")
        for row in go.read_typetree()["m_Component"]:
            if not row["component"]["m_PathID"]:
                continue
            component = local(row["component"])
            if component.type.name in types:
                return component
        return None

    @lru_cache(maxsize=None)
    def world(pid):
        transform = objects[pid]
        if transform.type.name not in {"Transform", "RectTransform"}:
            raise ValueError("Expected transform")
        t = transform.read_typetree()
        scale = tuple(t["m_LocalScale"][c] for c in "xyz")
        reflected = math.prod(scale) < 0
        columns = basis(t["m_LocalRotation"], scale)
        if t["m_Father"]["m_PathID"]:
            parent, flip = world(local(t["m_Father"]).path_id)
            columns = compose(parent, columns)
            reflected ^= flip
        return columns, reflected

    def renderer_mesh(obj):
        if obj.type.name == "MeshRenderer":
            obj = sibling(obj.read_typetree()["m_GameObject"], {"MeshFilter"})
        if obj is None:
            return None
        if obj.type.name not in {"MeshFilter", "SkinnedMeshRenderer"}:
            raise ValueError(f"Unexpected mesh provider {obj.type.name}")
        return resolve(files, obj.read_typetree()["m_Mesh"])

    def indirect(ref, role):
        if ref is not None and ref[0] != name:
            deferred[ref[0]].append((ref[1], role))
        else:
            graph.record(renderer_mesh(objects[ref[1]]) if ref else None, role, Access.RETAIN)

    for pid, role in deferred.pop(name, []):
        indirect((name, pid), role)
    if name in graph.files:
        return
    graph.files.append(name)
    known = {"MeshFilter", "MeshRenderer", "SkinnedMeshRenderer", "MeshCollider",
             "ParticleSystem", "ParticleSystemRenderer"}
    for obj in objects.values():
        kind = obj.type.name
        if kind == "Mesh":
            graph.meshes[name, obj.path_id] = Mesh.from_object(obj)
            continue
        if kind == "MonoBehaviour":
            continue  # Script serialization is determined by the managed assemblies.
        if kind not in graph.schemas:
            graph.schemas[kind] = list(mesh_fields(obj._get_typetree_node()))
        paths = graph.schemas[kind]
        if not paths and kind != "Cloth":
            continue
        graph.components[kind] += 1
        t = obj.read_typetree()
        for path in paths:
            role, access = direct_access(kind, t, path)
            for ptr in pointers(t, path):
                ref = resolve(files, ptr)
                graph.record(ref, role, access)
                if ref and kind not in known:
                    graph.review[role] += 1
        if kind == "Cloth":
            renderer = sibling(t["m_GameObject"], {"SkinnedMeshRenderer"})
            indirect((name, renderer.path_id) if renderer else None, "Cloth.simulation")
        elif kind == "ParticleSystem":
            shape = t["ShapeModule"]
            if shape["enabled"] and shape["type"] in (13, 14):
                field_name = MESH_SHAPES[shape["type"]]
                indirect(resolve(files, shape[field_name]), "ParticleSystem." + field_name)
        elif kind == "MeshCollider":
            ref = resolve(files, t["m_Mesh"])
            if ref:
                tr = sibling(t["m_GameObject"], {"Transform", "RectTransform"})
                if tr is None:
                    raise ValueError(f"Missing collider transform in {name}")
                columns, reflected = world(tr.path_id)
                skew = shear(columns)
                if skew is None:
                    graph.review["MeshCollider.degenerate_scale"] += 1
                for role in collider_requirements(t, reflected, skew):
                    graph.record(ref, role, Access.RETAIN)
    world.cache_clear()


def analyze(data: Path, *, native_only=False):
    paths = list(serialized_files(data))
    names = {Path(path).name.casefold(): path for path in paths}
    if not names or len(names) != len(paths):
        raise ValueError("Missing or ambiguous Unity player files")
    graph = Graph([])
    deferred = defaultdict(list)
    for name in paths:
        scan_file(graph, data, name, names, deferred)
        gc.collect()
    for name in sorted(deferred):
        if name not in paths:
            raise ValueError(f"Missing external mesh provider {name}")
        scan_file(graph, data, name, names, deferred)
        gc.collect()
    if not native_only:
        from . import managed_mesh
        reads, graph.managed = managed_mesh.analyze(data)
        for ref, reasons in reads.items():
            for reason in reasons:
                graph.record(ref, reason, Access.READ)
    graph.schemas = {k: v for k, v in graph.schemas.items() if v}
    graph.validate()
    return graph
