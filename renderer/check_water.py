"""Verify fixed-size Crest edge readbacks from the graphics-only player."""
import argparse
from itertools import product
import json
from pathlib import Path

if __package__:
    from .check import logs, write_summary
else:
    from check import logs, write_summary


def cases():
    yield "flat", 0
    yield "ramp", 0
    for level in range(7):
        yield f"pulse-{level}", 0
    for pos in range(9):
        if pos in (0, 5):
            name = "aligned" if pos == 0 else "offset"
            for mode, sign, axis in product(("Point", "Bilinear"), ("neg", "pos"), ("x", "z")):
                yield f"{name}-{mode}-{sign}-{axis}", 0
        for sample in range(12):
            yield f"position-{pos}", sample


def evaluate(lines):
    rows = []
    for line in lines:
        parts = line.split()
        row = dict(f.split("=", 1) for f in parts)
        if not parts or len(parts) != len(row):
            raise ValueError("Malformed measurement")
        rows.append(row)
    if len(rows) < 14 or rows[0]["device"] != "Metal" or rows[1]["scene"] != "Island_Of_Hope":
        raise ValueError("Run the water check on the first island using Metal")
    if (int(rows[2]["lod"]) != 7 or not int(rows[2]["layers"]) or
            [(int(r["slice"]), int(r["tiles"])) for r in rows[3:10]] !=
            list(enumerate([16] + [12] * 6))):
        raise ValueError("Missing or incomplete ocean geometry")
    if (int(rows[10]["coverageWidth"]), int(rows[10]["coverageHeight"])) != (1280, 720):
        raise ValueError("Unexpected ocean readback dimensions")
    if int(rows[12]["waveResolution"]) != 256 or "fadeStart" not in rows[11]:
        raise ValueError("Unexpected displacement map")
    samples = rows[13:-1]
    if [(r["case"], int(r["sample"])) for r in samples] != list(cases()):
        raise ValueError("Missing, duplicated or out-of-order water cases")
    if rows[-1]["finished"] != "true":
        raise ValueError("Incomplete water check")
    groups = {"controls": [], "filter": [], "waves": []}
    for r in samples:
        case, count = r["case"], int(r["gaps"])
        regions = [int(r[k]) for k in ("lod0", "lod1", "lod2", "other")]
        if (min(regions) < 0 or count != sum(regions) or
                not 1280 * 72 <= int(r["water"]) <= 1280 * 720 - count):
            raise ValueError("Inconsistent coverage or blank readback")
        if case.startswith("position-"):
            group = "waves"
        elif case.startswith(("aligned-", "offset-")):
            group = "filter"
        else:
            group = "controls"
        groups[group].append(count)
    report = dict(errors=int(rows[-1]["errors"]), warnings=int(rows[-1]["warnings"]), problems=[])
    if report["errors"]:
        report["problems"].append("Unity reported errors")
    for group, values in groups.items():
        report[group] = dict(frames=len(values), affected=sum(n > 0 for n in values),
                             total_gaps=sum(values), peak_gaps=max(values))
        if any(values):
            report["problems"].append(f"Exposed water pixels in {group}")
    return report


def check(directory, *, require_validation=False):
    try:
        report = evaluate((directory / "measurements.txt").read_text().splitlines())
    except (OSError, ValueError, KeyError, IndexError):
        report = dict(problems=["Incomplete or inconsistent water test"])
    report["logs"] = logs(directory, report["problems"], require_validation=require_validation)
    report["ok"] = not report["problems"]
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    report = check(args.directory)
    if args.json:
        write_summary(args.json, report)
    print(json.dumps(report, indent=2))
    return int(not report["ok"])


if __name__ == "__main__":
    raise SystemExit(main())
