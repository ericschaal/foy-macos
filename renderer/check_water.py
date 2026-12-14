"""Verify fixed-size Crest edge readbacks from the graphics-only player."""
import argparse
from itertools import groupby, product
import json
import math
from pathlib import Path
import re

if __package__:
    from .check import logs, write_summary
else:
    from check import logs, write_summary

from PIL import Image, ImageChops

WIDTH, HEIGHT = 1280, 720
# CheckCoverage loops over [5%, 89%) from the bottom. PNG rows start at the top.
WINDOW = (1, HEIGHT - HEIGHT * 89 // 100, WIDTH - 1, HEIGHT - HEIGHT // 20)
ALIGN_LIMIT = 512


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


def gap_pixels(directory, row, masks, worst):
    """Return row-major image indices. Old captures only preserved some frames."""
    case, sample = row["case"], int(row["sample"])
    path = directory / f"gaps-{case}-{sample}.bin" if directory is not None else None
    if not int(row["gaps"]):
        if masks and path is not None and path.exists():
            raise ValueError("Unexpected coverage mask for a clear frame")
        return []
    if masks:
        if path is None:
            raise ValueError("Missing mask directory")
        size = WIDTH * HEIGHT // 8
        with path.open("rb") as stream:
            data = stream.read(size + 1)
        if len(data) != size:
            raise ValueError("Invalid coverage mask size")
        mask = Image.frombytes("1", (WIDTH, HEIGHT), data).convert("L")
    else:
        # Older runs saved sample zero and the earliest strictly higher peak.
        # The PNG lacks the ray test. Only use it if the full count and
        # horizontal extent agree with the recorded result.
        if directory is None or (sample and row is not worst):
            return None
        path = directory / f"ocean-{case}-{'worst' if sample else 'first'}.png"
        try:
            with Image.open(path, formats=["PNG"]) as image:
                if image.size != (WIDTH, HEIGHT):
                    return None
                red, green, blue = image.convert("RGB").crop(WINDOW).split()
        except (OSError, ValueError, SyntaxError, Image.DecompressionBombError):
            return None
        pink = ImageChops.darker(red, blue).point(lambda v: 255 if v >= 247 else 0)
        mask = Image.new("L", (WIDTH, HEIGHT))
        mask.paste(ImageChops.darker(pink, green.point(lambda v: 255 if v <= 5 else 0)), WINDOW)
    box = mask.getbbox()
    if (not box or box[0] < WINDOW[0] or box[1] < WINDOW[1] or box[2] > WINDOW[2] or box[3] > WINDOW[3]
            or box[2] - box[0] != int(row.get("extent", -1)) or mask.histogram()[255] != int(row["gaps"])):
        if masks:
            raise ValueError("Coverage mask disagrees with measurement")
        return None
    return [match.start() for match in re.finditer(b"\xff", mask.tobytes())]


def aligned(centers):
    """Count separate components along the same narrow band, independent of slope."""
    best = (0, 0)
    if len(centers) < 3:
        return best
    if len(centers) > ALIGN_LIMIT:
        centers.sort()
        centers = [centers[i * len(centers) // ALIGN_LIMIT] for i in range(ALIGN_LIMIT)]
    # Project onto normals at 0.25 degree intervals. Overlapping 4 px bands
    # reduce sensitivity to bin boundaries. Measure span along the tangent.
    for angle in range(720):
        theta = math.radians(angle / 4)
        a, b = math.cos(theta), math.sin(theta)
        bands = {}
        for x, y in centers:
            offset = math.floor((a * x + b * y) / 2)
            along = b * x - a * y
            bands.setdefault(offset, []).append(along)
            bands.setdefault(offset - 1, []).append(along)
        for values in bands.values():
            if len(values) >= max(3, best[0]):
                span = max(values) - min(values)
                if span >= 32:
                    best = max(best, (len(values), round(span, 1)))
    return best


def shape(pixels):
    """Flood-fill the exposed pixels. Both side columns are outside WINDOW."""
    pending = set(pixels)
    largest, centers = 0, []
    offsets = (-WIDTH - 1, -WIDTH, -WIDTH + 1, -1, 1, WIDTH - 1, WIDTH, WIDTH + 1)
    while pending:
        stack = [pending.pop()]
        size = sx = sy = 0
        while stack:
            index = stack.pop()
            size += 1
            sx += index % WIDTH
            sy += index // WIDTH
            for offset in offsets:
                neighbor = index + offset
                if neighbor in pending:
                    pending.remove(neighbor)
                    stack.append(neighbor)
        largest = max(largest, size)
        centers.append((sx / size, sy / size))
    count, span = aligned(centers)
    return dict(components=len(centers), largest_component_px=largest,
                aligned_components=count, aligned_span_px=span, alignment_sampled=len(centers) > ALIGN_LIMIT)


def describe(directory, rows, masks, regions):
    """Keep summary data bounded even when every sample has a coverage failure."""
    examples, unknown = [], 0
    for _, frames in groupby(rows, key=lambda row: row["case"]):
        frames = list(frames)
        worst = max(frames, key=lambda row: int(row["gaps"]))
        for row in frames:
            pixels = gap_pixels(directory, row, masks, worst)
            if pixels is None:
                unknown += 1
            if not pixels:
                continue
            subset = pixels if len(pixels) <= 8 else [pixels[i * (len(pixels) - 1) // 7] for i in range(8)]
            examples.append(dict(case=row["case"], sample=int(row["sample"]), gaps=len(pixels),
                                 rings={name: int(row[k]) for k, name in regions.items() if int(row[k])},
                                 xy=[[p % WIDTH, p // WIDTH] for p in subset], **shape(pixels)))
    examples.sort(key=lambda f: (f["aligned_components"], f["aligned_span_px"], f["largest_component_px"]),
                  reverse=True)
    # Keep both extreme cases visible if they occurred on different frames.
    selected = examples[:8]
    largest = max(examples, key=lambda e: e["largest_component_px"], default=None)
    if largest and largest not in selected:
        selected[-1] = largest
    empty = None if unknown else 0
    return dict(rings={name: sum(int(row[key]) for row in rows) for key, name in regions.items()},
                measured_frames=len(examples), unknown_frames=unknown,
                largest_component_px=largest["largest_component_px"] if examples else empty,
                aligned_components=examples[0]["aligned_components"] if examples else empty,
                aligned_span_px=examples[0]["aligned_span_px"] if examples else empty,
                alignment_sampled=any(e["alignment_sampled"] for e in examples), examples=selected)


def evaluate(lines, directory=None):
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
    if (int(rows[10]["coverageWidth"]), int(rows[10]["coverageHeight"])) != (WIDTH, HEIGHT):
        raise ValueError("Unexpected ocean readback dimensions")
    masks = "gapMask" in rows[10]
    if masks and rows[10]["gapMask"] != "top-left-msb":
        raise ValueError("Unknown coverage mask format")
    if int(rows[12]["waveResolution"]) != 256 or "fadeStart" not in rows[11]:
        raise ValueError("Unexpected displacement map")
    samples = rows[13:-1]
    if [(r["case"], int(r["sample"])) for r in samples] != list(cases()):
        raise ValueError("Missing, duplicated or out-of-order water cases")
    if rows[-1]["finished"] != "true":
        raise ValueError("Incomplete water check")
    groups = {"controls": [], "filter": [], "waves": []}
    regions = {f"lod{i}": f"{2 << i}x" for i in range(5 if masks else 3)}
    regions["other"] = "other"
    for r in samples:
        case, count = r["case"], int(r["gaps"])
        bins = [int(r[k]) for k in regions]
        if ({k for k in r if k.startswith("lod")} != regions.keys() - {"other"} or
                min(bins) < 0 or count != sum(bins) or
                (masks and not count and int(r["extent"]) != 0) or
                not WIDTH * HEIGHT // 10 <= int(r["water"]) <= WIDTH * HEIGHT - count):
            raise ValueError("Inconsistent coverage or blank readback")
        if case.startswith("position-"):
            group = "waves"
        elif case.startswith(("aligned-", "offset-")):
            group = "filter"
        else:
            group = "controls"
        groups[group].append(r)
    report = dict(errors=int(rows[-1]["errors"]), warnings=int(rows[-1]["warnings"]), problems=[])
    report["coverage"] = dict(source="gap_masks" if masks else "legacy_png", origin="top-left",
                              width=WIDTH, height=HEIGHT)
    if report["errors"]:
        report["problems"].append("Unity reported errors")
    for group, frames in groups.items():
        values = [int(row["gaps"]) for row in frames]
        report["coverage"][group] = describe(directory, frames, masks, regions)
        report[group] = dict(frames=len(values), affected=sum(n > 0 for n in values),
                             total_gaps=sum(values), peak_gaps=max(values))
        if any(values):
            report["problems"].append(f"Exposed water pixels in {group}")
    return report


def check(directory, *, require_validation=False):
    try:
        report = evaluate((directory / "measurements.txt").read_text().splitlines(), directory)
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
