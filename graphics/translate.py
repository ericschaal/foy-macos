#!/usr/bin/env python3
"""Translate D3D11 graphics programs from game data and Unity's extra resources."""
import concurrent.futures
import json
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / ".build" / "graphics"
TOOLS = BUILD / "metalport" / "tools"
DATA = ROOT / "game" / "Survival Fountain of Youth_Data"
VR_BLIT = "Hidden/VR/BlitFromTex2DToTexArraySlice"
sys.path.insert(0, str(TOOLS))

import xlate_all
from metal_check import atomic_write
from shader_coverage import scan


def main():
    jobs = {}
    assets = {}
    for path in [*sorted(DATA.glob("*.assets")), DATA / "Resources" / "unity_builtin_extra"]:
        report, programs = scan(path)
        if not report["files"][0]["shaders"] and report["issues"] == [
                {"code": "no_shaders", "detail": "No shader objects found"}]:
            continue
        issues = report["issues"]
        allowed_vr = path.name == "unity_builtin_extra" and all(
            issue.get("path_id") == 15312 and issue["code"] == "unsupported_stage"
            and issue["name"] == VR_BLIT and issue["detail"] == "DX11GeometrySM40"
            for issue in issues)
        if issues and not allowed_vr:
            raise RuntimeError(f"{path.name}: {report['issues']}")
        assets[str(path.relative_to(DATA))] = report["files"][0]["shaders"]
        # The VR blit's SM5 subshader writes the array layer directly.
        # Its SM4 subshader needs a geometry stage and remains D3D-only.
        required = {item["hash"] for row in report["files"][0]["shaders"]
                    for item in row["programs"] if not row["issues"] or item["stage"].endswith("SM50")}
        if not required.issubset(programs):
            raise RuntimeError(f"Missing D3D bytecode in {path.name}")
        for key, program in programs.items():
            if key not in required:
                continue
            if jobs.setdefault(key, program) != program:
                raise ValueError(f"DXBC hash collision at {key}")
    if not jobs:
        raise ValueError(f"No D3D11 programs found under {DATA}")
    atomic_write(BUILD / "index.json", json.dumps(assets, indent=2).encode())
    print(f"{len(jobs)} unique graphics programs across {len(assets)} files", flush=True)
    identity = xlate_all.converter_identity()

    def convert(item):
        key, dxbc = item
        path = TOOLS / "cache" / (key + ".dxbc")
        if not path.exists() or path.read_bytes() != dxbc:
            atomic_write(path, dxbc)
        return xlate_all.work((key, identity))

    failures = {}
    with concurrent.futures.ThreadPoolExecutor(min(os.cpu_count() or 4, 10)) as executor:
        for count, (key, error) in enumerate(executor.map(convert, jobs.items()), 1):
            if error:
                failures[key] = error
            if count % 1000 == 0:
                print(f"{count}/{len(jobs)} translated, {len(failures)} failures", flush=True)
    atomic_write(BUILD / "translation-failures.json", json.dumps(failures, indent=2).encode())
    print(f"Translated {len(jobs)-len(failures)} of {len(jobs)}", flush=True)
    if failures:
        sys.exit(1)


if __name__ == "__main__":
    main()
