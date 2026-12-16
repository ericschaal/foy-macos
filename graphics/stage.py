#!/usr/bin/env python3
"""Build a read-only source overlay, then extract the actual packed MSL for validation."""
import collections
import gc
import hashlib
import json
from pathlib import Path
import struct
from concurrent.futures import ThreadPoolExecutor
import os

from translate import BUILD, DATA
from cache_guard import asset_name, check_cache, matches

import UnityPy
import compute_support
import inject
import metalsub
import bindings
import targets
from metal_check import atomic_write
from xlate_all import compile_program

STAGE = BUILD / "staged"
MSL = BUILD / "msl"


class ProgramInventory:
    """Index the verified entry point while its packed source is in memory."""

    def __init__(self, directory=MSL):
        self.directory = directory
        self.stages = {}
        self.symbols = {}

    def register(self, code, kind, *, entry=None, shader=None):
        digest = hashlib.sha256(code).hexdigest()
        if digest not in self.stages:
            if self.directory is not None:
                path = self.directory / (digest + ".metal")
                if not matches(path, code, digest):
                    atomic_write(path, code)
            self.stages[digest] = kind
        elif self.stages[digest] != kind:
            raise RuntimeError(f"Conflicting stage for {digest}")
        if kind != "compute":
            symbol = entry.decode("ascii")
            record = self.symbols.setdefault(symbol, dict(sha256=digest, shaders=[]))
            if record["sha256"] != digest:
                raise ValueError(f"Metal entry point collision for {symbol}")
            if shader not in record["shaders"]:
                record["shaders"].append(shader)
        return digest


def packed_programs(obj, sources, stats, name):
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
            hashes.append(sources.register(bytes(dst[-1]["code"][20:]), "compute"))
        stats["compute_programs"] += len(new)
        stats["compute_assets"] += 1
    else:
        slots = tree["platforms"].index(14)
        programs, _ = inject.read_subs(tree, slots, bytes(tree["compressedBlob"]))
        counts = bindings.validate_stage_bindings(tree, programs)
        if targets.marked(tree) != targets.eligible(tree, programs):
            raise RuntimeError(f"Unverified color-target capability on {obj.path_id}")
        if not programs and not counts and not any(bindings.pass_stages(tree)):
            stats["stripped_shader_tables"] += 1
            return []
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
            code = body[60:-1]
            entry = metalsub.entry_name(code, tag == 23)
            if (not body.startswith(struct.pack("<I", 0xf00dcafe)) or entry == metalsub.ENTRY or
                    body[48:60] != entry + b"\x00" or body[-1:] != b"\x00"):
                raise ValueError(f"Incorrect Metal code header on {obj.path_id}")
            hashes.append(sources.register(code, "vertex" if tag == 23 else "fragment", entry=entry, shader=name))
        stats["graphics_assets"] += 1
    return hashes


def append_asset(path, index, sources, pool, *, source=DATA, destination=STAGE,
                 graphics=compile_program, compute=compute_support.compile_variant):
    """Pack one loose Unity file and independently read its Metal tables back."""
    asset_name(path)
    before = UnityPy.load(str(source / path))
    header = before.file.header
    with (source / path).open("rb") as stream:
        size = os.fstat(stream.fileno()).st_size
        if header.version != 22 or header.endian != "<" or header.file_size != size:
            raise ValueError(f"{path} has an unexpected serialized format")
        data = bytearray(size)
        if stream.readinto(data) != size or stream.read(1):
            raise ValueError(f"{path} changed size while reading")
    original_sha = hashlib.sha256(data).hexdigest()
    stats = collections.Counter()
    expected = set()

    def schedule_validation(programs):
        expected.update(hashlib.sha256(program).hexdigest() for program in programs)

    modified = {}
    preserved = {}
    for row in index:
        pid = row["path_id"]
        obj = before.file.objects[pid]
        if obj.type.name != row["kind"]:
            raise ValueError(f"Index is stale on {path}, {pid}")
        tree = obj.read_typetree()
        if row["kind"] == "Shader":
            if not row["programs"]:
                bindings.patch_empty(tree)
            elif not inject.patch_shader(tree, stats, validate=schedule_validation, map_programs=pool.map,
                                         symbols=True, compiler=graphics):
                raise RuntimeError(f"{path}, {pid}, {row['name']} incomplete. Stats {stats}")
            targets.annotate(tree, stats)
            if row.get("alternatives"):
                preserved[pid] = row["alternatives"]
        else:
            tree = compute_support.convert(tree, validate=schedule_validation, compiler=compute)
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
    sha = hashlib.sha256(data).hexdigest()
    if not matches(destination / path, data, sha):
        atomic_write(destination / path, data)
    del data
    after = UnityPy.load(str(destination / path))
    if after.file.objects.keys() != before.file.objects.keys():
        raise RuntimeError(f"Object ID mismatch on {path}")
    payloads = {}
    for pid, original in before.file.objects.items():
        obj = after.file.objects[pid]
        if obj.type != original.type:
            raise RuntimeError(f"Object type mismatch on {path}, {pid}")
        if pid in modified:
            payloads[pid] = packed_programs(obj, sources, stats, modified[pid])
        else:
            if (obj.byte_start != original.byte_start or obj.byte_size != original.byte_size
                    or obj.get_raw_data() != original.get_raw_data()):
                raise RuntimeError(f"Unintended patch on {path}, {pid}")
            stats["unchanged_objects"] += 1
    if {digest for digests in payloads.values() for digest in digests} != expected:
        raise RuntimeError(f"MSL changed between translation and serialized readback on {path}")
    print(path, dict(stats), flush=True)
    return dict(original_sha256=original_sha, sha256=sha, stats=stats, preserved=preserved,
                modified=modified, programs=payloads)


def main():
    check_cache(BUILD, ("staged", "msl", "cache", "bin"))
    index = json.loads((BUILD / "index.json").read_text())
    sources, files = ProgramInventory(), {}
    # Validation is a separate step, run against MSL extracted after serialization.
    # Staged output is never published until every unique MSL digest passes.
    with ThreadPoolExecutor(max_workers=min(8, os.cpu_count() or 4)) as pool:
        for path, rows in index.items():
            print("Staging", path, flush=True)
            files[path] = append_asset(path, rows, sources, pool)
            gc.collect()
    atomic_write(BUILD / "symbols.json", json.dumps(sources.symbols, sort_keys=True, indent=2).encode())
    atomic_write(BUILD / "staging.json", json.dumps(files, indent=2).encode())
    atomic_write(MSL / "sources.json", json.dumps(sources.stages, indent=2).encode())
    print("Distinct packed sources", collections.Counter(sources.stages.values()))


if __name__ == "__main__":
    main()
