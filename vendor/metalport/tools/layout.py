"""Plan Unity 2022 D3D-to-Metal constant locations before translating bytecode.

The same pass can share a constant buffer across vertex and fragment programs.
All programs using a parameter table must agree on its serialized offsets. All
uses of a DXBC blob must agree on which original constant reads to relocate.
"""
from collections import Counter, defaultdict
from copy import deepcopy

import lz4.block

from compute_shader.rdef import params_from_common
from compute_shader.unityblob import parse_params, write_params
from metalsub import PS_TYPES, VS_TYPES


def _custom(name):
    # Unity's native uploader owns the layouts of UnityPerCamera, UnityLighting,
    # UnityInstancing_* and the other engine buffers. The unnamed group contains
    # loose parameters without a constant buffer binding.
    return bool(name) and not name.lower().startswith("unity")


def _groups(table):
    groups = {}
    for group in table["groups"]:
        name = group["name"]
        if _custom(name):
            if name in groups:
                raise ValueError(f"Duplicate constant buffer {name}")
            groups[name] = group
    return groups


def _occupied(group):
    """Reserve both D3D locations and the full Metal write footprint."""
    for p in group["params"]:
        start = p["index"]
        if start < 0 or start % 4:
            raise ValueError(f"Unaligned constant {p['name']}")
        if p["arraySize"] or p["isMatrix"]:
            registers = max(1, p["arraySize"]) * max(1, p["rows"])
            size = 16 * registers
        else:
            size = 16 if p["cols"] == 3 else 4 * p["cols"]
        yield from range(start // 16, (start + size + 15) // 16)
    for record in group["structs"]:
        start = record["index"]
        stride = (record["structSize"] + 15) // 16
        yield from range(start // 16, start // 16 + stride * max(1, record["arraySize"]))


def _scalars(fields):
    # A three-component vector can overwrite a scalar at its trailing address.
    # The vector need not start on a register boundary.
    ends = {p["index"] + 12 for p in fields
            if p["cols"] == 3 and p["rows"] == 1 and not p["arraySize"]}
    return [p for p in fields if p["index"] in ends
            and p["rows"] == p["cols"] == 1 and not p["arraySize"]]


def _entries(stage):
    for group, indices in zip(stage["m_PlayerSubPrograms"], stage["m_ParameterBlobIndices"], strict=True):
        for i, (entry, param) in enumerate(zip(group, indices, strict=True)):
            if entry["m_GpuProgramType"] in VS_TYPES | PS_TYPES:
                yield entry["m_BlobIndex"], indices, i, param


def _slot(bindings, name):
    cbs = [b for b in bindings if b["kind"] == 1]
    matches = [b["index"] for b in cbs if b["name"] == name]
    if len(matches) != 1 or not 0 <= matches[0] < 14 or any(
            b["index"] == matches[0] and b["name"] != name for b in cbs):
        raise ValueError(f"Missing or ambiguous D3D slot for {name}")
    return matches[0]


def _expand(table, groups, bindings):
    # Preserve the original D3D offsets while making all fields which require
    # relocation visible in the parameter table that will be copied for Metal.
    out = deepcopy(table)
    out["bindings"].extend(bindings)
    by_name = _groups(out)
    for common in groups:
        name = common["name"]
        if name not in by_name:
            raise ValueError(f"No per-variant constant table for {name}")
        group = by_name[name]
        fields = group["params"] + common["params"]
        if len({p["name"] for p in fields}) != len(fields):
            raise ValueError(f"Duplicate shared field in {name}")
        group["params"] = sorted(fields, key=lambda p: p["index"])
        group["size"] = max(group["size"], common["size"])
    return out


def prepare(tree, stats, *, omit=()):
    """Return updated Metal parameter bytes and DXBC constant read relocations.

    Both outputs are keyed by subprogram-table indices after shared expansion.
    Each read is (D3D constant-buffer slot, old register, old lane, new register).
    The value moves to the x component of the new register. The tree is updated
    only after all users agree. Read the D3D subprogram table *after* this call.
    """
    from inject import pack_chunks, read_subs

    if tree["platforms"] != [4]:
        raise ValueError("Expected a single D3D11 renderer")
    blobs, multi = read_subs(tree, 0, bytes(tree["compressedBlob"]))
    parsed, stages = {}, []
    occupied = defaultdict(set)
    expand = defaultdict(set)
    counts = Counter()
    for sub in tree["m_ParsedForm"]["m_SubShaders"]:
        for render_pass in sub["m_Passes"]:
            if id(render_pass) in omit:
                continue
            names = {i: n for n, i in render_pass["m_NameIndices"]}
            for kind in ("progVertex", "progFragment"):
                stage = render_pass[kind]
                entries = list(_entries(stage))
                if not entries:
                    continue
                shared = stage["m_CommonParameters"]
                common = params_from_common(shared, names)
                groups = _groups(common)
                for name, group in groups.items():
                    occupied[id(render_pass), name].update(_occupied(group))
                for shader, _, _, q in entries:
                    if not (0 <= shader < len(blobs) and 0 <= q < len(blobs)) or shader == q:
                        raise ValueError("Invalid program or parameter index")
                    if q not in parsed:
                        parsed[q] = parse_params(blobs[q])
                    variant = _groups(parsed[q])
                    for name, group in variant.items():
                        occupied[id(render_pass), name].update(_occupied(group))
                    for name, group in groups.items():
                        fields = group["params"] + variant.get(name, {}).get("params", [])
                        shared_lanes = {p["index"] + (12 if p["cols"] == 3 else 0)
                                        for p in group["params"] if p["cols"] in (1, 3)
                                        and p["rows"] == 1 and not p["arraySize"]}
                        if any(p["index"] in shared_lanes for p in _scalars(fields)):
                            expand[id(render_pass)].add(name)
                stages.append((render_pass, names, shared, common, entries))

    # Treat a reused table as one layout. A register used by another stage or
    # variant must not be assigned to an unrelated relocated scalar.
    assigned, additions, replacements, plans = {}, {}, {}, {}
    mutations = []
    for render_pass, names, shared, common, entries in stages:
        # A constexpr sampler consumes no Metal argument slot. Move shared
        # texture bindings into each variant before its remaining dynamic
        # samplers receive their compacted Metal slots. Keep D3D's sampler
        # states in the expanded D3D table for use during compilation.
        has_inline = shared["m_Samplers"] or any(
            b["kind"] == 4 for _, _, _, q in entries for b in parsed[q]["bindings"])
        moved = ([b for b in common["bindings"] if b["kind"] in (0, 2, 4)]
                 if shared["m_BufferParams"] or has_inline else [])
        groups = [g for g in common["groups"] if g["name"] in expand[id(render_pass)]]
        for group in groups:
            cb, = (c for c in shared["m_ConstantBuffers"] if names[c["m_NameIndex"]] == group["name"])
            if not cb["m_IsPartialCB"] or cb["m_StructParams"]:
                raise ValueError(f"Unsupported shared layout for {group['name']}")
            mutations.extend([(cb, "m_VectorParams", []), (cb, "m_MatrixParams", [])])
        if moved:
            mutations.extend([(shared, "m_BufferParams", []), (shared, "m_TextureParams", []),
                              (shared, "m_Samplers", [])])
            if shared["m_BufferParams"]:
                counts["shared_resource_entries"] += len(entries)
            if shared["m_Samplers"]:
                counts["shared_sampler_entries"] += len(entries)
        for shader, indices, i, q in entries:
            table = parsed[q]
            if moved or groups:
                table = _expand(table, groups, moved)
                raw = write_params(table)
                if raw not in additions:
                    additions[raw] = len(blobs)
                    blobs.append(raw)
                q = additions[raw]
                mutations.append((indices, i, q))
            remap = []
            updated = None
            if any(b["kind"] == 4 for b in table["bindings"]):
                updated = deepcopy(table)
                updated["bindings"] = [b for b in updated["bindings"] if b["kind"] != 4]
                counts["inline_sampler_entries"] += len(table["bindings"]) - len(updated["bindings"])
            for name, group in _groups(table).items():
                victims = _scalars(group["params"])
                if not victims:
                    continue
                slot = _slot(common["bindings"] + table["bindings"], name)
                if updated is None:
                    updated = deepcopy(table)
                target_group = _groups(updated)[name]
                for field in victims:
                    key = id(render_pass), name, field["name"]
                    if key not in assigned:
                        used = occupied[id(render_pass), name]
                        dest = next(r for r in range(len(used) + 1) if r not in used)
                        if dest >= 4096:
                            raise ValueError(f"Constant buffer {name} has no free Metal registers")
                        used.add(dest)
                        assigned[key] = dest
                    dest = assigned[key]
                    register, lane = divmod(field["index"] // 4, 4)
                    if register >= 4096 or field["index"] + 4 > group["size"]:
                        raise ValueError(f"Constant outside declared size of {name}")
                    remap.append((slot, register, lane, dest))
                    param, = (p for p in target_group["params"] if p["name"] == field["name"])
                    param["index"] = dest * 16
                    target_group["size"] = max(target_group["size"], (dest + 1) * 16)
                if name != "$Globals":
                    counts["named_scalar_entries"] += len(victims)
                if name == "$Globals" and q not in replacements:
                    counts["cbfix_scalars_moved"] += len(victims)
            remap.sort()
            if len({item[:3] for item in remap}) != len(remap):
                raise ValueError(f"Conflicting source lanes in program {shader}")
            if plans.setdefault(shader, remap) != remap:
                raise ValueError(f"Incompatible constant mappings for shared program {shader}")
            if updated is not None:
                raw = write_params(updated)
                if replacements.setdefault(q, raw) != raw:
                    raise ValueError(f"Incompatible constant layouts for table {q}")
    # Expanded tables leave their original slots in the Metal table for
    # index stability. Remove stale sampler descriptors there as well.
    for q, table in parsed.items():
        if q not in replacements and any(b["kind"] == 4 for b in table["bindings"]):
            bindings = [b for b in table["bindings"] if b["kind"] != 4]
            replacements[q] = write_params(dict(table, bindings=bindings))
    if additions:
        chunks = pack_chunks(blobs, multi)
        offsets, lengths, packed = [], [], bytearray()
        for chunk in chunks:
            encoded = lz4.block.compress(chunk, store_size=False)
            offsets.append(len(packed))
            lengths.append(len(encoded))
            packed.extend(encoded)
        tree.update(offsets=[offsets], compressedLengths=[lengths],
                    decompressedLengths=[[len(c) for c in chunks]], compressedBlob=bytes(packed))
        for obj, key, value in mutations:
            obj[key] = value
    if any("$Globals" in groups for groups in expand.values()):
        counts["shared_globals_assets"] += 1
    for key, value in counts.items():
        stats[key] = stats.get(key, 0) + value
    return replacements, {index: rows for index, rows in plans.items() if rows}
