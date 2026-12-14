"""Package the stripped and VR shaders and verify the resulting Metal bindings."""
from collections import Counter

import lz4.block

import inject
import metalsub
from xlate_all import compile_program
from compute_shader.rdef import params_from_common
from compute_shader.unityblob import parse_params, parse_program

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


def patch_vr_blit(tree, stats, validate):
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
        code = compile_program(blobs[index]).source
        validate([code])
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
