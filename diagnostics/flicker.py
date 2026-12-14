"""Measure settled gameplay frames locally. Report numeric results only.

Changed and strong pixels differ by at least 20 and 40 levels of 8-bit
luma, respectively. Percentages use the selected region's area except
tile_pct, which uses the area of the busiest tile.
Reversals return to within six levels of their starting value after a
single frame. A return across 2% of the region warrants inspection.

The spectrum measures temporal RMS in 8-bit luma units without a change
threshold. Low excludes DC and stops below 6 Hz. High covers 6–14 Hz up
to the nominal Nyquist limit, with high_p95 across sampled pixels and
mean_high_rms on the entire region's mean brightness. Compare the same
settled view at similar frame rates. Missing frames and large time gaps
limit what can be inferred about frequencies near the sampling limit.
"""
import argparse
from collections import deque
from functools import lru_cache
import json
import math
import operator
from pathlib import Path
import random
import statistics

from PIL import Image, ImageChops, ImageFilter


def _capture(directory, expected):
    with (directory / "events.jsonl").open(encoding="utf-8-sig") as stream:
        rows = [r for line in stream if (r := json.loads(line)).get("event") == "flicker_frame"]
    if expected < 5 or len(rows) != expected:
        raise ValueError("Incomplete series")
    size = rows[0]["width"], rows[0]["height"]
    w, h = size
    if (type(w) is not int or type(h) is not int or not 16 <= w <= 2560 or
            not 9 <= h <= 1440 or 9 * w != 16 * h):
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


def _sampler(width, height):
    """Keep the same native pixels over time. Never downsample fine edges."""
    limit = 16384
    if width * height <= limit:
        return bytes
    # One deterministic draw per spatial stratum avoids locking to a texture grid.
    nx = min(width, int(math.sqrt(limit * width / height)))
    ny = min(height, limit // nx)
    rng = random.Random(0)
    indices = [rng.randrange(y * height // ny, (y + 1) * height // ny) * width +
               rng.randrange(x * width // nx, (x + 1) * width // nx)
               for y in range(ny) for x in range(nx)]
    pick = operator.itemgetter(*indices)
    return lambda data: bytes(pick(data))


@lru_cache(maxsize=8)
def _bands(times):
    """Time-weighted cosine projections, reducing to an orthonormal DCT-II at fixed FPS.

    The even extension avoids treating the last-to-first cut as motion. Re-orthogonalize
    from DC upwards so irregular timestamps cannot count slow changes as fast changes
    a second time. No interpolation or per-pixel brightness threshold is applied.
    """
    step = (times[-1] - times[0]) / (len(times) - 1)
    length = step * len(times)
    offsets = [(t - times[0] + step / 2) / length for t in times]
    edges = [0, *((a + b) / 2 for a, b in zip(offsets, offsets[1:])), 1]
    weights = [math.sqrt(b - a) for a, b in zip(edges, edges[1:])]
    basis = [weights]
    low, high = [], []
    for k in range(1, len(times)):
        hz = k / (2 * length)
        if hz > 14 + 1e-9:
            break
        vector = [w * math.cos(math.pi * k * t) for t, w in zip(offsets, weights)]
        for _ in range(2):
            for axis in basis:
                projection = math.sumprod(vector, axis)
                vector = [v - projection * a for v, a in zip(vector, axis)]
        norm = math.sqrt(math.sumprod(vector, vector))
        if norm < 1e-8:
            return None
        unit = [v / norm for v in vector]
        basis.append(unit)
        band = low if hz < 6 - 1e-9 else high
        band.append(tuple(u * w for u, w in zip(unit, weights)))
    return low, high, [w * w for w in weights]


def spectrum(samples, means, times):
    """Return luma RMS across pixels, the 95th percentile and whole-region modulation."""
    # Bound projection size for long captures. Do not mix samples across blocks.
    n = len(times)
    blocks = math.ceil(n / 144)
    if n < 16 or (times[-1] - times[0]) / blocks < .75:
        return dict(available=False, reason="Too short for frequency analysis")
    fast = [0.] * len(samples[0])
    slow = common = duration = variance = 0.
    rate = math.inf
    for i in range(blocks):
        a, b = i * n // blocks, (i + 1) * n // blocks
        step = (times[b - 1] - times[a]) / (b - a - 1)
        rate = min(rate, .5 / step)
        axes = _bands(tuple(times[a:b]))
        if not axes or not axes[1]:
            return dict(available=False, reason="Insufficient temporal sampling")
        low, high, weights = axes
        length = step * (b - a)
        duration += length
        region_mean = means[a:b]
        common += length * sum(math.sumprod(region_mean, q) ** 2 for q in high)
        total = math.fsum(w * math.sumprod(row, row) for row, w in zip(samples[a:b], weights))
        dc = []
        for j, trace in enumerate(zip(*samples[a:b])):
            values = tuple(map(float, trace))
            dc.append(math.sumprod(values, weights) ** 2)
            slow += length * sum(math.sumprod(values, q) ** 2 for q in low)
            fast[j] += length * sum(math.sumprod(values, q) ** 2 for q in high)
        variance += length * (total - math.fsum(dc))
    fast.sort()
    normalizer = duration * len(fast)
    return dict(available=True, sampled_pixels=len(fast), blocks=blocks,
                nominal_nyquist_hz=round(rate, 3), full_band=rate >= 14 - 1e-9,
                low_rms=round(math.sqrt(slow / normalizer), 5),
                high_rms=round(math.sqrt(sum(fast) / normalizer), 5),
                above_14_rms=round(math.sqrt(max(0, variance - slow - sum(fast)) / normalizer), 5),
                high_p95=round(math.sqrt(fast[math.ceil(.95 * len(fast)) - 1] / duration), 5),
                mean_high_rms=round(math.sqrt(common / duration), 6))


def measure(frames, times):
    """Keep four recent luma frames and at most 16,384 fixed pixel traces."""
    history = deque(maxlen=4)
    counts = {1: [], 2: [], 4: []}
    sparse, returns, black, blank, broad = [], [], [], [], []
    strong, squares = [], 0
    samples, means = [], []
    grid = (16, 9)
    activity = [0] * math.prod(grid)
    run = longest = 0
    for i, frame in enumerate(frames):
        width, height = frame.size
        pixels = width * height
        levels = frame.histogram()
        if not i:
            sample = _sampler(width, height)
        samples.append(sample(frame.tobytes()))
        means.append(sum(v * n for v, n in enumerate(levels)) / pixels)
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
                spectrum=spectrum(samples, means, times),
                rms_luma=round(math.sqrt(squares / (pixels * len(intervals))), 4),
                sparse_pct=percent(statistics.mean(sparse)), reversal_pct=percent(statistics.mean(returns)),
                peak_pct=percent(max(counts[1])), peak_i=peak, peak_s=round(times[peak] - times[0], 3),
                tile_grid=list(grid), busiest_tile=[hottest % grid[0], hottest // grid[0]] if max(activity) else None,
                tile_pct=round(max(activity) * 100 / (255 * len(intervals)), 3))


def analyze(directory, expected=90, region=None, normalized_region=None):
    """Sparse shimmer is a comparison metric, independent of the broad flash check."""
    try:
        path, size, times = _capture(Path(directory), expected)
        if normalized_region is not None:
            u, v, du, dv = normalized_region
            if region is not None or not (0 <= u < u + du <= 1 and 0 <= v < v + dv <= 1):
                raise ValueError("Invalid normalized region")
            x, y = round(u * size[0]), round(v * size[1])
            region = (x, y, round((u + du) * size[0]) - x, round((v + dv) * size[1]) - y)
        x, y, w, h = region if region is not None else (0, 0, *size)
        if x < 0 or y < 0 or w < 16 or h < 9 or x + w > size[0] or y + h > size[1]:
            raise ValueError("Invalid analysis window")
        report = measure(_frames(path, size, (x, y, x + w, y + h)), times)
    except (OSError, ValueError, KeyError, TypeError, AttributeError, OverflowError):
        return dict(ok=False, error="Incomplete or inconsistent frame capture")
    report["capture_size"] = list(size)
    report["region_xywh"] = [x, y, w, h]
    report["normalized_xywh"] = [x / size[0], y / size[1], w / size[0], h / size[1]]
    report["ok"] = not (report["black_frames"] or report["blank_frames"] or report["broad_reversals"])
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expected", type=int, default=90, help="Require exactly this many consecutive frames")
    regions = parser.add_mutually_exclusive_group()
    regions.add_argument("--region", type=int, nargs=4, metavar=("X", "Y", "W", "H"),
                         help="Measure a top-left, zero-based rectangle at native resolution")
    regions.add_argument("--normalized-region", type=float, nargs=4, metavar=("X", "Y", "W", "H"),
                         help="Measure a top-left rectangle as fractions of the frame width and height")
    result = analyze(**vars(parser.parse_args()))
    print(json.dumps(result, indent=2))
    raise SystemExit(0 if result["ok"] else 1)
