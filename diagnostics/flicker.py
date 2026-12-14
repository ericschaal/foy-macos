"""Measure settled gameplay frames locally. Report numeric results only.

Changed and strong pixels differ by at least 20 and 40 levels of 8-bit
luma, respectively. Percentages use the selected region's area except
tile_pct, which uses the area of the busiest tile.
Reversals return to within six levels of their starting value after a
single frame. A return across 2% of the region warrants inspection.
"""
import argparse
from collections import deque
import json
import math
from pathlib import Path
import statistics

from PIL import Image, ImageChops, ImageFilter


def _capture(directory, expected):
    with (directory / "events.jsonl").open(encoding="utf-8-sig") as stream:
        rows = [r for line in stream if (r := json.loads(line)).get("event") == "flicker_frame"]
    if expected < 5 or len(rows) != expected:
        raise ValueError("Incomplete series")
    size = rows[0]["width"], rows[0]["height"]
    if size not in ((640, 360), (1280, 720)):
        raise ValueError("Unexpected capture size")
    times = []
    for i, row in enumerate(rows):
        if (row["i"] != i or (row["width"], row["height"]) != size or
                ("frame" in row or "frame" in rows[0]) and row["frame"] != rows[0]["frame"] + i):
            raise ValueError("Missing or repeated frame")
        t = row["t"]
        if not math.isfinite(t) or t < 0 or (times and t <= times[-1]):
            raise ValueError("Invalid clock")
        times.append(t)
    path = directory / "flicker.rgba"
    if path.stat().st_size != expected * math.prod(size) * 4:
        raise ValueError("Truncated or oversized stream")
    return path, size, times


def _frames(path, size, box):
    stride = math.prod(size) * 4
    with path.open("rb") as stream:
        while data := stream.read(stride):
            # ScreenCapture into a Metal texture followed by AsyncGPUReadback
            # yields rows from the top, unlike Unity's Texture2D.GetPixels32.
            frame = Image.frombytes("RGBA", size, data)
            yield frame.crop(box).convert("L")


def measure(frames, times):
    """Compare native-resolution luma at several lags without storing the series."""
    history = deque(maxlen=4)
    counts = {1: [], 2: [], 4: []}
    sparse, returns, black, blank, broad = [], [], [], [], []
    strong, squares = [], 0
    grid = (16, 9)
    activity = [0] * math.prod(grid)
    run = longest = 0
    for i, frame in enumerate(frames):
        width, height = frame.size
        pixels = width * height
        levels = frame.histogram()
        if sum(levels[:9]) >= pixels * .98:
            black.append(i)
        if max(levels) >= pixels * .98:
            blank.append(i)
        if history:
            delta = ImageChops.difference(frame, history[-1])
            histogram = delta.histogram()
            changed = sum(histogram[20:])
            strong.append(sum(histogram[40:]))
            squares += sum(v * v * n for v, n in enumerate(histogram))
            change = delta.point(lambda v: 255 if v >= 20 else 0)
            counts[1].append(changed)
            # Sparse changes at fine edges such as wind-blown leaf cutouts.
            # Require at most 3 changed pixels in the surrounding 3x3 square.
            neighbors = change.filter(ImageFilter.BoxBlur(1))
            sparse.append(sum(neighbors.histogram(mask=change)[:86]))
            densities = change.resize(grid, Image.Resampling.BOX).tobytes()
            activity = [a + b for a, b in zip(activity, densities)]
            if len(history) >= 2:
                # ABA requires both adjacent steps to be large at the same
                # pixel and the endpoints to agree within six luma levels.
                two = ImageChops.difference(frame, history[-2])
                counts[2].append(sum(two.histogram()[20:]))
                overlap = ImageChops.darker(change, previous)
                back = sum(two.histogram(mask=overlap)[:7])
                returns.append(back)
                if back >= pixels * .02:
                    broad.append(i - 1)
                run = run + 1 if back >= pixels * .02 and back * 2 >= changed else 0
                longest = max(longest, run)
            if len(history) == 4:
                counts[4].append(sum(ImageChops.difference(frame, history[-4]).histogram()[20:]))
            previous = change
        history.append(frame)
    if len(counts[1]) != len(times) - 1:
        raise ValueError("Unexpected length")

    def percent(n):
        return round(n * 100 / pixels, 5)

    peak = counts[1].index(max(counts[1])) + 1
    hottest = activity.index(max(activity))
    intervals = [b - a for a, b in zip(times, times[1:])]
    return dict(frames=len(times), fps=round(len(intervals) / sum(intervals), 2),
                median_ms=round(1000 * statistics.median(intervals), 2), max_ms=round(1000 * max(intervals), 2),
                black_frames=black, blank_frames=blank, broad_reversals=broad,
                alternating=longest >= 3, longest_reversal_run=longest,
                changed_pct={f"lag{lag}": percent(statistics.mean(v)) for lag, v in counts.items()},
                strong_pct=percent(statistics.mean(strong)),
                strong_pixels=dict(min=min(strong), mean=round(statistics.mean(strong), 2), max=max(strong)),
                rms_luma=round(math.sqrt(squares / (pixels * len(intervals))), 4),
                sparse_pct=percent(statistics.mean(sparse)), reversal_pct=percent(statistics.mean(returns)),
                peak_pct=percent(max(counts[1])), peak_i=peak, peak_s=round(times[peak] - times[0], 3),
                tile_grid=list(grid), busiest_tile=[hottest % grid[0], hottest // grid[0]] if max(activity) else None,
                tile_pct=round(max(activity) * 100 / (255 * len(intervals)), 3))


def analyze(directory, expected=90, region=None):
    """Sparse shimmer is a comparison metric, independent of the broad flash check."""
    try:
        path, size, times = _capture(Path(directory), expected)
        x, y, w, h = region if region is not None else (0, 0, *size)
        if x < 0 or y < 0 or w < 16 or h < 9 or x + w > size[0] or y + h > size[1]:
            raise ValueError("Invalid analysis window")
        report = measure(_frames(path, size, (x, y, x + w, y + h)), times)
    except (OSError, ValueError, KeyError, TypeError, AttributeError, OverflowError):
        return dict(ok=False, error="Incomplete or inconsistent frame capture")
    report["region_xywh"] = [x, y, w, h]
    report["ok"] = not (report["black_frames"] or report["blank_frames"] or report["broad_reversals"])
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--region", type=int, nargs=4, metavar=("X", "Y", "W", "H"),
                        help="Measure a top-left, zero-based rectangle at native resolution")
    result = analyze(**vars(parser.parse_args()))
    print(json.dumps(result, indent=2))
    raise SystemExit(0 if result["ok"] else 1)
