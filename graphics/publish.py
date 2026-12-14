#!/usr/bin/env python3
"""Publish verified, locally generated .assets overlays only after validation."""
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess

from translate import BUILD, DATA


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main():
    files = json.loads((BUILD / "staging.json").read_text())
    sources = json.loads((BUILD / "msl" / "sources.json").read_text())
    checked = {}
    with (BUILD / "validation.ndjson").open() as stream:
        for line in stream:
            row = json.loads(line)
            if row["sha256"] in checked:
                raise ValueError(f"Duplicate compiler result {row['sha256']}")
            checked[row["sha256"]] = row["error"]
    expected = {key for f in files.values() for programs in f["programs"].values() for key in programs}
    if not expected or sources.keys() != expected or checked.keys() != expected:
        raise ValueError("Metal compilation and packed shader manifests differ")
    failures = {k: v for k, v in checked.items() if v}
    if failures:
        raise RuntimeError(f"{len(failures)} shaders failed Metal compilation. See validation.ndjson.")

    stats = Counter()
    report = {"files": {}, "unique_msl": Counter(sources.values())}
    for path, meta in files.items():
        if digest(BUILD / "staged" / path) != meta["sha256"]:
            raise RuntimeError(f"Staged file changed after shader extraction: {path}")
        if digest(DATA / path) != meta["original_sha256"]:
            raise RuntimeError(f"Source changed while building: {path}")
        stats.update(meta["stats"])
        report["files"][path] = {k: v for k, v in meta.items() if k not in ("programs", "modified")}
    report["stats"] = stats
    print(dict(stats))
    print("Validated Metal libraries", dict(report["unique_msl"]))

    for path, meta in files.items():
        dest = BUILD / "overlay" / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        tmp = dest.with_suffix(".pending")
        src = BUILD / "staged" / path
        if subprocess.run(["cp", "-c", str(src), str(tmp)]).returncode:
            shutil.copyfile(src, tmp)
        if digest(tmp) != meta["sha256"]:
            raise RuntimeError(f"Copy mismatch: {path}")
        os.replace(tmp, dest)
    (BUILD / "coverage.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
