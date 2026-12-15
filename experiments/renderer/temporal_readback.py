"""Compare both packaged temporal solvers with one and two RGBA16Float outputs."""
import argparse
from hashlib import sha256
import json
import math
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / ".build" / "graphics"


def shaders(cache):
    """Match by validated pipeline layout. Never select by asset name or object ID."""
    jobs = json.loads((cache / "link-requests.json").read_bytes())
    pair = [["float4", 0], ["float4", 1]]
    both = {(v, f) for _, v, f, _, colors, _ in jobs if colors == pair}
    shared = {(v, f) for _, v, f, attrs, colors, points in jobs
              if attrs == [["float3", 0]] and colors == pair[:1] and not points} & both

    def load(digest):
        if not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError("Invalid program digest")
        path = cache / "msl" / (digest + ".metal")
        code = path.read_bytes()
        if sha256(code).hexdigest() != digest:
            raise ValueError("Stale shader source")
        return path, code

    vertex, = {v for v, _ in shared}
    vs, code = load(vertex)
    if b"float4 cb0_data[27];" not in code:
        raise ValueError("Unexpected temporal vertex layout")
    stages = {}
    for _, fragment in shared:
        fs, code = load(fragment)
        count = code.count(b"[[ texture(")
        if (count not in (3, 4) or count in stages or b"float4 cb0_data[33];" not in code or
                code.count(b"[[ sampler (") != count - 1 or code.count(b"[[ buffer(") != 1):
            raise ValueError("Unexpected temporal fragment layout")
        stages[count] = fs
    if stages.keys() != {3, 4}:
        raise ValueError("Expected both temporal solver variants")
    return vs, stages[4], stages[3]


def summarize(output, benchmark):
    results = {}
    for depth in (0, 1):
        rows = [line.split() for line in output.splitlines() if line.startswith(str(depth) + " ")]
        count = 44 if benchmark else 16
        width, height = (3456, 1928) if benchmark else (521, 289)
        checked = 4 if benchmark else count
        if len(rows) != count:
            raise ValueError("Incomplete GPU test")
        timings = []
        for index, row in enumerate(rows):
            repeats = 1 if index < checked else 8
            if len(row) != 7 or list(map(int, row[:5])) != [depth, index, repeats, width, height]:
                raise ValueError("Unexpected draw sequence")
            if repeats > 1:
                a, b = map(float, row[5:])
                if not all(math.isfinite(x) and x > 0 for x in (a, b)):
                    raise ValueError("Missing or invalid GPU timing")
                timings.append((a, b))
        result = dict(checked_frames=checked, matched_pixels=width * height * checked, size=[width, height])
        if timings:
            result.update(pairs=len(timings), dual_ms=median(a for a, _ in timings),
                          single_ms=median(b for _, b in timings),
                          saved_ms=median(a - b for a, b in timings),
                          faster_pairs=sum(a > b for a, b in timings))
        results["perspective" if depth else "orthographic"] = result
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--benchmark", action="store_true", help="Time interleaved full-size draws without validation")
    args = parser.parse_args()
    programs = shaders(CACHE)
    env = os.environ.copy()
    for flag in ("MTL_DEBUG_LAYER", "MTL_SHADER_VALIDATION"):
        env[flag] = "0" if args.benchmark else "1"
    with tempfile.TemporaryDirectory(dir=CACHE) as directory:
        binary = Path(directory) / "readback"
        subprocess.run(["xcrun", "--sdk", "macosx", "clang", "-target", "arm64-apple-macos11.0",
                        "-O2", "-fobjc-arc", "-Wall", "-Wextra", "-Werror", "-framework", "Foundation", "-framework",
                        "Metal", Path(__file__).with_suffix(".m"), "-o", binary], check=True)
        cmd = [binary, *programs]
        if args.benchmark:
            cmd.append("--benchmark")
        output = subprocess.check_output(cmd, env=env, text=True, timeout=120)
    print(json.dumps(summarize(output, args.benchmark), indent=2))


if __name__ == "__main__":
    main()
