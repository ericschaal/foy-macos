#!/usr/bin/env python3
"""Publish verified, locally generated .assets overlays only after validation."""
from collections import Counter
import argparse
import hashlib
import json
import shutil
import subprocess

if __package__:
    from .cache_guard import asset_name, check_cache, run_report, temporary_output
else:
    from cache_guard import asset_name, check_cache, run_report, temporary_output


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def publish(build, data, *, validate=False):
    check_cache(build, ("staged", "overlay", "msl", "bin"))
    files = json.loads((build / "staging.json").read_text())
    for path in files:
        asset_name(path)
    sources = json.loads((build / "msl" / "sources.json").read_text())
    if validate:
        run_report(build / "bin/check", build / "msl", build / "validation.ndjson")
    checked = {}
    with (build / "validation.ndjson").open() as stream:
        for line in stream:
            row = json.loads(line)
            if row["sha256"] in checked:
                raise ValueError(f"Duplicate compiler result {row['sha256']}")
            checked[row["sha256"]] = row["error"]
    expected = {key for f in files.values() for programs in f["programs"].values() for key in programs}
    if not expected or sources.keys() != expected or checked.keys() != expected:
        raise ValueError("Metal compilation and packed shader manifests differ")
    failures = {k: v for k, v in checked.items() if v != ""}
    if failures:
        raise RuntimeError(f"{len(failures)} shaders failed Metal compilation. See validation.ndjson.")

    stats = Counter()
    report = {"files": {}, "unique_msl": Counter(sources.values())}
    for path, meta in files.items():
        if digest(build / "staged" / path) != meta["sha256"]:
            raise RuntimeError(f"Staged file changed after shader extraction: {path}")
        if digest(data / path) != meta["original_sha256"]:
            raise RuntimeError(f"Source changed while building: {path}")
        stats.update(meta["stats"])
        report["files"][path] = {k: v for k, v in meta.items() if k not in ("programs", "modified")}
    report["stats"] = stats
    print(dict(stats))
    print("Validated Metal libraries", dict(report["unique_msl"]))

    for path, meta in files.items():
        src = build / "staged" / path
        with temporary_output(build / "overlay" / path) as tmp:
            if subprocess.run(["cp", "-c", str(src), str(tmp)]).returncode:
                shutil.copyfile(src, tmp)
            if digest(tmp) != meta["sha256"]:
                raise RuntimeError(f"Copy mismatch: {path}")
    with temporary_output(build / "coverage.json") as tmp:
        tmp.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    from translate import BUILD, DATA
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--validate", action="store_true", help="Run the Metal checker before publication")
    publish(BUILD, DATA, **vars(parser.parse_args()))
