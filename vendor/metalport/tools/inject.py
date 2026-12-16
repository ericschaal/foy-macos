"""Pack Unity 2022 Metal programs and their reflected resource tables."""
import collections
from dataclasses import dataclass
import re
import struct

import lz4.block
from UnityPy.enums import ShaderGpuProgramType as T

import layout
import capabilities
import point_storage
import volume_blit
from compute_shader.unityblob import VERSION, parse_params, write_params
from metal_check import require_valid
from metalsub import METAL, PS_TYPES, VS_TYPES, build_metal_sub, named_source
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
METAL_SLOT = re.compile(rb"\b(cb|buf|tex|uav|sampler_s)(\d+)\s*\[\[\s*(buffer|texture|sampler)\s*\(\s*(\d+)\s*\)")
BINDING_KIND = {
    (b"tex", b"texture"): 0,
    (b"cb", b"buffer"): 1,
    (b"buf", b"buffer"): 2,
    (b"uav", b"buffer"): 3,
    (b"uav", b"texture"): 3,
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


def sampler_variants(subs, users):
    """Specialize reused vertex or fragment bytecode for each inline sampler layout."""
    jobs, variants, uses = {}, {}, {}
    next_index = len(subs)
    for q, programs in users.items():
        bindings = parse_params(subs[q])["bindings"]
        dynamic = {b["extra"] for b in bindings if b["kind"] == 0 and b["extra"] >= 0}
        inline = tuple(sorted((b["index"], b["extra"]) for b in bindings if b["kind"] == 4))
        if any(slot in dynamic for slot, _ in inline):
            raise ValueError(f"Inline and texture-bound samplers overlap in table {q}")
        for program in programs:
            # The first layout keeps the original index. Additional layouts
            # exist only in the Metal table, leaving D3D references untouched.
            key = program, inline
            if key not in jobs:
                target = program
                if program in variants:
                    target = next_index
                    next_index += 1
                jobs[key] = target
                variants[target] = key
                uses.setdefault(program, {})
            uses[program][q] = jobs[key]
    return variants, uses


@dataclass(frozen=True)
class GraphicsInput:
    source: int
    vertex: bool
    program: bytes
    moves: tuple
    samplers: tuple


@dataclass(frozen=True)
class ShaderPlan:
    programs: dict[int, GraphicsInput]
    selection: capabilities.Selection
    parameters: dict[int, bytes]
    blobs: list[bytes]
    multi: bool
    users: dict[int, list[int]]
    uses: dict[int, dict[int, int]]
    points: dict[int, point_storage.Stage]
    extra: int


def plan_shader(tt, stats):
    """Expand shared tables in the working tree, then resolve all compiler inputs."""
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

    ids = [i for i, t in enumerate(types) if t in VS_TYPES | PS_TYPES and i not in selected.skipped_programs]
    if not ids or not plans.keys() <= set(ids):
        raise ValueError("Missing or invalid graphics programs")
    allowed = set(ids)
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
                        if program not in allowed or not 0 <= pidx < len(subs):
                            raise ValueError("Bad shader or parameter reference")
                        if program not in users[pidx]:
                            users[pidx].append(program)
    variants, uses = sampler_variants(subs, users)
    points = point_storage.plan(tt, subs, params, selected.omit)
    if points:
        stats["point_storage_fragments"] += sum(p.constants is not None for p in points.values())
    blits = volume_blit.plan(tt, subs)
    if blits:
        stats["preserved_blit_fragments"] += len(blits)
    for i in ids:
        variants.setdefault(i, (i, ()))

    programs = {}
    for i, (source, samplers) in variants.items():
        stage = points.get(source)
        dx = stage.program if stage else blits.get(source, subs[source])
        moves = plans.get(stage.constants if stage else source, ())
        programs[i] = GraphicsInput(source, types[source] in VS_TYPES, dx, tuple(moves), samplers)
    return ShaderPlan(programs, selected, params, subs, multi, users, uses, points, len(variants) - len(ids))


def patch_shader(tt, stats, *, validate=None, map_programs=map, symbols=False, compiler=compile_program):
    """Translate a shader using each program's constant layout and sampler variants."""
    plan = plan_shader(tt, stats)
    selected, subs = plan.selection, plan.blobs
    users, uses = plan.users, plan.uses

    def translate(i):
        request = plan.programs[i]
        result = compiler(request.program, request.moves, request.samplers)
        for (kind, reg), slot in result.bindings.items():
            if kind == 3 and (request.vertex or reg != slot or slot >= 8):
                raise ValueError("Metal random write targets require matching fragment slots")
        if request.source in selected.layer_programs and b"render_target_array_index" not in result.source:
            raise ValueError(f"Vertex program {request.source} lost its array layer output")
        return i, result

    compiled = dict(map_programs(translate, plan.programs))
    sources = {i: (named_source(p.source, plan.programs[i].vertex) if symbols else p.source)
               for i, p in compiled.items()}
    (validate or require_valid)(sources.values())
    new = [plan.parameters.get(i, s) for i, s in enumerate(subs)]
    new.extend([None] * plan.extra)
    for i, result in compiled.items():
        source = plan.programs[i].source
        new[i] = build_metal_sub(subs[source], sources[i], point_size=result.point_size)
    metal_params = {}
    for pidx, programs in users.items():
        for program in programs:
            stage = plan.points.get(program)
            table = stage.parameters if stage and stage.parameters is not None else new[pidx]
            data = remap_metal_params(table, compiled[uses[program][pidx]].bindings)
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
                    targets = [uses[e["m_BlobIndex"]][q] for e, q in zip(entries, indices, strict=True)]
                    new_indices = [metal_index[metal_params.get((q, e["m_BlobIndex"]), q)]
                                   for e, q in zip(entries, indices, strict=True)]
                    indices.extend(new_indices)
                    entries.extend([dict(e, m_GpuProgramType=kind, m_BlobIndex=metal_index[target])
                                    for e, target in zip(entries, targets, strict=True)])
                    stats["entries_added"] += len(new_indices)
    raws = pack_chunks([new[i] for i in retained], plan.multi)
    mode = "default" if selected.omit else "high_compression"
    compressed = [lz4.block.compress(r, store_size=False, mode=mode, compression=9) for r in raws]
    offsets = []
    output = bytearray(tt["compressedBlob"])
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
