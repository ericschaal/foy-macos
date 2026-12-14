"""Handle shared Unity 2022 pass bindings that need per-program Metal slots."""
from collections import Counter
import re
from unittest.mock import patch

import lz4.block

import cbfix
import inject
import metalsub
from compute_shader.rdef import params_from_common
from compute_shader.unityblob import parse_params, parse_program, write_params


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
        globals_ = globals_group(table) if id(render_pass) in expand_globals else {}
        if not moved and not globals_:
            continue
        if globals_:
            cb = next(c for c in shared["m_ConstantBuffers"] if names[c["m_NameIndex"]] == "$Globals")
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
            if globals_:
                group = globals_group(pb)
                if not group:
                    raise ValueError("Missing per-variant globals")
                group["params"] = sorted(group["params"] + globals_["params"], key=lambda p: p["index"])
                group["size"] = max(group["size"], globals_["size"])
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


def patch_graphics(tree, stats):
    if not expand_shared_resources(tree, stats):
        return inject.patch_shader(tree, stats)
    # In these materials $Globals is cb0. Numeric offsets alone also match
    # reads in unrelated camera and light buffers. Restrict cbfix to cb0.
    globals_reads = re.compile(rb"(cb(0))\.cb\2_data\[([^\]]+)\](?:\.([xyzw]{1,4})(?![A-Za-z0-9_]))?")
    with patch.object(cbfix, "CBA", globals_reads):
        ok = inject.patch_shader(tree, stats)
    stats["shared_globals_assets"] += 1
    return ok


def validate_stage_bindings(tree, programs):
    """Every reflected MSL slot must be served by its serialized pass or variant."""
    counts = Counter()
    slots, param_slots = {}, {}
    for render_pass, stage in pass_stages(tree):
        common = set()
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
