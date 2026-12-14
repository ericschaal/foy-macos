#!/usr/bin/env python3
"""Pair packaged stages for an optional Metal render-pipeline link test."""
import argparse
from collections import defaultdict
import hashlib
import json
import re
import subprocess

from translate import BUILD, ROOT
import UnityPy
import bindings
import inject
from compute_shader.unityblob import parse_program
from metal_check import atomic_write

VARYING = re.compile(rb"(\w+)\s+\w+\s*\[\[\s*user\(\s*(\w+)\s*\)")
ATTRIBUTE = re.compile(rb"(\w+)\s+\w+\s*\[\[\s*attribute\((\d+)\)")
COLOR = re.compile(rb"(\w+)\s+\w+\s*\[\[\s*color\(xlt_remap_o\[(\d+)\]")
ISLAND = ("Crest/", "Hidden/Crest/", "MegaSplat/", "GPUInstancer/", "Islander/",
          "Hidden/Volumetric", "WaterShader", "Azure[Sky]", "Skybox/", "Hidden/PostProcessing/")


def variants(stage, programs, cache):
    rows, keywords = [], set()
    for tier, group in enumerate(stage["m_PlayerSubPrograms"]):
        for item in group:
            if item["m_GpuProgramType"] not in (23, 24):
                continue
            index = item["m_BlobIndex"]
            if index not in cache:
                code = parse_program(programs[index])["code"][60:-1]
                fields = frozenset(VARYING.findall(code))
                if len(fields) != code.count(b"[[ user("):
                    raise ValueError(f"Unrecognized varying at program {index}")
                cache[index] = (fields, hashlib.sha256(code).hexdigest())
            keys = frozenset(item["m_KeywordIndices"])
            keywords.update(keys)
            rows.append((tier, keys, *cache[index]))
    return rows, keywords


def inventory():
    pairs, unmatched = defaultdict(dict), defaultdict(int)
    for path in json.loads((BUILD / "coverage.json").read_text())["files"]:
        assets = UnityPy.load(str(BUILD / "overlay" / path))
        for obj in assets.file.objects.values():
            if obj.type.name != "Shader":
                continue
            tree = obj.read_typetree()
            name = tree["m_ParsedForm"]["m_Name"]
            programs, _ = inject.read_subs(tree, tree["platforms"].index(14), bytes(tree["compressedBlob"]))
            cache = {}
            for render_pass, stage in bindings.pass_stages(tree):
                if stage is not render_pass["progVertex"]:
                    continue
                vertex, vk = variants(stage, programs, cache)
                fragment, fk = variants(render_pass["progFragment"], programs, cache)
                # Stage-specific keywords need not occur on the opposite stage.
                shared = vk & fk
                by_key = defaultdict(dict)
                for tier, keys, outputs, digest in vertex:
                    by_key[tier, keys & shared][outputs] = digest
                for tier, keys, inputs, pixel in fragment:
                    candidates = by_key[tier, keys & shared]
                    if not candidates:
                        unmatched[name] += 1
                    for outputs, geometry in candidates.items():
                        if not inputs <= outputs:
                            raise ValueError(f"{name} has incompatible varyings on {geometry} and {pixel}")
                        pairs[name][geometry, pixel] = None
    print("Fragment entries without an exact keyword match", dict(unmatched))
    return pairs


def slots(digest, pattern, marker):
    data = (BUILD / "msl" / (digest + ".metal")).read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Stale MSL for {digest}")
    values = [[kind.decode(), int(i)] for kind, i in pattern.findall(data)]
    if len(values) != data.count(marker):
        raise ValueError(f"Unexpected Metal declaration in {digest}")
    return values


def requests(all_pairs):
    for name, candidates in inventory().items():
        pairs = list(candidates)
        if not all_pairs:
            if name == "Hidden/PostProcessing/Uber":
                pairs = pairs[::100]
            elif not name.startswith(ISLAND):
                pairs = pairs[:1]
        for i, (vertex, fragment) in enumerate(pairs):
            attributes = slots(vertex, ATTRIBUTE, b"[[ attribute(")
            colors = slots(fragment, COLOR, b"[[ color(")
            yield [name, vertex, fragment, attributes, colors]
            if name == "Hidden/SC Post Effects/Light Streaks" and i == 0:
                # The luminance pass targets the camera's current color format.
                for fmt in ("rgb11", "rgba8", "bgra8"):
                    yield [name, vertex, fragment, attributes, [[fmt, 0]]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--all", action="store_true", help="Link all matched interfaces without sampling")
    parser.add_argument("--prepare-only", action="store_true", help="Prepare requests without using the GPU")
    args = parser.parse_args()
    jobs = list(requests(args.all))
    if not jobs:
        raise ValueError("No matching shader pairs")
    print(f"Prepared {len(jobs)} render pipeline requests", flush=True)
    atomic_write(BUILD / "link-requests.json", json.dumps(jobs).encode())
    subprocess.run(["clang", "-fobjc-arc", "-framework", "Foundation", "-framework", "Metal",
                    str(ROOT / "graphics/links.m"), "-o", str(BUILD / "check-links")], check=True)
    if not args.prepare_only:
        with (BUILD / "link-report.ndjson").open("wb") as stream:
            subprocess.run([str(BUILD / "check-links")], cwd=BUILD, stdout=stream, check=True)


if __name__ == "__main__":
    main()
