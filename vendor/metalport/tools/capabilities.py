"""Select D3D passes that have a complete implementation on Metal."""
from dataclasses import dataclass, field
import struct

from dxbc_rdef import chunks
from metalsub import PS_TYPES, VS_TYPES
from xlate_all import bytecode

VERTEX, FRAGMENT, GEOMETRY = 1 << 1, 1 << 2, 1 << 3
GRAPHICS = VERTEX | FRAGMENT
GEOMETRY_TYPES = {19, 20}
LAYER = 4  # D3D_NAME_RENDER_TARGET_ARRAY_INDEX


def signature_fields(blob, tag):
    """Keep register order and read/write masks for instruction-level checks."""
    data = dict(chunks(bytecode(blob)))[tag]
    count, start = struct.unpack_from("<II", data)
    if start < 8 or start + count * 24 > len(data):
        raise ValueError("Malformed D3D shader signature")
    fields = []
    for i in range(count):
        offset, index, system, kind, register, mask, used = struct.unpack_from("<5I2B", data, start + i * 24)
        name, sep, _ = data[offset:].partition(b"\0")
        if not name or not sep or not 0 < mask <= 15:
            raise ValueError("Invalid D3D signature field")
        fields.append((name.upper(), index, system, kind, mask, register, used))
    return tuple(fields)


def signature(blob, tag):
    """Return D3D stage semantics, including the component type and declaration mask."""
    return frozenset(field[:5] for field in signature_fields(blob, tag))


def rgb_targets(blob):
    """Color outputs requiring an explicit fourth component on an RGBA target."""
    return {index for name, index, _, _, mask in signature(blob, b"OSGN")
            if name == b"SV_TARGET" and mask == 7}


def _entries(render_pass, stage, types):
    for tier, group in enumerate(render_pass[stage]["m_PlayerSubPrograms"]):
        for item in group:
            if item["m_GpuProgramType"] in types:
                yield (tier, frozenset(item["m_KeywordIndices"])), item["m_BlobIndex"]


def _interfaces(render_pass, stage, types, blobs):
    variants = {}
    for key, index in _entries(render_pass, stage, types):
        if not 0 <= index < len(blobs) or struct.unpack_from("<I", blobs[index], 4)[0] not in types:
            raise ValueError("Shader stage disagrees with its program table")
        if key in variants:
            raise ValueError("Ambiguous shader tier and keyword combination")
        variants[key] = (signature(blobs[index], b"ISGN"), signature(blobs[index], b"OSGN"), index)
    return variants


def _state(render_pass):
    # Program IDs identify compiled code, not render state.
    return ({k: v for k, v in render_pass["m_State"].items() if k != "gpuProgramID"},
            render_pass["m_Type"], render_pass["m_Tags"], render_pass["m_Name"],
            render_pass["m_UseName"], render_pass["m_TextureName"])


def _layer_alternative(fallback, direct, blobs):
    """A direct vertex layer write can replace a geometry layer-routing stage."""
    if direct["m_ProgramMask"] != GRAPHICS or _state(direct) != _state(fallback):
        return set()
    vs = _interfaces(direct, "progVertex", VS_TYPES, blobs)
    ps = _interfaces(direct, "progFragment", PS_TYPES, blobs)
    original_vs = _interfaces(fallback, "progVertex", VS_TYPES, blobs)
    geometry = _interfaces(fallback, "progGeometry", GEOMETRY_TYPES, blobs)
    original_ps = _interfaces(fallback, "progFragment", PS_TYPES, blobs)
    if not geometry or geometry.keys() != original_vs.keys() or geometry.keys() != original_ps.keys():
        return set()
    layers = set()
    for key, (inputs, outputs, _) in geometry.items():
        if key not in vs or key not in ps:
            return set()
        extra = outputs - inputs
        if not inputs <= outputs or len(extra) != 1 or next(iter(extra))[2] != LAYER:
            return set()
        if (original_vs[key][:2] != (vs[key][0], inputs) or vs[key][1] != outputs
                or ps[key][:2] != original_ps[key][:2] or not ps[key][0] <= outputs):
            return set()
        layers.add(vs[key][2])
    return layers


@dataclass
class Selection:
    # Object identities apply only to this parsed tree, never to serialized asset IDs.
    omit: set = field(default_factory=set)
    skipped_programs: set = field(default_factory=set)
    layer_programs: set = field(default_factory=set)
    alternatives: list = field(default_factory=list)


def select(tree, blobs=None):
    """Keep every supported pass. Require an alternative for each omitted pass."""
    result = Selection()
    subs = tree["m_ParsedForm"]["m_SubShaders"]
    passes = [(si, pi, p) for si, sub in enumerate(subs) for pi, p in enumerate(sub["m_Passes"])]
    unsupported = [(si, pi, p) for si, pi, p in passes if p["m_ProgramMask"] & ~GRAPHICS]
    if not unsupported:
        return result
    if blobs is None:
        from inject import read_subs
        blobs, _ = read_subs(tree, tree["platforms"].index(4), bytes(tree["compressedBlob"]))
    incomplete = {si for si, _, _ in unsupported}
    for si in sorted(incomplete):
        required = [(pi, p) for i, pi, p in unsupported if i == si]
        if any(p["m_ProgramMask"] != (GRAPHICS | GEOMETRY) for _, p in required):
            raise ValueError(f"Unsupported shader stages on subshader {si}")
        # Unity chooses one subshader at a time. Two distinct passes cannot be
        # replaced by a single pass or by pieces of different alternatives.
        for alt, sub in enumerate(subs):
            if (alt in incomplete or sub["m_Tags"] != subs[si]["m_Tags"]
                    or sub["m_LOD"] != subs[si]["m_LOD"]):
                continue
            candidates = iter(enumerate(sub["m_Passes"]))
            matches = []
            for pi, render_pass in required:
                for index, candidate in candidates:
                    layers = _layer_alternative(render_pass, candidate, blobs)
                    if layers:
                        matches.append((pi, render_pass, index, layers))
                        break
                else:
                    break
            if len(matches) != len(required):
                continue
            for pi, render_pass, index, layers in matches:
                result.alternatives.append({"geometry": [si, pi], "vertex_layer": [alt, index]})
                result.layer_programs.update(layers)
                result.omit.add(id(render_pass))
            break
        else:
            raise ValueError(f"No supported equivalent for geometry subshader {si}")
    retained = set()
    for _, _, render_pass in passes:
        dest = result.skipped_programs if id(render_pass) in result.omit else retained
        for stage, types in (("progVertex", VS_TYPES), ("progFragment", PS_TYPES),
                             ("progGeometry", GEOMETRY_TYPES)):
            dest.update(index for _, index in _entries(render_pass, stage, types))
    result.skipped_programs -= retained
    return result
