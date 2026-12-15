"""Measure vertical shadow steps on a smooth surface receding up the screen.

The three samples are the far pair, the pair crossing the predicted boundary,
and the near pair. Each step is an absolute difference in 8-bit levels. Partial
steps require both mask samples to be in 11..244. The control evaluates the
other projection's boundary on the same depth and color frames.
"""
import argparse
import json
import mmap
from pathlib import Path

if __package__:
    from .flicker import _capture
    from .shadow_trace import cascade, load_trace, point, split_planes
else:
    from flicker import _capture
    from shadow_trace import cascade, load_trace, point, split_planes


def _crossing(column, membership, split):
    """Keep a single far-to-near crossing on a continuous, gently sloping surface."""
    hits = [i for i, (a, b) in enumerate(zip(membership, membership[1:]))
            if a == split and b == split - 1]
    if len(hits) != 1 or not 8 <= hits[0] <= len(column) - 10:
        return None
    i = hits[0]
    dz = [column[j][2] - column[j+1][2] for j in range(i - 8, i + 9)]
    # Reject occluders and geometric creases using only depth, never mask contrast.
    if min(dz) <= 0 or max(dz) > .1 or max(dz) - min(dz) > .01:
        return None
    return i


def _lines(info, depths, size, region, spheres, planes, split, flip):
    w, h = size
    x, y, width, height = region
    if not (0 <= x < x+width <= w and 0 <= y < y+height <= h):
        raise ValueError("Invalid region")
    stable, close = {}, {}
    for i in range(x, x + width):
        column = [point(info, (i+.5)/w, (j+.5)/h, depths[(h-1-j if flip else j)*w+i])
                  for j in range(y, y + height)]
        for line, membership in ((stable, [cascade(p, spheres) for p in column]),
                                 (close, [sum(p[2] >= z for z in planes) for p in column])):
            k = _crossing(column, membership, split)
            if k is not None:
                line[i] = y + k
    return stable, close


def _measure(line, columns, info, depths, mask, rgba, size, flip):
    w, h = size
    n = w * h
    result = dict(first=[columns[0], line[columns[0]]], last=[columns[-1], line[columns[-1]]])
    steps = []
    for offset in (-1, 0, 1):
        total = partial = count = red = 0
        depth = 0.
        for x in columns:
            y = line[x] + offset
            i = (h-1-y if flip else y)*w + x
            j = i + (-w if flip else w)
            depth += abs(point(info, .5, .5, depths[i])[2] - point(info, .5, .5, depths[j])[2])
            for a, b in zip(mask[i::n], mask[j::n]):
                total += abs(a-b)
                if 10 < a < 245 and 10 < b < 245:
                    partial += abs(a-b)
                    count += 1
            k = 4*(y*w+x)
            red += sum(abs(a-b) for a, b in zip(rgba[k::4*n], rgba[k+4*w::4*n]))
        pairs = len(columns) * (len(mask) // n)
        steps.append(dict(mask=round(total/pairs, 3), red=round(red/pairs, 3),
                          partial_mask=round(partial/count, 3) if count else None,
                          partial_pairs=count, depth_m=round(depth/len(columns), 5)))
    result.update(zip(("far", "boundary", "near"), steps))
    return result


def analyze(folder, region, *, split=1, expected=90, flip=True):
    if split not in (1, 2, 3):
        raise ValueError("Expected an interior split")
    with (folder / "events.jsonl").open(encoding="utf-8-sig") as file:
        events = [json.loads(row) for row in file if '"cascade"' in row or '"shadow_trace"' in row]
    names = ("reference", "geometric", "balanced", "projection", "repeat")
    studies = [e for e in events if e["event"] == "shadow_trace" and e["case"] in names]
    by_name = {s["case"]: s for s in studies}
    if len(studies) != len(by_name) or not {"reference", "projection"} <= by_name.keys():
        raise ValueError("Expected unique traces including reference and projection")
    reference = by_name["reference"]
    if (reference["projection"] != 1 or by_name["projection"]["projection"] != 0 or
            reference["split_m"] != by_name["projection"]["split_m"]):
        raise ValueError("Expected matching Stable Fit and Close Fit splits")
    traces = {}
    size = reference["width"], reference["height"]
    columns = set(range(size[0]))
    for name in names:
        if name not in by_name:
            continue
        study = by_name[name]
        group = [e for e in events if e["event"] == "cascade" and e["case"] == name]
        path, captured, _ = _capture(folder / name, expected)
        if (study["turn"] >= .1 or study["travel"] >= .05 or study["cascades"] != 4 or
                study["projection"] != int(name != "projection") or
                study["distance"] != reference["distance"] or
                captured != size or size != (study["width"], study["height"]) or
                study["count"] != expected or
                [c["i"] for c in group] != list(range(4))):
            raise ValueError("Expected a fixed camera with four cascades")
        info, depths = load_trace(path.parent, *size, expected)
        if name == "reference":
            reference_spheres = [c["sphere"] for c in group]
        spheres = reference_spheres if name == "projection" else [c["sphere"] for c in group]
        planes = split_planes(info, study)
        lines = _lines(info, depths, size, region, spheres, planes, split, flip)
        columns.intersection_update(*lines)
        traces[name] = path, info, depths, lines
    columns = sorted(columns)
    if not columns:
        raise ValueError("No matching smooth surface across both boundaries")
    results = {}
    for name, (path, info, depths, lines) in traces.items():
        actual = int(name == "projection")
        with (path.parent / "mask.r8").open("rb") as mf, path.open("rb") as cf, \
                mmap.mmap(mf.fileno(), 0, access=mmap.ACCESS_READ) as mask, \
                mmap.mmap(cf.fileno(), 0, access=mmap.ACCESS_READ) as rgba:
            results[name] = {key: _measure(lines[i], columns, info, depths, mask, rgba, size, flip)
                             for key, i in (("predicted", actual), ("control", 1-actual))}
    return dict(region=list(region), split=split, frames=expected, columns=len(columns), cases=results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--region", type=int, nargs=4, required=True, metavar=("X", "Y", "W", "H"))
    parser.add_argument("--split", type=int, default=1, choices=(1, 2, 3))
    parser.add_argument("--top-down", action="store_false", dest="flip", help="Depth and mask start at the top")
    print(json.dumps(analyze(**vars(parser.parse_args())), indent=2))
