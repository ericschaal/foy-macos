"""Build a scene-ranked Metal warmup plan from the assembled Unity player.

A reference is one MeshRenderer material slot, not a measured draw. Each
successful material/layout can supply several passes, but the same reference
counts at most once towards any one row. No game code or GPU work runs here.
"""
from collections import Counter, defaultdict
from dataclasses import dataclass
import gc
from hashlib import sha256
from pathlib import Path

import UnityPy

from .cache_guard import temporary_output


# UnityEngine.Rendering.PassType in the built-in forward renderer.
PASSES = {"": 0, "ALWAYS": 0, "FORWARDBASE": 4, "FORWARDADD": 5, "SHADOWCASTER": 8}
LIGHTS = {0: "SPOT", 2: "POINT"}
STOCK = "Library/unity default resources"
MAX_ROWS, MAX_LINE, MAX_BYTES = 8192, 1024, 1024 * 1024


def _ref(file, ref):
    if not ref["m_PathID"]:
        return None
    index = ref["m_FileID"]
    if not 0 <= index <= len(file.externals):
        raise ValueError("Invalid warmup asset reference")
    return (file.externals[index-1].path if index else file.name, ref["m_PathID"])


def _compressed_layout(mesh):
    """Reconstruct only the single-stream static layout from Unity 2022.3.7f1.

    CompressedMesh::Decompress starts from VertexAttributeFormats::kDefault.
    Each UV nibble uses bit 2 for presence and bits 0–1 for dimension minus
    one. Mesh::ResizeVertices can split skinned or blend-shape streams.
    Restrict inference to XYZ, normal, tangent and one or two float2 UVs.
    """
    packed = mesh.get("m_CompressedMesh")
    vertex = mesh["m_VertexData"]
    if (not packed or mesh["m_MeshCompression"] not in (1, 2, 3)
            or vertex["m_VertexCount"] or vertex["m_DataSize"] or mesh["m_IndexBuffer"]
            or len(vertex["m_Channels"]) != 14 or any(any(c.values()) for c in vertex["m_Channels"])
            or any(mesh["m_StreamData"].values()) or any(mesh["m_Shapes"].values())
            or mesh["m_BindPose"] or mesh["m_BoneNameHashes"] or mesh["m_RootBoneNameHash"] or mesh["m_BonesAABB"]
            or mesh["m_VariableBoneCountWeights"]["m_Data"]):
        return None

    uv = {0x5: 1, 0x55: 2}.get(packed["m_UVInfo"])
    count = packed["m_Vertices"]["m_NumItems"] // 3
    indices = packed["m_Triangles"]["m_NumItems"]
    if (not uv or count <= 0 or indices <= 0 or indices % 3
            or sum(s["indexCount"] for s in mesh["m_SubMeshes"]) != indices):
        return None
    expected = dict(m_Vertices=3 * count, m_Normals=2 * count, m_NormalSigns=count,
                    m_Tangents=2 * count, m_TangentSigns=2 * count, m_UV=2 * uv * count,
                    m_FloatColors=0, m_Weights=0, m_BoneIndices=0, m_Triangles=indices)
    for key, items in expected.items():
        vector = packed[key]
        bits = vector["m_BitSize"]
        if (vector["m_NumItems"] != items or (items and not 1 <= bits <= 32)
                or len(vector["m_Data"]) != (items * bits + 7) // 8):
            return None
    # Float32 (format zero) survives VertexUtility::CalcChannelLayoutForCaps.
    channels = [(0, 3), (1, 3), (2, 4)] + [(4 + i, 2) for i in range(uv)]
    return bytes(x for attribute, width in channels for x in (attribute, 0, width, 0)).hex()


def layout(mesh):
    """The Metal PSO path uses the authored stride for stream zero only."""
    if not mesh["m_SubMeshes"] or any(s["topology"] != 0 for s in mesh["m_SubMeshes"]):
        return None
    if mesh["m_MeshCompression"]:
        return _compressed_layout(mesh)
    packed = bytearray()
    offset = 0
    # ChannelInfo stores flags above the low four dimension bits.
    widths = (4, 2, 1, 1, 2, 2, 1, 1, 2, 2, 4, 4)
    for attribute, ch in enumerate(mesh["m_VertexData"]["m_Channels"]):
        size, stream, fmt = ch["dimension"] & 15, ch["stream"], ch["format"]
        if not size:
            continue
        if (attribute > 13 or size > 4 or stream != 0 or not 0 <= fmt < len(widths)
                or size * widths[fmt] % 4 or ch["offset"] != offset):
            return None
        packed.extend((attribute, fmt, size, stream))
        offset += size * widths[fmt]
    return packed.hex() if packed and packed[0] == 0 else None


@dataclass
class Pass:
    tag: str
    vertex: set
    fragment: set
    vkeys: set
    fkeys: set
    invariant: set

    def match(self, requested):
        requested = requested | self.invariant
        # Keywords used only by the opposite stage must not disqualify a match.
        vs, fs = requested & self.vkeys, requested & self.fkeys
        if frozenset(vs) in self.vertex and frozenset(fs) in self.fragment:
            return tuple(sorted(vs | fs))
        return None


def passes(shader):
    """Keep the first Metal subshader. A lower fallback can omit material features."""
    names = shader["m_KeywordNames"]
    for sub in shader["m_SubShaders"]:
        found = False
        for row in sub["m_Passes"]:
            tag = dict(row["m_State"]["m_Tags"]["tags"]).get("LIGHTMODE", "").upper()
            if tag not in PASSES or row["m_Type"] != 0:
                continue

            def keys(item):
                return frozenset(names[i] for i in item["m_KeywordIndices"])

            for vertex, fragment in zip(row["progVertex"]["m_PlayerSubPrograms"],
                                        row["progFragment"]["m_PlayerSubPrograms"]):
                vs = set()
                for item in vertex:
                    if item["m_GpuProgramType"] == 23:
                        vs.add(keys(item))
                fs = {keys(item) for item in fragment if item["m_GpuProgramType"] == 24}
                if vs and fs:
                    found = True
                    invariant = frozenset.intersection(*vs) | frozenset.intersection(*fs)
                    yield Pass(tag, vs, fs, set().union(*vs), set().union(*fs), invariant)
        if found:
            return


def variants(groups, material, cast, receive, probes, lights):
    """Project authored material features and common light states onto each pass."""
    base = set(material["m_ValidKeywords"])
    disabled = {tag.upper() for tag in material["disabledShaderPasses"]}
    if material["m_EnableInstancingVariants"]:
        base.add("INSTANCING_ON")
    for group in groups:
        tag = group.tag
        if (tag or "ALWAYS") in disabled:
            continue
        if tag == "SHADOWCASTER":
            options = [{"SHADOWS_DEPTH", "UNITY_PASS_SHADOWCASTER"}] if cast else []
        elif cast == 3:  # ShadowsOnly
            continue
        elif tag == "FORWARDBASE":
            sun = {"DIRECTIONAL"}
            if probes:
                sun.add("LIGHTPROBE_SH")
            options = [sun, sun | {"SHADOWS_SCREEN"}] if receive else [sun]
        elif tag == "FORWARDADD":
            options = [{light} for light in lights]
        else:
            options = [set()]
        for extra in options:
            keywords = group.match(base | extra)
            # Some passes require a LOD mode even outside the crossfade.
            if keywords is None and "LOD_FADE_PERCENTAGE" in group.vkeys:
                keywords = group.match(base | extra | {"LOD_FADE_PERCENTAGE"})
            # This player returns before requesting a pipeline for either keyword.
            if keywords is not None and not {"PROCEDURAL_INSTANCING_ON", "DOTS_INSTANCING_ON"}.intersection(keywords):
                yield PASSES[tag], keywords


def _scene(file, stats, skipped, other):
    meshes = {}
    lights = set()
    for obj in file.objects.values():
        if obj.type.name == "MeshFilter":
            row = obj.read_typetree()
            meshes[row["m_GameObject"]["m_PathID"]] = _ref(file, row["m_Mesh"])
        elif obj.type.name == "Light":
            row = obj.read_typetree()
            if row["m_Enabled"] and row["m_Type"] in LIGHTS:
                lights.add(LIGHTS[row["m_Type"]])
        elif obj.type.name.endswith("Renderer") and obj.type.name != "MeshRenderer":
            other[obj.type.name] += 1
    uses = Counter()
    for obj in file.objects.values():
        if obj.type.name != "MeshRenderer":
            continue
        stats["mesh_renderers"] += 1
        row = obj.read_typetree()
        mesh = meshes.get(row["m_GameObject"]["m_PathID"])
        for ptr in row["m_Materials"]:
            stats["references"] += 1
            mat = _ref(file, ptr)
            if not row["m_Enabled"]:
                stats["disabled_references"] += 1
            if not mesh or not mat:
                skipped["unassigned"] += 1
            elif row["m_StaticBatchInfo"]["subMeshCount"] or row["m_AdditionalVertexStreams"]["m_PathID"]:
                skipped["alternate_layout"] += 1
            elif row["m_LightmapIndex"] < 65534:
                skipped["lightmapped"] += 1
            else:
                uses[mesh, mat, bool(row["m_Enabled"]), row["m_CastShadows"], row["m_ReceiveShadows"],
                     row["m_LightProbeUsage"], tuple(sorted(lights))] += 1
    return uses


def _catalog(data, scenes):
    wanted = defaultdict(set)
    for uses in scenes:
        for mesh, material, *_ in uses:
            for name, pid in (mesh, material):
                wanted[name].add(pid)

    # Reference only objects reached through the mesh, material and shader
    # pointers. A shader name need not identify a unique set of programs.
    files = [*sorted(data.glob("*.assets")), data / "Resources/unity_builtin_extra",
             data.parent / "unity default resources", *(data / f"level{i}" for i in range(len(scenes)))]

    def objects(refs):
        for path in files:
            name = STOCK if path.parent == data.parent else path.relative_to(data).as_posix()
            if name not in refs:
                continue
            file = UnityPy.load(str(path)).file
            for pid in sorted(refs[name]):
                if pid in file.objects:
                    yield (name, pid), file, file.objects[pid]
            del file
            gc.collect()

    meshes, materials, shaders = {}, {}, {}
    sources = defaultdict(set)
    for ref, file, obj in objects(wanted):
        if obj.type.name == "Mesh":
            tree = obj.read_typetree()
            reason = "layout"
            if tree["m_MeshCompression"]:
                reason = "compressed_mesh"
            elif any(c["stream"] and c["dimension"] & 15 for c in tree["m_VertexData"]["m_Channels"]):
                reason = "multiple_streams"
            meshes[ref] = layout(tree), reason
        elif obj.type.name == "Material":
            row = obj.read_typetree()
            source = _ref(file, row["m_Shader"])
            if source:
                sources[source[0]].add(source[1])
                materials[ref] = source, row
    for ref, _, obj in objects(sources):
        if obj.type.name != "Shader":
            continue
        tree = obj.read_typetree()
        shader = tree["m_ParsedForm"]
        shaders[ref] = shader["m_Name"], list(passes(shader)) if 14 in tree["platforms"] else []
    return meshes, materials, shaders


def _serialize(weights, masks, slots, active):
    if not 0 < len(weights) <= MAX_ROWS:
        raise ValueError("Invalid Metal warmup row count")

    def order(row):
        kind, name, packed, keys, source = row
        # A dormant renderer may become visible later. Keep its extra
        # requests behind every request from an enabled renderer.
        return (-active[row], -weights[row], (4, 0, 8, 5).index(kind),
                name, slots[source], packed, -len(keys), keys)

    lines = []
    for row in sorted(weights, key=order):
        kind, name, packed, keys, source = row
        if (not name or any(ord(c) < 32 for c in name)
                or any(not key or any(c.isspace() or ord(c) < 32 for c in key) for key in keys)):
            raise ValueError("Invalid warmup shader name or keyword")
        line = f"{masks[row]}\t{kind}\t{name}\t{packed}\t{' '.join(keys)}\t{slots[source]:04d}"
        if len(line.encode("utf-16-le")) > 2 * MAX_LINE:
            raise ValueError("Metal warmup line exceeds the player limit")
        lines.append(line + "\n")
    payload = "".join(lines).encode("utf-8")
    if len(payload) > MAX_BYTES:
        raise ValueError("Metal warmup plan exceeds the player byte limit")
    return payload


def _resources(settings, sources):
    """Assign one stable resource key per referenced shader, even for identical names."""
    external = defaultdict(list)
    for i, asset in enumerate(settings.externals, 1):
        external[asset.path.casefold()].append(i)
    aliases = {}
    for path, pid in sources:
        indices = external[path.casefold()]
        if len(indices) != 1 or not pid or (indices[0], pid) in aliases:
            raise ValueError("Warmup shader has no unique reference in the player settings")
        aliases[indices[0], pid] = path, pid
    if not 0 < len(aliases) <= MAX_ROWS:
        raise ValueError("Invalid shader resource count")
    ordered = sorted(aliases)
    return ({aliases[ref]: i for i, ref in enumerate(ordered)},
            [dict(m_FileID=i, m_PathID=pid) for i, pid in ordered])


def register(file, resources):
    """Add only resource keys. Preserve preloaded assets and existing references."""
    manager, = (o for o in file.objects.values() if o.type.name == "ResourceManager")
    tree = manager.read_typetree()
    if manager.save_typetree(tree) != manager.get_raw_data():
        raise ValueError("Opaque data in Unity's resource manager")
    entries = tree["m_Container"]
    prefix = "foyshaderwarmup"
    if any(key.casefold().partition("/")[0] == prefix for key, _ in entries):
        raise ValueError("Warmup resource path already exists")
    entries.extend((f"{prefix}/{i:04d}", ref) for i, ref in enumerate(resources))
    entries.sort(key=lambda t: t[0])
    manager.save_typetree(tree)


def build(data: Path, destination: Path, *, managers=None):
    """Write the headerless local TSV and return counts suitable for a build receipt."""
    data = Path(data)
    settings = UnityPy.load(str(managers or data / "globalgamemanagers")).file
    build_settings, = [o.read_typetree() for o in settings.objects.values() if o.type.name == "BuildSettings"]
    count = len(build_settings["scenes"])
    if not 0 < count <= 63:
        raise ValueError("Scene count outside supported warmup bitmask")
    stats = Counter(references=0, covered_references=0, compressed_references=0,
                    disabled_references=0, covered_disabled_references=0)
    skipped, other = Counter(), Counter()
    scenes = []
    for index in range(count):
        scenes.append(_scene(UnityPy.load(str(data / f"level{index}")).file, stats, skipped, other))
        gc.collect()
    meshes, materials, shaders = _catalog(data, scenes)
    weights, masks, active = Counter(), Counter(), Counter()
    combinations, compressed = set(), set()
    for index, uses in enumerate(scenes):
        for (mesh, mat, enabled, *flags), n in uses.items():
            packed, reason = meshes.get(mesh, (None, "missing_mesh"))
            source, material = materials.get(mat, (None, None))
            if not packed:
                skipped[reason] += n
                continue
            if source not in shaders:
                skipped["missing_shader"] += n
                continue
            label, groups = shaders[source]
            rows = {(kind, label, packed, keys, source)
                    for kind, keys in variants(groups, material, *flags)}
            if not rows:
                skipped["no_variant"] += n
                continue
            if reason == "compressed_mesh":
                compressed.add(mesh)
                stats["compressed_references"] += n
            if not enabled:
                stats["covered_disabled_references"] += n
            stats["covered_references"] += n
            combinations.add((mat, packed))
            for key in rows:
                weights[key] += n
                if enabled:
                    active[key] += n
                masks[key] |= 1 << index
    slots, resources = _resources(settings, {row[4] for row in weights})
    payload = _serialize(weights, masks, slots, active)
    names = {row[1] for row in weights}
    with temporary_output(Path(destination)) as temp:
        temp.write_bytes(payload)
    return dict(stats, format=2, rows=len(weights), bytes=len(payload), sha256=sha256(payload).hexdigest(),
                scenes=count, scene_rows=[sum(bool(m & (1 << i)) for m in masks.values()) for i in range(count)],
                material_combinations=len(combinations), disabled_only_rows=len(weights) - len(active),
                shader_names=len(names), shader_resources=resources,
                compressed_meshes=len(compressed),
                skipped=dict(skipped), backend="metal-async",
                other_renderers=dict(other), pass_rows=dict(sorted(Counter(str(row[0]) for row in weights).items())))
