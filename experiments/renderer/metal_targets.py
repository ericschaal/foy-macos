"""Check the converter's render and compute jobs with Xcode's offline G13 compiler.

Run from the checkout with python -m experiments.renderer.metal_targets OUTPUT.
All intermediate files are disposable. The app still compiles its own pipelines.
"""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor, as_completed
from hashlib import sha256
from itertools import batched
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from compatibility import audit
from converter import pipeline
from graphics.cache_guard import BUILD, check_cache
from paths import APP_NAME


ARCHS = ("applegpu_g13g", "applegpu_g13s", "applegpu_g13d")
TARGET = "air64-apple-macos13.0"
ATTRIBUTES = {f"float{n}": f"Float{n}" for n in ("", "2", "3", "4")}
COLORS = {"float4": "RGBA16Float", "float2": "RG16Float", "rgb11": "RG11B10Float",
          "rgba8": "RGBA8Unorm", "bgra8": "BGRA8Unorm"}


def formats(slots, names):
    # The script format is positional. Never silently compress holes.
    result = []
    for kind, index in slots:
        if type(index) is not int or index != len(result) or kind not in names:
            raise ValueError(f"Unexpected Metal slot {kind} at {index}")
        result.append(names[kind])
    return result


def descriptor(job, entries):
    """Match graphics/links.m, including procedural draws and depth-only passes."""
    vertex, fragment, attrs, colors, points = job
    if type(points) is not bool or not entries[vertex].startswith("v") or not entries[fragment].startswith("f"):
        raise ValueError("Invalid Metal stage or topology")
    result = dict(vertex_function="alias:stage#" + entries[vertex],
                  fragment_function="alias:stage#" + entries[fragment],
                  input_primitive_topology="Point" if points else "Triangle",
                  depth_attachment_pixel_format="Depth32Float",
                  color_attachments=[dict(pixel_format=c) for c in formats(colors, COLORS)])
    if attrs:
        result["vertex_descriptor"] = dict(
            attributes=[dict(format=fmt, offset=16 * i, buffer_index=30)
                        for i, fmt in enumerate(formats(attrs, ATTRIBUTES))],
            layouts=[dict(step_function="PerVertex", step_rate=1, stride=0)] * 30 +
                    [dict(step_function="PerVertex", step_rate=1, stride=16 * len(attrs))])
    return result


def check_tables(output, kind, expected):
    """Check all slices. A successful compiler exit alone proves too little."""
    tables = {}
    rows = None
    for line in output.splitlines():
        if match := re.fullmatch(r".+ \(architecture (\w+)\):", line):
            arch = match[1]
            if arch in tables:
                raise ValueError(f"Repeated Metal archive slice {arch}")
            rows = tables[arch] = []
        elif line.lstrip().startswith("["):
            entry = re.fullmatch(r"\s*\[(\d+)\]\s+(\w+)\s+(\d+)(?:\s+(\d+))?\s*", line)
            if (rows is None or not entry or entry[2] != kind
                    or (entry[4] is not None) != (kind == "render")):
                raise ValueError(f"Bad {kind} entry in Metal archive: {line}")
            rows.append(int(entry[1]))
    if expected < 1 or tables != dict.fromkeys(ARCHS, list(range(expected))):
        raise ValueError(f"Incomplete G13 tables, expected {expected} {kind} entries per slice")


def plan(requests, stages):
    # Different Unity names can describe the same program and layout.
    distinct = {json.dumps(job[1:]): job[1:] for job in requests}
    used = set()
    for vertex, fragment, *_ in distinct.values():
        if stages.get(vertex) != "vertex" or stages.get(fragment) != "fragment":
            raise ValueError("Render plan references a missing or incorrect stage")
        used.update((vertex, fragment))
    kernels = [k for k, stage in stages.items() if stage == "compute"]
    unused = [k for k in stages if k not in used and k not in kernels]
    if not distinct or not kernels or set(stages.values()) != {"vertex", "fragment", "compute"}:
        raise ValueError("Expected a complete graphics and compute cache")
    return list(distinct.values()), kernels, unused


def inputs(output, work):
    """Require the full successful link check, its corresponding build and the original Unity kernels."""
    check_cache(BUILD, ("msl",))
    manifest = (output / "manifest.json").read_bytes()
    receipt = json.loads((output / "foy-checks.json").read_bytes())
    build = json.loads(manifest)
    resources = output / APP_NAME / "Contents/Resources"
    stages = json.loads((BUILD / "msl/sources.json").read_bytes())
    if (sha256(manifest).hexdigest() != receipt["manifest_sha256"]
            or build["graphics"] != json.loads((BUILD / "coverage.json").read_bytes())
            or build["graphics"]["unique_msl"] != Counter(stages.values())
            or sha256((resources / "unity default resources").read_bytes()).hexdigest() != build["default_resources"]
            or pipeline._links() != receipt["metal_pipelines"]):
        raise ValueError("Build and graphics cache differ. Run a full conversion first.")
    data = (BUILD / "link-requests.json").read_bytes()
    renders, kernels, unused = plan(json.loads(data), stages)
    files = {key: BUILD / "msl" / (key + ".metal") for key in stages}
    issues = []
    audit.engine_audit(resources, work / "engine", issues)
    if issues:
        raise ValueError(issues)
    engine = json.loads((work / "engine/programs.json").read_bytes())
    for i, row in enumerate(engine):
        files[row["sha256"]] = work / "engine" / f"{i}.metal"
    all_kernels = list(dict.fromkeys(kernels + [item["sha256"] for item in engine]))
    summary = dict(requests=receipt["metal_pipelines"], requests_sha256=sha256(data).hexdigest(),
                   unique_sources=Counter(stages.values()), air_only=len(unused),
                   render_per_target=len(renders), compute_per_target=len(all_kernels),
                   unity_compute=len(engine), game_compute=build["graphics"]["stats"]["compute_programs"])
    batches = [(kind, batch) for kind, items, size in (("compute", all_kernels, 32),
                                                       ("air", unused, 128), ("render", renders, 128))
               for batch in batched(items, size)]
    return summary, files, batches


def stage_source(key, file, dest):
    if not re.fullmatch("[0-9a-f]{64}", key) or file.is_symlink():
        raise ValueError("Invalid Metal input")
    data = file.read_bytes()
    if sha256(data).hexdigest() != key:
        raise ValueError(f"Stale Metal input {key}")
    # Some Unity kernels include a C-string terminator in the serialized size.
    dest.write_bytes(data.removesuffix(b"\0"))
    return data


def run_batch(compiler, env, root, files, kind, batch):
    with tempfile.TemporaryDirectory(dir=root) as folder:
        cwd = Path(folder)

        def run(tool, *args):
            result = subprocess.run([compiler / tool, *args], cwd=cwd, env=dict(env, TMPDIR=folder),
                                    capture_output=True, text=True, timeout=300)
            if result.returncode:
                raise RuntimeError(f"{tool} failed ({result.returncode})\n{result.stderr[-2000:]}")
            return result.stdout

        libraries = []

        def library(label, sources, exports):
            lib = label + ".metallib"
            run("metal", "-target", TARGET, "-std=macos-metal2.3", "-fmodules-cache-path=" + str(root / "modules"),
                *sources, "-o", lib)
            output = run("metal-objdump", "--metallib", "--air-version", lib)
            names = re.findall(r"^\s+(\w+): \d+\.\d+\s*$", output, re.MULTILINE)
            if Counter(names) != Counter(exports):
                raise ValueError("Metal library exports differ from the requested functions")
            libraries.append(dict(label=label, path="./" + lib))

        if kind == "compute":
            pipelines = []
            # Unity reuses the same function name. Keep each in its own library.
            for i, key in enumerate(batch):
                label = f"kernel{i}"
                source = label + ".metal"
                stage_source(key, files[key], cwd / source)
                library(label, [source], ["computeMain"])
                pipelines.append(dict(compute_function=f"alias:{label}#computeMain"))
        else:
            keys = sorted({k for job in batch for k in job[:2]}) if kind == "render" else batch
            entries = {}
            for k in keys:
                data = stage_source(k, files[k], cwd / (k + ".metal"))
                match = re.match(rb"#define xlatMtlMain ([vf][0-9a-f]{10})\n", data)
                if not match:
                    raise ValueError(f"Missing Metal symbol in {k}")
                entries[k] = match[1].decode()
            library("stage", [k + ".metal" for k in keys], entries.values())
            if kind == "air":
                return  # No matched pair. Do not invent a pipeline.
            pipelines = [descriptor(job, entries) for job in batch]

        script = {"libraries": {"paths": libraries}, "pipelines": {kind + "_pipelines": pipelines}}
        (cwd / "jobs.mtlp-json").write_text(json.dumps(script))
        run("metal-tt", "-target", TARGET, "-sysroot", env["SDKROOT"], "-disable-disk-cache",
            *(arg for arch in ARCHS for arg in ("-arch", arch)), "jobs.mtlp-json", "-o", "archive.metallib")
        table = run("metal-objdump", "--macho", "--build-table=pipeline", "archive.metallib")
        check_tables(table, kind, len(batch))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--workers", type=int, default=4, choices=range(1, 9))
    args = parser.parse_args()
    start = time.monotonic()
    sdk = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip()
    compiler = Path(subprocess.check_output(["xcrun", "--find", "metal"], text=True).strip()).parent
    version = subprocess.check_output([compiler / "metal", "--version"], text=True).splitlines()[0]
    with tempfile.TemporaryDirectory(dir=BUILD.parent, prefix="metal-targets-") as work:
        root = Path(work)
        summary, files, batches = inputs(args.output.resolve(), root)
        env = dict(os.environ, SDKROOT=sdk)
        print(f"{len(batches)} batches, {args.workers} workers on {version}", file=sys.stderr, flush=True)
        with ThreadPoolExecutor(args.workers) as pool:
            jobs = {pool.submit(run_batch, compiler, env, root, files, kind, batch): (number, kind)
                    for number, (kind, batch) in enumerate(batches)}
            try:
                for n, result in enumerate(as_completed(jobs), start=1):
                    number, kind = jobs[result]
                    try:
                        result.result()
                    except Exception as error:
                        error.add_note(f"Failed {kind} batch {number}. Coverage is incomplete.")
                        raise
                    print(f"{n}/{len(jobs)} passed ({kind} batch {number})", file=sys.stderr, flush=True)
            finally:
                for job in jobs:
                    job.cancel()
    print(json.dumps(dict(summary, targets=ARCHS, target=TARGET, compiler=version,
                          seconds=round(time.monotonic() - start, 1)), indent=2))


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("Canceled. No complete coverage report was produced.", file=sys.stderr)
        raise SystemExit(130) from None
