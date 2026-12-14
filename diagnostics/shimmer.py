"""Measure block-scale temporal recurrence in a stationary raw frame series.

Each sample is the signed deviation from interpolation between neighboring
frames on their recorded clock. Positive covariance at lag five means a
similar deviation recurs five frames later in the same part of the image.
Compare with the neighboring lags and lag ten. A drifting pulse can be
strong while the exact lag-five correlation is small. The strongest
frame-frequency bin helps spot such changes. Its nominal Hz assumes
uniform pacing at the mean FPS. Compare the physical-time spectrum in
flicker.py when frame times vary. An ok result only validates the input.
RMS is in 8-bit luma units. lag5_ms gives the minimum, mean and maximum
elapsed time for pairs used at lag five.
"""
import argparse
from array import array
from collections import deque
import json
import math
from pathlib import Path
import random
import statistics

from PIL import Image

if __package__:
    from .flicker import _capture
else:
    from flicker import _capture


def _blocks(path, size, box, grid):
    with path.open("rb") as stream:
        while raw := stream.read(math.prod(size) * 4):
            crop = Image.frombytes("RGBA", size, raw).crop(box)
            # Float averages avoid introducing 8-bit rounding noise in flat regions.
            rgb = []
            for channel in crop.split()[:3]:
                image = channel.convert("F").resize(grid, Image.Resampling.BOX)
                rgb.append(tuple(array("f", image.tobytes())))
            yield (*rgb, tuple(.299 * r + .587 * g + .114 * b for r, g, b in zip(*rgb)))


def _deviation(a, b, c, fraction):
    """Residual after subtracting the linear trend over three frames."""
    return tuple(tuple(y - x - fraction * (z - x) for x, y, z in zip(left, center, right))
                 for left, center, right in zip(a, b, c))


def _peak(rows, fps):
    """Pool per-block DFT power on the frame clock. Exclude DC and count Nyquist once."""
    n = len(rows)
    traces = list(zip(*rows))
    energy = sum(math.sumprod(v, v) - sum(v) ** 2 / n for v in traces)
    if energy < 1e-10:
        return None

    def power(k):
        scale = math.tau * k / n
        cosine = [math.cos(scale * i) for i in range(n)]
        value = sum(math.sumprod(v, cosine) ** 2 for v in traces)
        if 2 * k == n:
            return value / n
        sine = [math.sin(scale * i) for i in range(n)]
        return 2 * (value + sum(math.sumprod(v, sine) ** 2 for v in traces)) / n

    value, k = max((power(k), k) for k in range(1, n // 2 + 1))
    return dict(period_frames=round(n / k, 4), nominal_hz=round(k * fps / n, 4),
                bin_hz=round(fps / n, 4), power_pct=round(100 * value / energy, 3),
                sampled_blocks=len(traces))


def measure(frames, times, blocks):
    """Accumulate recurrence per block before pooling so opposite phases survive."""
    if len(times) < 23:
        raise ValueError("Too few frames for two lag-ten intervals")
    lags = (4, 5, 6, 10)
    frames = iter(frames)
    history = deque(maxlen=max(lags))
    # Bound the DFT cost on wide regions. All blocks contribute to every lag.
    sample = random.Random(0).sample(range(blocks), min(blocks, 256))
    sampled = []
    cross = dict.fromkeys(lags, 0.)
    left = dict.fromkeys(lags, 0.)
    right = dict.fromkeys(lags, 0.)
    rgb = [0., 0., 0.]
    energy = 0.
    a, b = next(frames), next(frames)
    total = sum(a[-1]) + sum(b[-1])
    for i, c in zip(range(1, len(times) - 1), frames, strict=True):
        total += sum(c[-1])
        fraction = (times[i] - times[i - 1]) / (times[i + 1] - times[i - 1])
        row = _deviation(a, b, c, fraction)
        sampled.append(tuple(row[-1][j] for j in sample))
        power = math.sumprod(row[-1], row[-1])
        energy += power
        for offset in lags:
            if len(history) >= offset:
                older, previous_power = history[-offset]
                cross[offset] += math.sumprod(older[-1], row[-1])
                left[offset] += previous_power
                right[offset] += power
                if offset == 5:
                    for k in range(3):
                        rgb[k] += math.sumprod(older[k], row[k])
        history.append((row, power))
        a, b = b, c
    n = len(times) - 2
    mean_luma = total / (blocks * len(times))
    luma = {}
    for offset in lags:
        denominator = math.sqrt(left[offset] * right[offset])
        luma[str(offset)] = dict(
            covariance=round(cross[offset] / ((n - offset) * blocks), 6),
            correlation=round(cross[offset] / denominator, 6) if denominator > 1e-10 else 0.,
            pairs=n - offset,
        )
    intervals = [y - x for x, y in zip(times, times[1:])]
    ms5 = [1000 * (times[i + 5] - times[i]) for i in range(1, len(times) - 6)]
    fps = 1 / statistics.mean(intervals)
    rms = math.sqrt(energy / (n * blocks))
    return dict(frames=len(times), blocks=blocks, mean_luma=round(mean_luma, 5),
                residual_rms=round(rms, 6),
                relative_rms_pct=round(100 * rms / mean_luma, 5) if mean_luma > 1e-6 else None,
                luma_lags=luma, rgb_covariance5=[round(v / ((n - 5) * blocks), 6) for v in rgb],
                max_step_ms=round(1000 * max(intervals), 4), fps=round(fps, 4),
                peak=_peak(sampled, fps),
                lag5_ms=[round(f(ms5), 4) for f in (min, statistics.mean, max)])


def analyze(directory, expected=90, region=None, block=8):
    """Analyze the complete blocks of a top-left pixel rectangle, omitting partial edges."""
    try:
        folder = Path(directory)
        path, size, times = _capture(folder, expected)
        with (folder / "events.jsonl").open(encoding="utf-8-sig") as file:
            rows = [r for line in file if (r := json.loads(line)).get("event") == "flicker_frame"]
        if any("yaw" in row for row in rows) and any(not abs(row["yaw"]) < .1 for row in rows):
            raise ValueError("Moving camera")
        x, y, w, h = region if region is not None else (0, 0, *size)
        if (any(type(v) is not int for v in (x, y, w, h, block)) or min(x, y) < 0 or
                block < 1 or min(w, h) < block or x + w > size[0] or y + h > size[1]):
            raise ValueError("Invalid block grid")
        grid = w // block, h // block
        w, h = grid[0] * block, grid[1] * block
        frames = _blocks(path, size, (x, y, x + w, y + h), grid)
        report = measure(frames, times, math.prod(grid))
    except (OSError, ValueError, KeyError, TypeError, AttributeError, OverflowError, StopIteration):
        return dict(ok=False, error="Incomplete or inconsistent stationary capture or region")
    return dict(ok=True, capture_size=list(size), region_xywh=[x, y, w, h], block=block,
                normalized_xywh=[x / size[0], y / size[1], w / size[0], h / size[1]], **report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--region", type=int, nargs=4, metavar=("X", "Y", "W", "H"),
                        help="Measure the complete blocks in a zero-based, top-left pixel rectangle")
    parser.add_argument("--block", type=int, default=8, help="Native pixel side of each square block")
    parser.add_argument("--expected", type=int, default=90, help="Require this many consecutive frames")
    result = analyze(**vars(parser.parse_args()))
    print(json.dumps(result, indent=2))
    raise SystemExit(0 if result["ok"] else 1)
