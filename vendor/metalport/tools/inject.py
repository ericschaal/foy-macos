"""Pack Unity 2022 Metal programs and their reflected resource tables."""
import collections
import re
import struct

import lz4.block
from UnityPy.enums import ShaderGpuProgramType as T

import layout
import capabilities
from compute_shader.unityblob import VERSION, parse_params, write_params
from metal_check import require_valid
from metalsub import METAL, PS_TYPES, VS_TYPES, build_metal_sub
from xlate_all import compile_program


def tname(v):
    try: return T(v).name.replace('kShaderGpuProgram', '')
    except Exception: return str(v)
BAD = ('DX11Geometry', 'DX11Hull', 'DX11Domain', 'DX11Compute')

def read_subs(tt, pi, blob):
    """Chunk 0 holds the table of (offset, length, chunk index); small shaders keep their data in chunk 0 itself."""
    offs, cls, dls = tt['offsets'][pi], tt['compressedLengths'][pi], tt['decompressedLengths'][pi]
    chunks = [lz4.block.decompress(blob[o:o+c], uncompressed_size=d) for o, c, d in zip(offs, cls, dls)]
    n = struct.unpack_from('<I', chunks[0], 0)[0]; subs = []
    for i in range(n):
        off, ln, seg = struct.unpack_from('<III', chunks[0], 4 + 12 * i)
        subs.append(chunks[seg][off:off + ln])
    return subs, len(chunks) > 1
def pack_chunks(subs, multi, limit=8 * 1024 * 1024):
    if not multi:
        head = 4 + 12 * len(subs); out = struct.pack('<I', len(subs)); off = head; body = b''
        for s in subs: out += struct.pack('<III', off, len(s), 0); off += len(s); body += s
        return [out + body]
    segs, cur, ents = [], bytearray(), []
    for s in subs:
        if cur and len(cur) + len(s) > limit: segs.append(bytes(cur)); cur = bytearray()
        ents.append((len(cur), len(s), len(segs) + 1)); cur += s
    segs.append(bytes(cur))
    table = struct.pack('<I', len(subs)) + b''.join(struct.pack('<III', *e) for e in ents)
    return [table] + segs

# HLSLcc allocates Metal slots independently for each translated program.
METAL_SLOT = re.compile(rb"\b(cb|buf|tex|sampler_s)(\d+)\s*\[\[\s*(buffer|texture|sampler)\s*\(\s*(\d+)\s*\)")
BINDING_KIND = {
    (b"tex", b"texture"): 0,
    (b"cb", b"buffer"): 1,
    (b"buf", b"buffer"): 2,
    (b"sampler_s", b"sampler"): 4,
}


def remap_metal_params(data, slots):
    """Populate Unity binding tables from HLSLcc declaration callbacks."""
    if data[:4] != struct.pack("<I", VERSION):
        raise ValueError("Expected a Unity 2022 parameter table")
    if all(reg == slot for (_, reg), slot in slots.items()):
        return data
    params = parse_params(data)
    changed = False
    for binding in params["bindings"]:
        kind, index = binding["kind"], binding["index"]
        new_index = slots.get((kind, index), index)
        binding["index"] = new_index
        changed |= new_index != index
        if kind == 0:
            sampler = binding["extra"]
            binding["extra"] = slots.get((4, sampler), sampler)
            changed |= binding["extra"] != sampler
    return write_params(params) if changed else data


def patch_shader(tt, stats, *, validate=None, map_programs=map):
    """Translate a complete shader with one layout per original program."""
    plats = tt["platforms"]
    if plats != [4]:
        raise ValueError("Expected a single Direct3D renderer")
    selected = capabilities.select(tt)
    params, plans = layout.prepare(tt, stats, omit=selected.omit)
    blob = bytes(tt["compressedBlob"])
    subs, multi = read_subs(tt, 0, blob)
    types = [struct.unpack_from("<I", s, 4)[0] if len(s) >= 8 else -1 for s in subs]
    if any(tname(t).startswith(BAD) and i not in selected.skipped_programs for i, t in enumerate(types)):
        raise ValueError("Unhandled shader stage")

    def translate(i):
        return i, compile_program(subs[i], plans.get(i, ()))

    ids = [i for i, t in enumerate(types) if t in VS_TYPES | PS_TYPES and i not in selected.skipped_programs]
    if not ids or not plans.keys() <= set(ids):
        raise ValueError("Missing or invalid graphics programs")
    compiled = dict(map_programs(translate, ids))
    for index in selected.layer_programs:
        if b"render_target_array_index" not in compiled[index].source:
            raise ValueError(f"Vertex program {index} lost its array layer output")
    (validate or require_valid)(p.source for p in compiled.values())
    users = collections.defaultdict(list)
    for sub in tt["m_ParsedForm"]["m_SubShaders"]:
        for render_pass in sub["m_Passes"]:
            if id(render_pass) in selected.omit:
                continue
            for name in ("progVertex", "progFragment"):
                stage = render_pass[name]
                for group, indices in zip(stage["m_PlayerSubPrograms"], stage["m_ParameterBlobIndices"], strict=True):
                    for entry, pidx in zip(group, indices, strict=True):
                        program = entry["m_BlobIndex"]
                        if program not in compiled or not 0 <= pidx < len(subs):
                            raise ValueError("Bad shader or parameter reference")
                        if program not in users[pidx]:
                            users[pidx].append(program)
    new = [build_metal_sub(s, compiled[i].source, point_size=compiled[i].point_size)
           if i in compiled else params.get(i, s)
           for i, s in enumerate(subs)]
    metal_params = {}
    for pidx, programs in users.items():
        for program in programs:
            data = remap_metal_params(new[pidx], compiled[program].bindings)
            if data != new[pidx]:
                metal_params[pidx, program] = len(new)
                new.append(data)
    stats["metal_parameter_tables_rebound"] += len(metal_params)
    # Keep D3D blob indices intact. A Metal table without geometry can have a
    # different ordering, including when both passes share one DXBC program.
    retained = (sorted(compiled.keys() | users.keys() | set(metal_params.values()))
                if selected.omit else range(len(new)))
    metal_index = {old: i for i, old in enumerate(retained)}
    for group in tt["m_ParsedForm"]["m_SubShaders"]:
        for render_pass in group["m_Passes"]:
            if id(render_pass) in selected.omit:
                stats["geometry_alternatives"] += 1
                continue
            for name, kind in (("progVertex", METAL["VS"]), ("progFragment", METAL["PS"])):
                stage = render_pass[name]
                for entries, indices in zip(stage["m_PlayerSubPrograms"], stage["m_ParameterBlobIndices"], strict=True):
                    new_indices = [metal_index[metal_params.get((q, e["m_BlobIndex"]), q)]
                                   for e, q in zip(entries, indices, strict=True)]
                    indices.extend(new_indices)
                    entries.extend([dict(e, m_GpuProgramType=kind, m_BlobIndex=metal_index[e["m_BlobIndex"]])
                                    for e in entries])
                    stats["entries_added"] += len(new_indices)
    raws = pack_chunks([new[i] for i in retained], multi)
    mode = "default" if selected.omit else "high_compression"
    compressed = [lz4.block.compress(r, store_size=False, mode=mode, compression=9) for r in raws]
    offsets = []
    output = bytearray(blob)
    for chunk in compressed:
        offsets.append(len(output))
        output.extend(chunk)
    tt["platforms"].append(14)
    tt["offsets"].append(offsets)
    tt["compressedLengths"].append(list(map(len, compressed)))
    tt["decompressedLengths"].append(list(map(len, raws)))
    tt["stageCounts"].append(tt["stageCounts"][0])
    tt["compressedBlob"] = bytes(output)
    stats["shaders_patched"] += 1
    stats["subprograms_metal"] += len(compiled)
    return True
