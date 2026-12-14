#!/usr/bin/env python3
"""Index D3D11 graphics programs from game data and Unity's extra resources."""
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / ".build" / "graphics"
TOOLS = ROOT / "vendor/metalport/tools"
sys.path.insert(0, str(ROOT))
from paths import DATA_NAME, get_game
DATA = get_game() / DATA_NAME
sys.path.insert(0, str(TOOLS))

from metal_check import atomic_write
from shader_coverage import scan
from cache_guard import check_cache


def main():
    check_cache(BUILD)
    jobs = {}
    assets = {}
    for path in [*sorted(DATA.glob("*.assets")), DATA / "Resources" / "unity_builtin_extra"]:
        report, programs = scan(path)
        if not report["files"][0]["shaders"] and report["issues"] == [
                {"code": "no_shaders", "detail": "No shader objects found"}]:
            continue
        if report["issues"]:
            raise RuntimeError(f"{path.name}: {report['issues']}")
        assets[str(path.relative_to(DATA))] = report["files"][0]["shaders"]
        required = {item["hash"] for row in report["files"][0]["shaders"]
                    for item in row["programs"]}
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


if __name__ == "__main__":
    main()
