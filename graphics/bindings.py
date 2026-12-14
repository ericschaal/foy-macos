"""Handle shared Unity 2022 pass bindings that need per-program Metal slots."""
from collections import Counter

import lz4.block

import inject
import metalsub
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


def expand_shared_resources(tree, stats):
    """Move shared buffer and texture slots into each affected D3D parameter table.

    D3D assigns input buffers and textures to the same t-register namespace.
    Metal assigns input buffers and constants to its buffer namespace, which
    changes the resource indices and can differ between variants of one pass.
    MetalPort only remaps per-variant parameter records. Give it complete
    tables on the affected passes, retaining the original D3D slot values.
    """
    affected = [(p, stage) for p, stage in pass_stages(tree)
                if stage["m_CommonParameters"]["m_BufferParams"]]
    if not affected:
        return
    if tree["platforms"] != [4]:
        raise ValueError("Expected this build's single D3D11 renderer")
    blobs, multi = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
    added = {}
    for render_pass, stage in affected:
        names = {idx: name for name, idx in render_pass["m_NameIndices"]}
        shared = stage["m_CommonParameters"]
        moved = [dict(kind=2, name=names[b["m_NameIndex"]], index=b["m_Index"], extra=b["m_ArraySize"])
                 for b in shared["m_BufferParams"]]
        moved.extend(dict(kind=0, name=names[t["m_NameIndex"]], index=t["m_Index"],
                          extra=t["m_SamplerIndex"], tex=(t["m_Dim"] << 1) | int(t["m_MultiSampled"]))
                     for t in shared["m_TextureParams"])
        count = 0
        for program, params, i in entries(stage):
            if program["m_GpuProgramType"] not in metalsub.VS_TYPES | metalsub.PS_TYPES:
                raise ValueError("Unexpected shared shader target")
            pb = parse_params(blobs[params[i]])
            pb["bindings"].extend(moved)
            raw = write_params(pb)
            if raw not in added:
                added[raw] = len(blobs)
                blobs.append(raw)
            params[i] = added[raw]
            count += 1
        if not count:
            raise ValueError("Shared resources with no program")
        shared["m_BufferParams"] = []
        shared["m_TextureParams"] = []
        stats["shared_resource_entries"] += count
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


def validate_stage_bindings(tree, programs):
    """Every reflected MSL slot must be served by its serialized pass or variant."""
    counts = Counter()
    slots, param_slots = {}, {}
    for _, stage in pass_stages(tree):
        common = set()
        shared = stage["m_CommonParameters"]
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
                table = parse_params(programs[params])["bindings"]
                param_slots[params] = {(b["kind"], b["index"]) for b in table}
                param_slots[params].update((4, b["extra"]) for b in table if b["kind"] == 0)
            missing = slots[shader] - common - param_slots[params]
            if missing:
                raise ValueError(f"{tree['m_ParsedForm']['m_Name']} program {shader} missing {missing}")
    return counts
