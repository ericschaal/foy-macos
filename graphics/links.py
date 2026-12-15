#!/usr/bin/env python3
"""Pair packaged stages for an optional Metal render-pipeline link test."""
import argparse
from collections import defaultdict
from functools import lru_cache
import hashlib
import json
import re
import struct
import subprocess

from translate import BUILD, ROOT
from cache_guard import asset_name, check_cache, run_report, temporary_output
import UnityPy
import bindings
import capabilities
import inject
import targets
from compute_shader.unityblob import parse_program
from metal_check import atomic_write

VARYING = re.compile(rb"(\w+)\s+\w+\s*\[\[\s*user\(\s*(\w+)\s*\)")
ATTRIBUTE = re.compile(rb"(\w+)\s+\w+\s*\[\[\s*attribute\((\d+)\)")
COLOR = re.compile(rb"(\w+)\s+\w+\s*\[\[\s*color\(xlt_remap_o\[(\d+)\]")


def writes_point_size(program):
    # Unity 2022 uses an inverted point-size flag in Metal header word 9.
    flags, = struct.unpack_from("<I", program, 36)
    return not (flags & 1)


def variants(stage, programs, cache):
    rows, keywords = [], set()
    for tier, group in enumerate(stage["m_PlayerSubPrograms"]):
        for item in group:
            if item["m_GpuProgramType"] not in (23, 24):
                continue
            index = item["m_BlobIndex"]
            if index not in cache:
                program = parse_program(programs[index])["code"]
                code = program[60:-1]
                fields = frozenset(VARYING.findall(code))
                if len(fields) != code.count(b"[[ user("):
                    raise ValueError(f"Unrecognized varying at program {index}")
                cache[index] = (fields, hashlib.sha256(code).hexdigest(), writes_point_size(program))
            keys = frozenset(item["m_KeywordIndices"])
            keywords.update(keys)
            rows.append((tier, keys, *cache[index]))
    return rows, keywords


def inventory():
    pairs, unmatched, widened, identical = defaultdict(dict), defaultdict(int), {}, set()
    for path in json.loads((BUILD / "coverage.json").read_text())["files"]:
        assets = UnityPy.load(str(BUILD / "overlay" / asset_name(path)))
        for obj in assets.file.objects.values():
            if obj.type.name != "Shader":
                continue
            tree = obj.read_typetree()
            name = tree["m_ParsedForm"]["m_Name"]
            programs, _ = inject.read_subs(tree, tree["platforms"].index(14), bytes(tree["compressedBlob"]))
            d3d, _ = inject.read_subs(tree, tree["platforms"].index(4), bytes(tree["compressedBlob"]))
            selected = capabilities.select(tree, d3d)
            shared_color = targets.marked(tree)
            if shared_color and not targets.eligible(tree, programs):
                raise ValueError("Invalid color-target capability in overlay")
            cache = {}
            for render_pass, stage in bindings.pass_stages(tree):
                if stage is not render_pass["progVertex"]:
                    continue
                vertex, vk = variants(stage, programs, cache)
                fragment, fk = variants(render_pass["progFragment"], programs, cache)
                if shared_color:
                    identical.update(digest for _, _, _, digest, _ in fragment)
                for src, _, dst, _ in bindings.pairs(render_pass, render_pass["progFragment"], selected.omit):
                    rgb_slots = capabilities.rgb_targets(d3d[src["m_BlobIndex"]])
                    if rgb_slots:
                        widened[cache[dst["m_BlobIndex"]][1]] = rgb_slots
                # Stage-specific keywords need not occur on the opposite stage.
                shared = vk & fk
                by_key = defaultdict(dict)
                for tier, keys, outputs, digest, point in vertex:
                    by_key[tier, keys & shared][outputs, point] = digest
                for tier, keys, inputs, pixel, _ in fragment:
                    candidates = by_key[tier, keys & shared]
                    if not candidates:
                        if shared_color:
                            raise ValueError(f"{name} cannot validate a shared color pass without its vertex interface")
                        unmatched[name] += 1
                    for (outputs, point), geometry in candidates.items():
                        if not inputs <= outputs:
                            raise ValueError(f"{name} has incompatible varyings on {geometry} and {pixel}")
                        pairs[name][geometry, pixel] = point
    print("Fragment entries without an exact keyword match", dict(unmatched))
    return pairs, widened, identical


def slots(digest, pattern, marker):
    data = (BUILD / "msl" / (digest + ".metal")).read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Stale MSL for {digest}")
    values = [[kind.decode(), int(i)] for kind, i in pattern.findall(data)]
    if len(values) != data.count(marker):
        raise ValueError(f"Unexpected Metal declaration in {digest}")
    return values


def requests(all_pairs):
    pairs, widened, identical = inventory()
    # Neighboring variants often share one stage. Discard its parsed interface
    # after this run so a subsequent conversion still verifies the MSL on disk.
    interface = lru_cache(maxsize=256)(slots)
    for name, candidates in pairs.items():
        # Always test every widened and shared-color output, even in a sample.
        stride = 1 if all_pairs else (len(candidates) + 31) // 32
        for i, ((vertex, fragment), point) in enumerate(candidates.items()):
            if i % stride and fragment not in widened and fragment not in identical:
                continue
            attributes = interface(vertex, ATTRIBUTE, b"[[ attribute(")
            colors = interface(fragment, COLOR, b"[[ color(")
            yield [name, vertex, fragment, attributes, colors, point]
            if fragment in identical:
                if colors != [["float4", 0], ["float4", 1]]:
                    raise ValueError("Unexpected shared color output layout")
                yield [name, vertex, fragment, attributes, colors[:1], point]
            if fragment in widened:
                for fmt in ("rgb11", "rgba8", "bgra8"):
                    outputs = [[fmt if slot in widened[fragment] else kind, slot] for kind, slot in colors]
                    yield [name, vertex, fragment, attributes, outputs, point]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--all", action="store_true", help="Link all matched interfaces without sampling")
    parser.add_argument("--prepare-only", action="store_true", help="Prepare requests without using the GPU")
    args = parser.parse_args()
    check_cache(BUILD, ("msl", "overlay"))
    jobs = list(requests(args.all))
    if not jobs:
        raise ValueError("No matching shader pairs")
    print(f"Prepared {len(jobs)} render pipeline requests", flush=True)
    atomic_write(BUILD / "link-requests.json", json.dumps(jobs).encode())
    with temporary_output(BUILD / "check-links") as binary:
        subprocess.run(["xcrun", "--sdk", "macosx", "clang", "-target", "arm64-apple-macos11.0",
                        "-fobjc-arc", "-framework", "Foundation", "-framework", "Metal",
                        str(ROOT / "graphics/links.m"), "-o", str(binary)], check=True)
    if not args.prepare_only:
        run_report(BUILD / "check-links", BUILD, BUILD / "link-report.ndjson")


if __name__ == "__main__":
    main()
