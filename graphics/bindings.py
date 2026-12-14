"""Handle shared Unity 2022 pass bindings that need per-program Metal slots."""
from collections import Counter, defaultdict
import re
from unittest.mock import patch

import lz4.block

import cbfix
import inject
import metalsub
from compute_shader.rdef import params_from_common
from compute_shader.unityblob import parse_params, parse_program, write_params, write_program

# These are application-defined graphics constants. Buffers such as
# UnityPerCamera and UnityPerFrame have native layouts that must remain fixed.
CREST_BUFFERS = {"CrestPerFrame", "CrestPerOceanInput", "CrestInputsPerMaterial"}


def pass_stages(tree):
    for sub in tree["m_ParsedForm"]["m_SubShaders"]:
        for render_pass in sub["m_Passes"]:
            for name in ("progVertex", "progFragment"):
                yield render_pass, render_pass[name]


def entries(stage):
    for group, params in zip(stage["m_PlayerSubPrograms"], stage["m_ParameterBlobIndices"], strict=True):
        if len(group) != len(params):
            raise ValueError("Program and parameter counts differ")
        for i, program in enumerate(group):
            yield program, params, i


def append_table(tree, programs):
    """Append one 2022.3 platform table without altering its D3D counterpart."""
    if tree["platforms"] != [4]:
        raise ValueError("Expected a single D3D11 renderer")
    raw, = inject.pack_chunks(programs, False)
    packed = lz4.block.compress(raw, store_size=False)
    tree["platforms"].append(14)
    tree["offsets"].append([len(tree["compressedBlob"])])
    tree["compressedLengths"].append([len(packed)])
    tree["decompressedLengths"].append([len(raw)])
    tree["stageCounts"].append(tree["stageCounts"][0])
    tree["compressedBlob"] = bytes(tree["compressedBlob"]) + packed


def patch_empty(tree):
    # Unity retains stripped shaders and their fallback names, even with no
    # passes. Its loader still expects a (zero-entry) table for the renderer.
    programs, _ = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
    if programs or any(pass_stages(tree)) or tree["stageCounts"] != [1]:
        raise ValueError("Cannot treat a shader with passes or code as stripped")
    append_table(tree, [])


def patch_vr_blit(tree, stats):
    """Convert the direct SM5 array blit. Preserve the original SM4 geometry fallback."""
    first, second = tree["m_ParsedForm"]["m_SubShaders"]
    direct, = first["m_Passes"]
    fallback, = second["m_Passes"]
    blobs, _ = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
    if (tree["stageCounts"] != [3] or len(blobs) != 8 or direct["m_ProgramMask"] != 6
            or fallback["m_ProgramMask"] != 14 or list(entries(direct["progGeometry"]))
            or [e["m_GpuProgramType"] for e, _, _ in entries(fallback["progGeometry"])] != [19]):
        raise ValueError("Unexpected VR blit pass layout")
    metal = blobs[:4]
    for kind, src, dst, index in (("progVertex", 16, 23, 1), ("progFragment", 18, 24, 3)):
        stage = direct[kind]
        (program, params, i), = entries(stage)
        if (program["m_GpuProgramType"], program["m_BlobIndex"], params[i]) != (src, index, index - 1):
            raise ValueError("Unexpected direct blit program")
        code = inject.cached_msl(blobs[index])
        if not code or (src == 16 and b"render_target_array_index" not in code):
            raise ValueError("Missing Metal array blit code")
        metal[index] = metalsub.build_metal_sub(blobs[index], code)
        group, = (g for g in stage["m_PlayerSubPrograms"] if g)
        group.append(dict(program, m_GpuProgramType=dst))
        params.append(params[i])
    append_table(tree, metal)
    stats["entries_added"] += 2
    stats["subprograms_metal"] += 2
    stats["shaders_patched"] += 1


def globals_group(table):
    return next((g for g in table["groups"] if g["name"] == "$Globals"), {})


def shared_float3s(group):
    return {p["index"] + 12 for p in group.get("params", ())
            if p["rows"] == 1 and p["cols"] == 3 and not p["arraySize"]}


def shared_collisions(common, variant):
    final_lanes = shared_float3s(common)
    if not final_lanes:
        return False
    fields = common["params"] + variant.get("params", [])
    return any(p["index"] in final_lanes and p["cols"] == 1 for p in fields)


def expand_shared_resources(tree, stats):
    """Move shared buffer and texture slots into each affected D3D parameter table.

    D3D assigns input buffers and textures to the same t-register namespace.
    Metal assigns input buffers and constants to its buffer namespace, which
    changes the resource indices and can differ between variants of one pass.
    MetalPort only remaps per-variant parameter records. Give it complete
    tables on the affected passes, retaining the original D3D slot values.
    """
    if tree["platforms"] != [4]:
        raise ValueError("Expected this build's single D3D11 renderer")
    blobs, multi = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
    # Metal can upload a float3 with a 16-byte write. MetalPort moves the
    # overlapping scalar, but only sees the per-variant part of $Globals.
    # Merge both stages' globals for affected passes so its free-register
    # allocator accounts for all shared fields in that pass.
    expand_globals = set()
    common_tables = {}
    for render_pass, stage in pass_stages(tree):
        names = {idx: name for name, idx in render_pass["m_NameIndices"]}
        shared = params_from_common(stage["m_CommonParameters"], names)
        common_tables[id(stage)] = shared
        group = globals_group(shared)
        if shared_float3s(group):
            for _, params, i in entries(stage):
                variant = globals_group(parse_params(blobs[params[i]]))
                if shared_collisions(group, variant):
                    expand_globals.add(id(render_pass))
                    break
    added = {}
    for render_pass, stage in pass_stages(tree):
        names = {idx: name for name, idx in render_pass["m_NameIndices"]}
        shared = stage["m_CommonParameters"]
        table = common_tables[id(stage)]
        moved = [b for b in table["bindings"] if b["kind"] in (0, 2)] if shared["m_BufferParams"] else []
        groups = [g for g in table["groups"]
                  if (g["name"] == "$Globals" and id(render_pass) in expand_globals)
                  or (g["name"] in CREST_BUFFERS and shared_collisions(g, {}))]
        if not moved and not groups:
            continue
        for fields in groups:
            cb = next(c for c in shared["m_ConstantBuffers"] if names[c["m_NameIndex"]] == fields["name"])
            if not cb["m_IsPartialCB"] or cb["m_StructParams"]:
                raise ValueError("Unexpected shared constant buffer layout")
            cb["m_VectorParams"] = []
            cb["m_MatrixParams"] = []
        count = 0
        for program, params, i in entries(stage):
            if program["m_GpuProgramType"] not in metalsub.VS_TYPES | metalsub.PS_TYPES:
                raise ValueError("Unexpected shared shader target")
            pb = parse_params(blobs[params[i]])
            pb["bindings"].extend(moved)
            for fields in groups:
                group, = (g for g in pb["groups"] if g["name"] == fields["name"])
                group["params"] = sorted(group["params"] + fields["params"], key=lambda p: p["index"])
                group["size"] = max(group["size"], fields["size"])
            raw = write_params(pb)
            if raw not in added:
                added[raw] = len(blobs)
                blobs.append(raw)
            params[i] = added[raw]
            count += 1
        if not count:
            raise ValueError("Shared resources with no program")
        if moved:
            shared["m_BufferParams"] = []
            shared["m_TextureParams"] = []
            stats["shared_resource_entries"] += count
    if not added:
        return False
    chunks = inject.pack_chunks(blobs, multi)
    offsets, packed = [], bytearray()
    sizes = []
    for chunk in chunks:
        data = lz4.block.compress(chunk, store_size=False)
        offsets.append(len(packed))
        sizes.append(len(data))
        packed.extend(data)
    tree["offsets"] = [offsets]
    tree["compressedLengths"] = [sizes]
    tree["decompressedLengths"] = [[len(c) for c in chunks]]
    tree["compressedBlob"] = bytes(packed)
    return bool(expand_globals)


def reads_from(slot):
    return re.compile(rb"(cb(" + str(slot).encode() +
                      rb"))\.cb\2_data\[([^\]]+)\](?:\.([xyzw]{1,4})(?![A-Za-z0-9_]))?")


def patch_crest(tree, stats):
    """Relocate scalars sharing a float3's final lane in Crest's named buffers."""
    original, multi = inject.read_subs(tree, 1, bytes(tree["compressedBlob"]))
    used = defaultdict(set)
    work = []
    for render_pass, stage in pass_stages(tree):
        names = {idx: name for name, idx in render_pass["m_NameIndices"]}
        common = params_from_common(stage["m_CommonParameters"], names)
        for entry, indices, i in entries(stage):
            if entry["m_GpuProgramType"] not in (23, 24):
                continue
            params = parse_params(original[indices[i]])
            work.append((entry["m_BlobIndex"], indices[i], common, params))
            # A register is free only if no stage or variant uses it.
            for group in common["groups"] + params["groups"]:
                if group["name"] in CREST_BUFFERS:
                    if group["structs"]:
                        raise ValueError("Unexpected structured Crest constants")
                    # A float3 at byte 84 also touches byte 96 on upload.
                    used[group["name"]].update(lane // 16 for lane in shared_float3s(group))
                    for p in group["params"]:
                        used[group["name"]].update(cbfix.regs(dict(
                            off=p["index"], arr=p["arraySize"], rows=p["rows"], cols=p["cols"])))
    allocated, replacements = {}, {}
    for shader, index, common, params in work:
        program = parse_program(original[shader])
        code = program["code"][60:-1]
        for group in params["groups"]:
            name = group["name"]
            if name not in CREST_BUFFERS:
                continue
            lanes = shared_float3s(group)
            remap = {}
            for p in group["params"]:
                if p["index"] not in lanes or p["cols"] != 1 or p["rows"] != 1 or p["arraySize"]:
                    continue
                key = name, p["name"]
                if key not in allocated:
                    free = next(i for i in range(len(used[name]) + 1) if i not in used[name])
                    used[name].add(free)
                    allocated[key] = free
                target = allocated[key]
                remap[divmod(p["index"] // 4, 4)] = target
                p["index"] = target * 16
                group["size"] = max(group["size"], (target + 1) * 16)
            if remap:
                slot, = (b["index"] for b in common["bindings"] + params["bindings"]
                         if b["name"] == name and b["kind"] == 1)
                with patch.object(cbfix, "CBA", reads_from(slot)):
                    updated = cbfix.patch_msl(code, remap, group["size"] // 16)
                if not updated or updated == code:
                    raise ValueError(f"Unable to relocate {name} scalar reads on {shader}")
                stats["crest_scalar_entries"] += len(remap)
                code = updated
        if code != program["code"][60:-1]:
            program["code"] = program["code"][:60] + code + b"\0"
            for key, raw in ((index, write_params(params)), (shader, write_program(program))):
                if replacements.setdefault(key, raw) != raw:
                    raise ValueError("Incompatible Crest remaps for a shared program")
    if not replacements:
        return
    if multi:
        raise ValueError("Unexpected multi-chunk Crest program")
    for key, raw in replacements.items():
        original[key] = raw
    tree["compressedBlob"] = bytes(tree["compressedBlob"])[:tree["offsets"][1][0]]
    for field in ("platforms", "offsets", "compressedLengths", "decompressedLengths", "stageCounts"):
        tree[field].pop()
    append_table(tree, original)


def patch_graphics(tree, stats):
    if tree["m_ParsedForm"]["m_Name"] == "Hidden/SC Post Effects/Light Streaks":
        # The luminance pass writes RGB to a temporary target in the camera's
        # format. Metal rejects the three-channel output on RGBA attachments.
        # Preserve its sampled alpha while leaving all RGB calculations intact.
        cached = inject.cached_msl

        def camera_color(blob):
            source = cached(blob)
            if metalsub.dxbc_hash(blob) != "f72108827a7b82fb":
                return source
            if (source.count(b"float3 SV_Target0 [[ color(") != 1
                    or source.count(b"u_xlat0 = tex0.sample(") != 1
                    or source.count(b"return output;") != 1):
                raise ValueError("Unexpected Light Streaks luminance program")
            stats["camera_color_outputs"] += 1
            return (source.replace(b"float3 SV_Target0", b"float4 SV_Target0")
                    .replace(b"return output;", b"output.SV_Target0.w = u_xlat0.w;\n    return output;"))

        with patch.object(inject, "cached_msl", camera_color):
            return inject.patch_shader(tree, stats)
    if expand_shared_resources(tree, stats):
        # In these materials $Globals is cb0. Numeric offsets alone also match
        # reads in unrelated camera and light buffers. Restrict cbfix to cb0.
        with patch.object(cbfix, "CBA", reads_from(0)):
            ok = inject.patch_shader(tree, stats)
        stats["shared_globals_assets"] += 1
    else:
        ok = inject.patch_shader(tree, stats)
    if ok and "Crest/" in tree["m_ParsedForm"]["m_Name"]:
        patch_crest(tree, stats)
    return ok


def validate_stage_bindings(tree, programs):
    """Every reflected MSL slot must be served by its serialized pass or variant."""
    counts = Counter()
    slots = {}
    for render_pass, stage in pass_stages(tree):
        common = set()
        param_slots = {}  # One table can be used with different shared parameters.
        shared = stage["m_CommonParameters"]
        names = {idx: name for name, idx in render_pass["m_NameIndices"]}
        common_group = globals_group(params_from_common(shared, names))
        for binding in shared["m_ConstantBufferBindings"]:
            if names[binding["m_NameIndex"]] == "$Globals" and binding["m_Index"] != 0:
                raise ValueError("Expected $Globals on cb0")
        for kind, field in enumerate(("m_TextureParams", "m_ConstantBufferBindings",
                                      "m_BufferParams", "m_UAVParams", "m_Samplers")):
            for item in shared[field]:
                slot = item.get("m_Index", item.get("m_BindPoint", item.get("bindPoint")))
                common.add((kind, slot))
                if kind == 0:
                    common.add((4, item["m_SamplerIndex"]))
        for program, indices, i in entries(stage):
            kind = program["m_GpuProgramType"]
            counts[kind] += 1
            if kind not in (23, 24):
                continue
            shader, params = program["m_BlobIndex"], indices[i]
            if shader not in slots:
                src = parse_program(programs[shader])["code"]
                slots[shader] = {(inject.BINDING_KIND[prefix, space], int(target))
                                 for prefix, _, space, target in inject.METAL_SLOT.findall(src)}
            if params not in param_slots:
                parameter_data = parse_params(programs[params])
                table = parameter_data["bindings"]
                globals_ = globals_group(parameter_data)
                if (shared_collisions(common_group, globals_) or shared_collisions(globals_, {})):
                    raise ValueError(f"{tree['m_ParsedForm']['m_Name']} still has scalar/float3 overlap")
                if any(b["name"] == "$Globals" and b["kind"] == 1 and b["index"] != 0 for b in table):
                    raise ValueError("Expected per-variant $Globals on cb0")
                param_slots[params] = {(b["kind"], b["index"]) for b in table}
                param_slots[params].update((4, b["extra"]) for b in table if b["kind"] == 0)
            missing = slots[shader] - common - param_slots[params]
            if missing:
                raise ValueError(f"{tree['m_ParsedForm']['m_Name']} program {shader} missing {missing}")
    return counts
