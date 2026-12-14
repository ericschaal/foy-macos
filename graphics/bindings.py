"""Pack stripped shader records and verify the resulting Metal stage bindings."""
from collections import Counter

import lz4.block

import capabilities
import inject
import layout
import metalsub
from compute_shader.rdef import params_from_common, merge
from compute_shader.unityblob import parse_params, parse_program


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


def patch_empty(tree):
    # Unity retains stripped shaders and their fallback names, even with no
    # passes. Its loader still expects a (zero-entry) table for the renderer.
    programs, _ = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
    if (tree["platforms"] != [4] or programs or any(pass_stages(tree))
            or tree["stageCounts"] != [1]):
        raise ValueError("Cannot treat a shader with passes or code as stripped")
    raw, = inject.pack_chunks([], False)
    packed = lz4.block.compress(raw, store_size=False)
    tree["platforms"].append(14)
    tree["offsets"].append([len(tree["compressedBlob"])])
    tree["compressedLengths"].append([len(packed)])
    tree["decompressedLengths"].append([len(raw)])
    tree["stageCounts"].append(tree["stageCounts"][0])
    tree["compressedBlob"] = bytes(tree["compressedBlob"]) + packed


def pairs(render_pass, stage, omit):
    """Match serialized D3D and Metal records within each tier of a pass."""
    vertex = stage is render_pass["progVertex"]
    d3d = metalsub.VS_TYPES if vertex else metalsub.PS_TYPES
    metal = metalsub.METAL["VS" if vertex else "PS"]
    groups = zip(stage["m_PlayerSubPrograms"], stage["m_ParameterBlobIndices"], strict=True)
    for group, indices in groups:
        rows = list(zip(group, indices, strict=True))
        before = [(e, i) for e, i in rows if e["m_GpuProgramType"] in d3d]
        after = [(e, i) for e, i in rows if e["m_GpuProgramType"] == metal]
        if len(rows) != len(before) + len(after):
            raise ValueError("Unexpected graphics program type")
        if id(render_pass) in omit:
            if after:
                raise ValueError("Incomplete Metal pass depends on an unsupported stage")
            continue
        for (src, a), (dst, b) in zip(before, after, strict=True):
            if dict(src, m_GpuProgramType=metal, m_BlobIndex=dst["m_BlobIndex"]) != dst:
                raise ValueError("Keyword or capability mismatch between D3D and Metal")
            yield src, a, dst, b


def validate_stage_bindings(tree, programs):
    """Every reflected MSL slot must be served by its serialized pass or variant."""
    selected = capabilities.select(tree)
    counts, slots = Counter(), {}
    for render_pass, stage in pass_stages(tree):
        param_slots = {}
        names = {idx: name for name, idx in render_pass["m_NameIndices"]}
        common = params_from_common(stage["m_CommonParameters"], names)
        for src, _, dst, params in pairs(render_pass, stage, selected.omit):
            counts[src["m_GpuProgramType"]] += 1
            counts[dst["m_GpuProgramType"]] += 1
            shader = dst["m_BlobIndex"]
            if not (0 <= shader < len(programs) and 0 <= params < len(programs)):
                raise ValueError("Bad Metal program or parameter reference")
            if shader not in slots:
                blob = parse_program(programs[shader])
                if blob["type"] != dst["m_GpuProgramType"]:
                    raise ValueError("Metal program stage disagrees with pass")
                code = blob["code"]
                if src["m_BlobIndex"] in selected.layer_programs and b"render_target_array_index" not in code:
                    raise ValueError("Missing Metal vertex array layer output")
                slots[shader] = set()
                occupied = set()
                for prefix, register, space, target in inject.METAL_SLOT.findall(code):
                    kind, slot = inject.BINDING_KIND[prefix, space], int(target)
                    if (space, slot) in occupied:
                        raise ValueError("Overlapping Metal arguments")
                    occupied.add((space, slot))
                    if kind == 3:
                        # SetRandomWriteTarget(N) binds directly to fragment slot N.
                        # It has no property entry in a serialized parameter table.
                        if blob["type"] != metalsub.METAL["PS"] or slot != int(register) or slot >= 8:
                            raise ValueError("Unbound graphics random write target")
                    else:
                        slots[shader].add((kind, slot))
            if params not in param_slots:
                table = merge(common, parse_params(programs[params]))
                if any(b["kind"] == 4 for b in table["bindings"]):
                    raise ValueError("Metal cannot bind a standalone Unity inline sampler")
                for group in table["groups"]:
                    if layout._custom(group["name"]) and layout._scalars(group["params"]):
                        raise ValueError(f"{group['name']} still has scalar/float3 overlap")
                param_slots[params] = {(b["kind"], b["index"]) for b in table["bindings"]}
                param_slots[params].update((4, b["extra"]) for b in table["bindings"] if b["kind"] == 0)
            missing = slots[shader] - param_slots[params]
            if missing:
                raise ValueError(f"{tree['m_ParsedForm']['m_Name']} program {shader} missing {missing}")
    return counts
