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

import lz4.block
import UnityPy
from UnityPy.classes import PPtr

from compatibility import gpui
from compatibility.managed import generator_for, managed_node
from vendor.metalport.tools.compute_shader import unityblob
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


def layout(mesh):
    """Keep only layouts exactly representable by VertexAttributeDescriptor[]."""
    if mesh["m_MeshCompression"] or any(s["topology"] != 0 for s in mesh["m_SubMeshes"]):
        return None
    packed = bytearray()
    offsets = Counter()
    # ChannelInfo stores flags above the low four dimension bits.
    widths = (4, 2, 1, 1, 2, 2, 1, 1, 2, 2, 4, 4)
    for attribute, ch in enumerate(mesh["m_VertexData"]["m_Channels"]):
        size, stream, fmt = ch["dimension"] & 15, ch["stream"], ch["format"]
        if not size:
            continue
        if (attribute > 13 or size > 4 or not 0 <= stream <= 3 or not 0 <= fmt < len(widths)
                or size * widths[fmt] % 4 or ch["offset"] != offsets[stream]):
            return None
        packed.extend((attribute, fmt, size, stream))
        offsets[stream] += size * widths[fmt]
    return packed.hex() if packed and packed[0] == 0 else None


@dataclass
class Pass:
    tag: str
    vertex: dict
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


def _inputs(tree):
    """Unity vertex channels are stored after each Metal subprogram's source."""
    i = tree["platforms"].index(14)
    blob = bytes(tree["compressedBlob"])
    chunks = [lz4.block.decompress(blob[start:start + size], uncompressed_size=full)
              for start, size, full in zip(tree["offsets"][i], tree["compressedLengths"][i],
                                            tree["decompressedLengths"][i], strict=True)]
    return {index: tuple(unityblob.parse_program(program)["channels"])
            for index, program in enumerate(unityblob.entries(chunks))
            if int.from_bytes(program[4:8], "little") == 23}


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
                vs = defaultdict(set)
                for item in vertex:
                    if item["m_GpuProgramType"] == 23:
                        vs[keys(item)].add(item["m_BlobIndex"])
                fs = {keys(item) for item in fragment if item["m_GpuProgramType"] == 24}
                if vs and fs:
                    found = True
                    invariant = frozenset.intersection(*vs) | frozenset.intersection(*fs)
                    yield Pass(tag, vs, fs, set().union(*vs), set().union(*fs), invariant)
        if found:
            return


def _duplicate_inputs(copies):
    """Only duplicate names require decoding programs. Load each affected file once."""
    assets = defaultdict(list)
    for label, definitions in copies.items():
        if len(definitions) > 1:
            for path, pid, groups in definitions.values():
                assets[path].append((pid, label, groups))
    result = defaultdict(list)
    for path, rows in assets.items():
        file = UnityPy.load(str(path)).file
        for pid, label, groups in rows:
            channels = _inputs(file.objects[pid].read_typetree()) if groups else {}
            result[label].append((groups, channels))
        del file
        gc.collect()
    return result


def _common(copies, kind, keywords, packed):
    """The runtime resolves by shader name. Require exact agreement across duplicates."""
    enabled = set(keywords)
    layouts = set()
    for groups, channels in copies:
        matched = [g for g in groups if PASSES[g.tag] == kind and g.match(enabled) == keywords]
        if not matched:
            return False
        for g in matched:
            layouts.update(channels[i] for i in g.vertex[frozenset(enabled & g.vkeys)])
    attributes = bytes.fromhex(packed)[::4]
    return len(layouts) == 1 and all(i in attributes for i, _ in next(iter(layouts)))


def variants(groups, material, cast, receive, probes, lights, procedural):
    """Project authored material features and common light states onto each pass."""
    base = set(material["m_ValidKeywords"])
    disabled = {tag.upper() for tag in material["disabledShaderPasses"]}
    if procedural:
        base.add("PROCEDURAL_INSTANCING_ON")
    elif material["m_EnableInstancingVariants"]:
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
            if keywords is not None and (not procedural or "PROCEDURAL_INSTANCING_ON" in keywords):
                yield PASSES[tag], keywords


def _bindings(data):
    """Follow the plug-in settings and shader mapping, without guessing by name."""
    key = gpui.contract(data / "Managed/GPUInstancer.dll").settings_path
    _, settings = gpui.resource_objects(data, {key})[key]
    generator = generator_for(data, settings.assets_file.unity_version)

    def read(obj, expected):
        script = obj.parse_monobehaviour_head().m_Script.deref_parse_as_object()
        name = f"{script.m_Namespace}.{script.m_ClassName}"
        if name != "GPUInstancer." + expected:
            raise ValueError("Unexpected GPU Instancer settings type")
        return obj.read_typetree(managed_node(obj, generator, script.m_AssemblyName, name))

    link = read(settings, "GPUInstancerSettings")["shaderBindings"]
    obj = PPtr(assetsfile=settings.assets_file, **link).deref()
    links = defaultdict(set)
    for item in read(obj, "GPUInstancerShaderBindings")["shaderInstances"]:
        target = _ref(obj.assets_file, item["instancedShader"])
        if target and not item["extensionCode"]:
            links[item["name"]].add(target)
    return {name: next(iter(targets)) for name, targets in links.items() if len(targets) == 1}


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
                skipped["disabled"] += 1
            elif not mesh or not mat:
                skipped["unassigned"] += 1
            elif row["m_StaticBatchInfo"]["subMeshCount"] or row["m_AdditionalVertexStreams"]["m_PathID"]:
                skipped["alternate_layout"] += 1
            elif row["m_LightmapIndex"] < 65534:
                skipped["lightmapped"] += 1
            else:
                uses[mesh, mat, row["m_CastShadows"], row["m_ReceiveShadows"],
                     row["m_LightProbeUsage"], tuple(sorted(lights))] += 1
    return uses


def _catalog(data, scenes):
    wanted = defaultdict(set)
    for uses in scenes:
        for mesh, material, *_ in uses:
            for name, pid in (mesh, material):
                wanted[name].add(pid)
    meshes, materials, shaders = {}, {}, {}
    copies = defaultdict(dict)
    # Inspect all shaders, including unreferenced ones, to detect ambiguous names.
    files = [*sorted(data.glob("*.assets")), data / "Resources/unity_builtin_extra",
             data.parent / "unity default resources", *(data / f"level{i}" for i in range(len(scenes)))]
    for path in files:
        name = STOCK if path.parent == data.parent else path.relative_to(data).as_posix()
        file = UnityPy.load(str(path)).file
        for pid, obj in file.objects.items():
            ref = name, pid
            if obj.type.name == "Shader":
                tree = obj.read_typetree()
                shader = tree["m_ParsedForm"]
                label = shader["m_Name"]
                digest = sha256(obj.get_raw_data()).digest()
                if digest not in copies[label]:
                    groups = list(passes(shader)) if 14 in tree["platforms"] else []
                    copies[label][digest] = path, pid, groups
                shaders[ref] = label, copies[label][digest][2]
            elif pid in wanted[name] and obj.type.name == "Mesh":
                tree = obj.read_typetree()
                meshes[ref] = (layout(tree), "compressed_mesh" if tree["m_MeshCompression"] else "layout")
            elif pid in wanted[name] and obj.type.name == "Material":
                row = obj.read_typetree()
                materials[ref] = _ref(file, row["m_Shader"]), row
        del file
        gc.collect()
    return meshes, materials, shaders, _duplicate_inputs(copies)


def _serialize(weights, masks):
    if not 0 < len(weights) <= MAX_ROWS:
        raise ValueError("Invalid Metal warmup row count")

    def order(row):
        kind, name, packed, keys = row
        return -weights[row], (4, 0, 8, 5).index(kind), name, packed, -len(keys), keys

    lines = []
    for row in sorted(weights, key=order):
        kind, name, packed, keys = row
        if (not name or any(ord(c) < 32 for c in name)
                or any(not key or any(c.isspace() or ord(c) < 32 for c in key) for key in keys)):
            raise ValueError("Invalid warmup shader name or keyword")
        line = f"{masks[row]}\t{kind}\t{name}\t{packed}\t{' '.join(keys)}"
        if len(line.encode("utf-16-le")) > 2 * MAX_LINE:
            raise ValueError("Metal warmup line exceeds the player limit")
        lines.append(line + "\n")
    payload = "".join(lines).encode("utf-8")
    if len(payload) > MAX_BYTES:
        raise ValueError("Metal warmup plan exceeds the player byte limit")
    return payload


def build(data: Path, destination: Path):
    """Write the headerless local TSV and return counts suitable for a build receipt."""
    data = Path(data)
    settings = UnityPy.load(str(data / "globalgamemanagers")).file
    build_settings, = [o.read_typetree() for o in settings.objects.values() if o.type.name == "BuildSettings"]
    count = len(build_settings["scenes"])
    if not 0 < count <= 63:
        raise ValueError("Scene count outside supported warmup bitmask")
    stats = Counter(references=0, covered_references=0)
    skipped, other = Counter(), Counter()
    scenes = []
    for index in range(count):
        scenes.append(_scene(UnityPy.load(str(data / f"level{index}")).file, stats, skipped, other))
        gc.collect()
    links = _bindings(data)
    meshes, materials, shaders, duplicates = _catalog(data, scenes)
    weights, masks = Counter(), Counter()
    combinations, gpu, common, instance_probes = set(), set(), set(), set()
    for index, uses in enumerate(scenes):
        for (mesh, mat, *flags), n in uses.items():
            packed, reason = meshes.get(mesh, (None, "missing_mesh"))
            source, material = materials.get(mat, (None, None))
            if not packed:
                skipped[reason] += n
                continue
            if source not in shaders:
                skipped["missing_shader"] += n
                continue
            label = shaders[source][0]
            rows = set()
            requires_probes = False
            for ref, procedural in ((source, False), (links.get(label), True)):
                if ref not in shaders:
                    continue
                name, groups = shaders[ref]
                for kind, keys in variants(groups, material, *flags, procedural):
                    if name in duplicates and not _common(duplicates[name], kind, keys, packed):
                        continue
                    key = (kind, name, packed, keys)
                    # The synthetic instance lacks the real mesh normal,
                    # transform and sampled lighting from a scene renderer.
                    # Metal flagged nonfinite SH outputs on these warmup draws.
                    # These variants stay intact for real draws.
                    if "INSTANCING_ON" in keys and "LIGHTPROBE_SH" in keys:
                        instance_probes.add(key)
                        requires_probes = True
                        continue
                    rows.add(key)
                    if name in duplicates:
                        common.add(key)
                    if procedural:
                        gpu.add(key)
            if not rows:
                reason = "ambiguous_shader" if label in duplicates else "no_variant"
                skipped["instance_probes" if requires_probes else reason] += n
                continue
            stats["covered_references"] += n
            combinations.add((mat, packed))
            for key in rows:
                weights[key] += n
                masks[key] |= 1 << index
    payload = _serialize(weights, masks)
    with temporary_output(Path(destination)) as temp:
        temp.write_bytes(payload)
    return dict(stats, rows=len(weights), bytes=len(payload), sha256=sha256(payload).hexdigest(),
                scenes=count, scene_rows=[sum(bool(m & (1 << i)) for m in masks.values()) for i in range(count)],
                material_combinations=len(combinations), gpui_rows=len(gpu), shared_name_rows=len(common),
                skipped=dict(skipped), excluded_instance_probe_rows=len(instance_probes),
                other_renderers=dict(other), pass_rows=dict(sorted(Counter(str(row[0]) for row in weights).items())))
