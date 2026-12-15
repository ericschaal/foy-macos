"""Give a masked volume image effect a defined result outside its volume.

Graphics.Blit supplies its source as _MainTex. A fresh destination can contain
anything where the fragment discards. Accept only an unblended, single-pass
screen blit whose entire result is source.rgb * volume.a + volume.rgb and
opaque alpha. Preserve the source RGBA for those lanes in Metal compiler input.
"""
from capabilities import GRAPHICS, signature_fields
from compute_shader.rdef import params_from_common
from compute_shader.unityblob import parse_params
from dxbc_rdef import chunks
from metalsub import PS_TYPES, VS_TYPES
from point_storage import compiler_input, instructions, opcode, _records
from xlate_all import bytecode


# SM4/5 operand tokens. The screen UV is v1.xy on both sides of the link.
TEMP, OUTPUT = 0x00100002, 0x00102002
TEMP_RGBA, TEMP_RGB, TEMP_A = 0x00100e46, 0x00100246, 0x00100ff6
UV, RESOURCE, SAMPLER = 0x00101046, 0x00107e46, 0x00106000
DISCARD, MAD, MOV, MOVC, SAMPLE, TEMPS = 13, 50, 54, 55, 69, 104
RET = (0x0100003e,)
UV_FIELD = (b"TEXCOORD", 0, 0, 3, 3, 1, 3)
POSITION = (b"SV_POSITION", 0, 1, 3, 15, 0, 0)
TARGET = (b"SV_TARGET", 0, 0, 3, 15, 0, 0)
# Straight-line float math, bitwise masks, comparisons and conditional moves.
ARITHMETIC = {0, 1, 14, 24, 25, 29, 47, 49, MAD, 51, 52, MOV, MOVC, 56, 57, 59, 60}


def _fixed(state, **values):
    return all(state[key]["val"] == value and state[key]["name"] in ("", "<noninit>")
               for key, value in values.items())


def full_overwrite(p):
    """Fixed, unblended RGBA writes without depth or stencil side effects."""
    state = p["m_State"]
    keep = {"comp": 8, "fail": 0, "pass": 0, "zFail": 0}
    return (p["m_Type"] == 0 and p["m_ProgramMask"] == GRAPHICS and
            not (p["m_Tags"]["tags"] or state["m_Tags"]["tags"] or p["m_UseName"] or
                 p["m_TextureName"] or p["m_HasInstancingVariant"] or
                 p["m_HasProceduralInstancingVariant"] or state["rtSeparateBlend"] or state["lighting"]) and
            _fixed(state, zTest=8, zWrite=0, alphaToMask=0) and
            (_fixed(state, culling=0) or _fixed(state, culling=2)) and
            _fixed(state["rtBlend0"], srcBlend=1, destBlend=0, srcBlendAlpha=1,
                   destBlendAlpha=0, blendOp=0, blendOpAlpha=0, colMask=15) and
            all(_fixed(state[key], **keep) for key in ("stencilOp", "stencilOpFront", "stencilOpBack")))


def _read(blob, stage):
    parts = chunks(bytecode(blob))
    sections = dict(parts)
    tag = b"SHDR" if b"SHDR" in sections else b"SHEX"
    if len(parts) != 3 or set(sections) != {b"ISGN", b"OSGN", tag}:
        return None
    model = stage | (0x40 if tag == b"SHDR" else 0x50)
    try:
        rows = list(instructions(sections[tag], model))
    except ValueError:
        # Extended opcodes and other program models are outside this rule.
        return None
    if not rows or rows[-1] != RET or sum(opcode(row) == TEMPS for row in rows) != 1:
        return None
    at = next(i for i, row in enumerate(rows) if opcode(row) == TEMPS)
    if len(rows[at]) != 2 or not 1 <= rows[at][1] <= 4094:
        return None
    return sections, model, rows[:at], rows[at][1], rows[at + 1:-1]


def _screen_vertex(blob):
    # POSITION.xy and UV alone are used. No deformation texture, depth input,
    # clip distances, layer selection, instancing or modified UVs.
    program = _read(blob, 0x10000)
    if (not program or signature_fields(blob, b"ISGN") != ((b"POSITION", 0, 0, 3, 15, 0, 3), UV_FIELD)
            or signature_fields(blob, b"OSGN") != (POSITION, (*UV_FIELD[:-1], 12))):
        return False
    _, _, decls, _, body = program
    if [r for r in decls if opcode(r) not in (89, 106)] != [
            (0x0300005f, 0x00101032, 0), (0x0300005f, 0x00101032, 1),  # dcl_input .xy
            (0x04000067, OUTPUT | 0xf0, 0, 1), (0x03000065, OUTPUT | 0x30, 1)]:
        return False
    uv = (0x05000036, OUTPUT | 0x30, 1, UV, 1)
    if body.count(uv) != 1:
        return False
    positions = 0
    for row in body:
        if row == uv:
            continue
        if opcode(row) not in (0, MAD, MOV, 56) or len(row) < 3:
            return False
        if row[1:3] == (OUTPUT | 0xf0, 0):
            positions += 1
        elif row[1] & ~0xf0 != TEMP:
            return False
    return positions == 1


def _sample(row, bindings, dimension):
    """Match a full floating-point sample with the declared sampler."""
    if (len(row) != 9 or row[0] != 0x09000045 or row[1] != TEMP | 0xf0
            or row[5] != RESOURCE or row[7] != SAMPLER):
        return None
    texture = bindings.get(row[6])
    if not texture or texture["tex"] != dimension << 1 or texture["extra"] != row[8]:
        return None
    return texture


def _fragment(blob, textures):
    program = _read(blob, 0)
    if (not program or signature_fields(blob, b"ISGN") != (POSITION, UV_FIELD)
            or signature_fields(blob, b"OSGN") != (TARGET,)):
        return None
    sections, model, decls, count, body = program
    if [r for r in decls if opcode(r) not in (88, 89, 90, 106)] != [
            (0x03001062, 0x00101032, 1), (0x03000065, OUTPUT | 0xf0, 0)]:
        return None
    bindings = {b["index"]: b for b in textures}
    if (len(bindings) != len(textures) or sum(b["name"] == "_MainTex" for b in textures) != 1
            or len(body) < 7):
        return None
    # Require ordinary, non-MS float textures in both Unity and DXBC. A
    # comparison sampler or conflicting slot would invalidate the proof.
    samplers = {b["extra"] for b in textures}
    if (len(samplers) != len(textures) or any(not 0 <= s < 16 for s in samplers)
            or any(b["tex"] not in (4, 6) for b in textures)):
        return None
    resources = {(0x04001858 if b["tex"] == 4 else 0x04002858, 0x00107000, b["index"], 0x5555)
                 for b in textures}
    resources.update((0x0300005a, SAMPLER, s) for s in samplers)
    if sorted(r for r in decls if opcode(r) in (88, 90)) != sorted(resources):
        return None

    # Two independent samples feed the complete final RGB composite. Each
    # channel of the original source is still available at the final select.
    coords, volume, source, blend, alpha = body[-5:]
    light = _sample(volume, bindings, 3)
    image = _sample(source, bindings, 2)
    if (not light or not image or image["name"] != "_MainTex" or source[3:5] != (UV, 1)
            or volume[3] != TEMP_RGB or volume[4] >= count
            or coords != (0x05000036, TEMP | 0x30, volume[4], UV, 1)):
        return None
    src, vol = source[2], volume[2]
    if (src == vol or max(src, vol) >= count or
            blend != (0x09000032, OUTPUT | 0x70, 0, TEMP_RGB, src, TEMP_A, vol, TEMP_RGB, vol)
            or alpha != (0x05000036, OUTPUT | 0x80, 0, 0x4001, 0x3f800000)):
        return None

    # Only ordinary texture samples and temporary writes can precede this
    # composite. Keep all discard, branch and storage semantics elsewhere.
    predicate = None
    sampled_mask = False
    prefix = []
    for row in body[:-4]:
        op = opcode(row)
        if op == DISCARD:
            if (not sampled_mask or predicate is not None or len(row) != 3
                    or row[0] not in (0x0300000d, 0x0304000d)
                    or row[1] & ~0x30 != 0x0010000a or row[2] >= count):
                return None
            lane = (row[1] >> 4) & 3
            if (opcode(prefix[-1]) not in (24, 29, 49, 57)
                    or prefix[-1][1:3] != (TEMP | (0x10 << lane), row[2])):
                return None
            predicate = row
            prefix.append((0x05000036, TEMP | 0x10, count, *row[1:]))  # mov saved.x, condition
            continue
        if len(row) < 3 or row[1] & ~0xf0 != TEMP or row[2] >= count:
            return None
        if op == SAMPLE:
            if (predicate or not _sample(row, bindings, 2) or row[3:5] != (UV, 1)
                    or row[6] == source[6]):
                return None
            sampled_mask = True
        elif op not in ARITHMETIC:
            return None
        prefix.append(row)
    if not predicate:
        return None

    # Compute the existing result unconditionally into a second spare
    # register. MOVC keeps the implicit derivatives of both samples valid.
    # discard_nz selects source on true, discard_z on false.
    out = count + 1
    yes, no = (src, out) if predicate[0] & (1 << 18) else (out, src)
    return compiler_input(sections, model, [
        *decls, (0x02000068, count + 2), *prefix, volume, source,
        (blend[0], TEMP | 0x70, out, *blend[3:]),
        (alpha[0], TEMP | 0x80, out, *alpha[3:]),
        (0x09000037, OUTPUT | 0xf0, 0, 0x00100006, count, TEMP_RGBA, yes, TEMP_RGBA, no),
        RET])


def plan(tree, blobs):
    """Return Metal-only compiler inputs. A shared or ambiguous pass is ineligible."""
    parsed = tree["m_ParsedForm"]
    props = parsed.get("m_PropInfo", {}).get("m_Props", ())
    subs = parsed["m_SubShaders"]
    if (len(props) != 1 or props[0]["m_Name"] != "_MainTex" or props[0]["m_Type"] != 4
            or props[0]["m_DefTexture"]["m_TexDim"] != 2 or len(subs) != 1
            or subs[0]["m_Tags"]["tags"] or len(subs[0]["m_Passes"]) != 1):
        return {}
    p = subs[0]["m_Passes"][0]
    if not full_overwrite(p):
        return {}
    vs, ps = p["progVertex"], p["progFragment"]
    if any(sum(map(len, stage["m_PlayerSubPrograms"])) != 1 for stage in (vs, ps)):
        return {}
    vertex, fragment = list(_records(vs, VS_TYPES)), list(_records(ps, PS_TYPES))
    if (len(vertex) != 1 or len(fragment) != 1 or vertex[0][0] != fragment[0][0]
            or vertex[0][0][1] or not _screen_vertex(blobs[vertex[0][1]])):
        return {}
    _, index, param = fragment[0]
    names = {i: name for name, i in p["m_NameIndices"]}
    common = params_from_common(ps["m_CommonParameters"], names)
    slots = common["bindings"] + parse_params(blobs[param])["bindings"]
    if any(b["kind"] not in (0, 1) for b in slots):
        return {}
    result = _fragment(blobs[index], [b for b in slots if b["kind"] == 0])
    return {index: result} if result is not None else {}
