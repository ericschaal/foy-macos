"""Lower inputless point draws with storage writes for Unity's Metal backend.

Unity's random-write API binds graphics UAVs to the fragment stage on Metal.
In D3D11.1 a vertex program can perform the same store. Only move deterministic
stores when position is constant, no vertex or instance data participates,
and the fragment is an independent constant color. Unknown cases fail closed.
Work on compiler inputs. Both original D3D programs remain intact.
"""
from dataclasses import dataclass
import math
import struct

from capabilities import signature
from compute_shader.rdef import merge, params_from_common
from compute_shader.unityblob import parse_params, write_params
from dxbc_rdef import chunks, parse_decls
from metalsub import PS_TYPES, VS_TYPES
from xlate_all import bytecode

# D3D11 tokenized program format. One fixed position and one constant color.
MOV, RET = 54, 62
CBUFFER, OUTPUT, OUTPUT_SIV, TEMPS, GLOBAL_FLAGS = 89, 101, 103, 104, 106
RW_STRUCTURED, STORE_STRUCTURED = 158, 168
BREAK, BREAKC, ENDLOOP, LOOP = 2, 3, 22, 48
CONTROL = {BREAK, BREAKC, ENDLOOP, LOOP}
# One temporary destination, with no atomics, memory reads or derivatives.
ALU = {0, 1, 14, 15, 16, 17, 24, 27, 28, 29, 30, 32, 33, 34, 35, 39,
       40, 41, 42, 43, 49, 50, 51, 52, MOV, 55, 56, 57, 59, 60, 79, 80,
       82, 83, 84, 85, 86, 87}


def instructions(code, version):
    if len(code) < 8 or len(code) % 4:
        raise ValueError("Malformed SM5 program")
    words = struct.unpack(f"<{len(code)//4}I", code)
    if words[:2] != (version, len(words)):
        raise ValueError("Unexpected SM5 stage or length")
    i = 2
    while i < len(words):
        length = (words[i] >> 24) & 127
        if not length or i + length > len(words) or words[i] >> 31:
            raise ValueError("Unsupported instruction in point draw")
        yield words[i:i+length]
        i += length


def opcode(row):
    return row[0] & 0x7ff


def constant_output(decl, move, system_value):
    expected = (0x04000067, 0x001020f2, 0, 1) if system_value else (0x03000065, 0x001020f2, 0)
    if decl != expected or len(move) != 8 or move[:4] != (0x08000036, 0x001020f2, 0, 0x4002):
        raise ValueError("Expected a single, complete immediate output")
    if system_value:
        x, y, z, w = struct.unpack("<4f", struct.pack("<4I", *move[4:]))
        if not (math.isfinite(w) and abs(x) < w and abs(y) < w and 0 <= z <= w):
            raise ValueError("The constant position must lie inside the clip volume")


def compiler_input(original, version, rows):
    words = [word for row in rows for word in row]
    program = struct.pack(f"<{2 + len(words)}I", version, 2 + len(words), *words)
    # Keep signatures and rebuild the instruction section. The D3D checksum,
    # reflection, feature and statistics chunks do not describe the new IR.
    tag = b"SHDR" if b"SHDR" in original else b"SHEX"
    sections = [(name, original[name]) for name in (b"ISGN", b"OSGN")] + [(tag, program)]
    offsets, body = [], bytearray()
    start = 32 + 4 * len(sections)
    for tag, data in sections:
        offsets.append(start + len(body))
        body.extend(tag + struct.pack("<I", len(data)) + data)
        body.extend(bytes(-len(data) % 4))
    return (b"DXBC" + bytes(16) +
            struct.pack("<6I", 1, start + len(body), len(sections), *offsets) + body)


def lower_pair(vertex, fragment):
    """Split the two stages before HLSLcc decodes them. Keep stores in order."""
    if (signature(vertex, b"ISGN") or signature(fragment, b"ISGN") or
            signature(vertex, b"OSGN") != {(b"SV_POSITION", 0, 1, 3, 15)} or
            signature(fragment, b"OSGN") != {(b"SV_TARGET", 0, 0, 3, 15)}):
        raise ValueError("Unsupported interface for a vertex storage write")
    vs = dict(chunks(bytecode(vertex)))
    ps = dict(chunks(bytecode(fragment)))
    a = list(instructions(vs[b"SHEX"], 0x10050))
    b = list(instructions(ps[b"SHEX"], 0x50))
    if (len(a) < 5 or [opcode(row) for row in b] != [GLOBAL_FLAGS, OUTPUT, MOV, RET]
            or a[0] != b[0] or a[-1] != b[-1] or a[-1] != (0x0100003e,)):
        raise ValueError("Point draw requires a constant fragment and matching shader flags")
    output, resources, temps, body = [], [], [], []
    writable = {reg for _, kind, _, _, _, reg, _, _ in parse_decls(vs[b"SHEX"])[-1] if kind == 6}
    if not writable or max(writable) >= 8:
        raise ValueError("Unsupported Metal random write target")
    stored = set()
    for row in a[1:-2]:
        op = opcode(row)
        if op == OUTPUT_SIV and not body:
            output.append(row)
        elif op in (CBUFFER, RW_STRUCTURED) and not body:
            resources.append(row)
        elif op == TEMPS and not body:
            temps.append(row)
        elif op == STORE_STRUCTURED:
            if len(row) < 4 or (row[1] >> 12) != 0x11e:
                raise ValueError("Unsupported storage destination")
            stored.add(row[2])
            body.append(row)
        elif op in CONTROL or (op in ALU and len(row) > 1 and (row[1] >> 12) & 255 == 0):
            body.append(row)
        else:
            raise ValueError(f"Unsupported point draw instruction {op}")
    if len(output) != 1 or stored != writable:
        raise ValueError("Missing position or unverified storage access")
    constant_output(output[0], a[-2], True)
    constant_output(b[1], b[-2], False)
    return (compiler_input(vs, 0x10050, [a[0], *output, *a[-2:]]),
            compiler_input(ps, 0x50, [b[0], *resources, b[1], *temps, *body, *b[-2:]]))


@dataclass(frozen=True)
class Stage:
    program: bytes
    constants: int | None
    parameters: bytes | None


def has_vertex_storage(blob):
    # SFI0 bit 2 is D3D_SHADER_REQUIRES_UAVS_AT_EVERY_STAGE. Check the
    # declarations as well for compilers that omitted optional feature data.
    code = dict(chunks(bytecode(blob)))
    feature = code.get(b"SFI0")
    if feature and struct.unpack_from("<Q", feature)[0] & 4:
        return True
    if b"SHEX" not in code or struct.unpack_from("<I", code[b"ISGN"])[0]:
        return False
    return any(kind in (4, 6, 8, 11) for _, kind, *_ in parse_decls(code[b"SHEX"])[-1])


def _records(stage, types):
    for tier, (entries, indices) in enumerate(zip(stage["m_PlayerSubPrograms"],
                                                stage["m_ParameterBlobIndices"], strict=True)):
        for item, q in zip(entries, indices, strict=True):
            if item["m_GpuProgramType"] in types:
                yield (tier, tuple(item.get("m_KeywordIndices", ()))), item["m_BlobIndex"], q


def plan(tree, blobs, tables, omit):
    """Reject shared programs if their uses disagree on which stage owns a write."""
    moved = {}
    ordinary = set()
    for sub in tree["m_ParsedForm"]["m_SubShaders"]:
        for rp in sub["m_Passes"]:
            if id(rp) in omit:
                continue
            vs, ps = rp["progVertex"], rp["progFragment"]
            vertices, fragments = list(_records(vs, VS_TYPES)), list(_records(ps, PS_TYPES))
            writes = {v for _, v, _ in vertices if has_vertex_storage(blobs[v])}
            if not writes:
                ordinary.update(i for _, i, _ in vertices + fragments)
                continue
            if ([key for key, _, _ in vertices] != [key for key, _, _ in fragments]
                    or len(writes) != len({v for _, v, _ in vertices})):
                raise ValueError("Ambiguous random-write stage pairing")
            names = {i: name for name, i in rp["m_NameIndices"]}
            common = params_from_common(vs["m_CommonParameters"], names)
            if any(ps["m_CommonParameters"].values()):
                raise ValueError("Unexpected shared parameters on constant fragment")
            for (_, v, vp), (_, f, fp) in zip(vertices, fragments, strict=True):
                vertex, fragment = lower_pair(blobs[v], blobs[f])
                src = parse_params(tables.get(vp, blobs[vp]))
                dst = parse_params(tables.get(fp, blobs[fp]))
                if dst["bindings"] or any(g["name"] or g["params"] or g["structs"] for g in dst["groups"]):
                    raise ValueError("Unexpected parameters on constant fragment")
                dst.update(merge(common, src))
                if any(b["kind"] != 1 for b in dst["bindings"]):
                    raise ValueError("Expected only uniform inputs before moving the write")
                for index, stage in ((v, Stage(vertex, None, None)),
                                     (f, Stage(fragment, v, write_params(dst)))):
                    if moved.setdefault(index, stage) != stage:
                        raise ValueError("Incompatible point draw variants")
    if moved.keys() & ordinary:
        raise ValueError("A storage program is shared with an unrelated pass")
    return moved
