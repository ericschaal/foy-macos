#!/usr/bin/env python3
"""Build a read-only source overlay, then extract the actual packed MSL for validation."""
import collections
import gc
import hashlib
import json
from pathlib import Path
import struct
import sys
from unittest.mock import patch

from translate import ROOT, BUILD, DATA

sys.path.insert(0, str(ROOT))
import UnityPy
import compute_support
import inject
import metalsub
import bindings
from metal_check import atomic_write
from probe_metalport import recover_counters

STAGE = BUILD / "staged"
MSL = BUILD / "msl"


def register(sources, code, kind):
    digest = hashlib.sha256(code).hexdigest()
    if digest in sources:
        if sources[digest] != kind:
            raise RuntimeError(f"Conflicting stage for {digest}")
    else:
        atomic_write(MSL / (digest + ".metal"), code)
        sources[digest] = kind
    return digest


def compute(tree):
    fixed_dxbc = compute_support.C.fixed_dxbc

    def restore(variant, descriptor):
        return recover_counters(fixed_dxbc(variant, descriptor), compute_support.C.R)

    with patch.object(compute_support.C, "fixed_dxbc", restore):
        return compute_support.convert(tree)


def entries(tree):
    rows = collections.Counter()
    for sub in tree["m_ParsedForm"]["m_SubShaders"]:
        for render_pass in sub["m_Passes"]:
            for stage in ("progVertex", "progFragment"):
                st = render_pass[stage]
                for group, params in zip(st["m_PlayerSubPrograms"], st["m_ParameterBlobIndices"], strict=True):
                    for entry, _ in zip(group, params, strict=True):
                        rows[entry["m_GpuProgramType"]] += 1
    return rows


def packed_programs(obj, sources, stats):
    tree = obj.read_typetree()
    hashes = []
    if obj.type.name == "ComputeShader":
        if not compute_support.info(tree)["metal"]:
            raise RuntimeError(f"No Metal payload on compute object {obj.path_id}")
        old = list(compute_support.descriptors(tree))
        new = list(compute_support.descriptors(tree, compute_support.C.METAL_RENDERER))
        for src, dst in zip(old, new, strict=True):
            if src[1:4] != dst[1:4] or src[-1]["threadGroupSize"] != dst[-1]["threadGroupSize"]:
                raise RuntimeError(f"Compute variant mismatch on {obj.path_id}")
            src_kernel = tree["variants"][src[0]]["kernels"][src[1]]
            dst_kernel = tree["variants"][dst[0]]["kernels"][dst[1]]
            if any(src_kernel[key] != dst_kernel[key] for key in src_kernel if key != src[2]):
                raise RuntimeError(f"Compute kernel metadata changed on {obj.path_id}")
            hashes.append(register(sources, bytes(dst[-1]["code"][20:]), "compute"))
        stats["compute_programs"] += len(new)
        stats["compute_assets"] += 1
    else:
        slots = tree["platforms"].index(14)
        programs, _ = inject.read_subs(tree, slots, bytes(tree["compressedBlob"]))
        counts = bindings.validate_stage_bindings(tree, programs)
        if (counts[23] != counts[15] + counts[16] or counts[24] != counts[17] + counts[18]
                or not counts[23] + counts[24]):
            raise RuntimeError(f"Graphics stage count mismatch on {obj.path_id}: {counts}")
        stats["vertex_entries"] += counts[23]
        stats["fragment_entries"] += counts[24]
        for blob in programs:
            tag = struct.unpack_from("<I", blob, 4)[0] if len(blob) >= 8 else -1
            if tag in (15, 16, 17, 18) and b"DXBC" in blob:
                raise ValueError(f"Untranslated data in Metal program {obj.path_id}")
            if tag not in (23, 24):
                continue
            _, _, body, _, _ = metalsub.split(blob)
            if (not body.startswith(struct.pack("<I", 0xf00dcafe)) or
                    body[48:60] != b"xlatMtlMain\x00" or body[-1:] != b"\x00"):
                raise ValueError(f"Incorrect Metal code header on {obj.path_id}")
            hashes.append(register(sources, body[60:-1], "vertex" if tag == 23 else "fragment"))
        stats["graphics_assets"] += 1
    return hashes


def append_asset(path, index, sources):
    before = UnityPy.load(str(DATA / path))
    data = bytearray((DATA / path).read_bytes())
    original_sha = hashlib.sha256(data).hexdigest()
    header = before.file.header
    if header.version != 22 or header.endian != "<" or header.file_size != len(data):
        raise ValueError(f"{path} has an unexpected serialized format")
    stats = collections.Counter()
    modified = {}
    preserved = {}
    for row in index:
        pid = row["path_id"]
        obj = before.file.objects[pid]
        if obj.type.name != row["kind"]:
            raise ValueError(f"Index is stale on {path}, {pid}")
        if path == "Resources/unity_builtin_extra" and pid == 15312:
            preserved[pid] = "VR geometry stage"
            continue
        tree = obj.read_typetree()
        if row["kind"] == "Shader":
            if not row["programs"] and not entries(tree):
                preserved[pid] = "Empty shader"
                continue
            bindings.expand_shared_resources(tree, stats)
            if not inject.patch_shader(tree, stats):
                raise RuntimeError(f"{path}, {pid}, {row['name']} incomplete. Stats {stats}")
        else:
            tree = compute(tree)
        # Generate only the replacement object's bytes. Never serialize the whole file.
        payload = obj.save_typetree(tree)
        key = struct.pack("<qqI", pid, obj.byte_start - header.data_offset, obj.byte_size)
        at = data.find(key, 0, header.data_offset)
        if at < 0 or data.find(key, at+1, header.data_offset) >= 0:
            raise ValueError(f"Ambiguous object table entry for {path}, {pid}")
        data.extend(b"\x00" * (-(len(data) - header.data_offset) % 8))
        struct.pack_into("<qI", data, at + 8, len(data) - header.data_offset, len(payload))
        data.extend(payload)
        modified[pid] = row["name"]
    struct.pack_into(">q", data, 24, len(data))
    atomic_write(STAGE / path, data)
    sha = hashlib.sha256(data).hexdigest()
    del data
    after = UnityPy.load(str(STAGE / path))
    if after.file.objects.keys() != before.file.objects.keys():
        raise RuntimeError(f"Object ID mismatch on {path}")
    payloads = {}
    for pid, original in before.file.objects.items():
        obj = after.file.objects[pid]
        if obj.type != original.type:
            raise RuntimeError(f"Object type mismatch on {path}, {pid}")
        if pid in modified:
            payloads[pid] = packed_programs(obj, sources, stats)
        else:
            if (obj.byte_start != original.byte_start or obj.byte_size != original.byte_size
                    or obj.get_raw_data() != original.get_raw_data()):
                raise RuntimeError(f"Unintended patch on {path}, {pid}")
            stats["unchanged_objects"] += 1
    print(path, dict(stats), flush=True)
    return dict(original_sha256=original_sha, sha256=sha, stats=stats, preserved=preserved,
                modified=modified, programs=payloads)


def main():
    failures = json.loads((BUILD / "translation-failures.json").read_text())
    if failures:
        raise RuntimeError(f"{len(failures)} D3D programs failed translation")
    index = json.loads((BUILD / "index.json").read_text())
    sources, files = {}, {}
    # Validation is a separate step, run against MSL extracted after serialization.
    # Staged output is never published until every unique MSL digest passes.
    with patch.object(inject, "require_valid", lambda _: None), \
            patch.object(compute_support, "require_valid", lambda _: None):
        for path, rows in index.items():
            print("Staging", path, flush=True)
            files[path] = append_asset(path, rows, sources)
            gc.collect()
    atomic_write(BUILD / "staging.json", json.dumps(files, indent=2).encode())
    atomic_write(MSL / "sources.json", json.dumps(sources, indent=2).encode())
    print("Distinct packed sources", collections.Counter(sources.values()))


if __name__ == "__main__":
    main()
