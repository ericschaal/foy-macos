"""Compare FXAA and TAA image retention after the isolated player's return turn.

The signed percentage measures how much of the previous view is still visible
at the same screen coordinates. Zero means no measured retention, 100 the old
view, and a negative result can indicate overshoot. This is a diagnostic for
a sudden turn. It does not measure every kind of blur or trail during motion.
An ok result means that the comparison was valid.

Use the intersection of steady points (range ≤8 luma levels per hold,
matching initial and final views within 6) with at least 32 levels of
contrast in the same direction. Exposure shifts are removed from the
retention estimate. RMS includes all residual differences in that mask.
"""
import argparse
import json
import math
import operator
from pathlib import Path
import random
import statistics

if __package__:
    from .flicker import _capture, _frames
    from .host import check_temporal
else:
    from flicker import _capture, _frames
    from host import check_temporal


def _return_frame(directory):
    with (directory / "events.jsonl").open(encoding="utf-8-sig") as file:
        rows = [r for line in file if (r := json.loads(line)).get("event") == "flicker_frame"]
    # Check all eighteen 0.4° increments. Derive the first returned frame
    # from the observed pose rather than the frame on which input was sent.
    steps = [round(r["yaw"] / .4) for r in rows]
    start = steps.index(1)
    back = steps.index(0, start)
    if (not 12 <= start <= 15 or not 54 <= back <= 58 or
            any(type(r["frame"]) is not int or abs(r["yaw"] - .4 * s) > .03
                for s, r in zip(steps, rows)) or
            steps != [0] * start + list(range(1, 19)) + [18] * (back - start - 18) + [0] * (90 - back)):
        raise ValueError("Unexpected pan")
    return back


def _references(frames, back):
    """Keep steady points that changed strongly on the turn and returned to their initial luma."""
    initial = zip(*frames[2:10])
    hold = zip(*frames[back - 8:back])
    final = zip(*frames[-10:])
    result = {}
    for j, (before, old, settled) in enumerate(zip(initial, hold, final)):
        if any(max(group) - min(group) > 8 for group in (before, old, settled)):
            continue
        reference = sum(settled) / len(settled)
        delta = sum(old) / len(old) - reference
        if abs(sum(before) / len(before) - reference) <= 6 and abs(delta) >= 32:
            result[j] = reference, delta
    return result


def _response(frames, times, back, references, shared):
    # Regress current-minus-settled luma against old-minus-settled luma.
    # Centering the predictor fits a separate, global exposure offset.
    reference, delta = zip(*(references[j] for j in shared))
    mean = statistics.mean(delta)
    centered = [v - mean for v in delta]
    energy = math.sumprod(centered, centered)
    if energy < 8 ** 2 * len(shared):
        raise ValueError("Cannot separate retention from exposure")

    def residual(i):
        error = [frames[i][j] - a for j, a in zip(shared, reference)]
        above = sum(abs(v) >= 20 for v in error)
        return (math.sumprod(error, centered) / energy, math.sumprod(error, error) / len(shared),
                100 * above / len(shared))

    # Separate baseline frames from the ten used to define the settled view.
    baseline = [residual(i) for i in range(74, 80)]
    floor = statistics.mean(v for _, v, _ in baseline)
    response = []
    for i in range(back, back + 12):
        gain, power, above = residual(i)
        response.append(dict(ms=round(1000 * (times[i] - times[back]), 2),
                             retained_pct=round(100 * gain, 3), rms=round(math.sqrt(power), 3),
                             error_ge20_pct=round(above, 3),
                             excess_rms=round(math.sqrt(max(0., power - floor)), 3)))
    return dict(return_frame=back, baseline_rms=round(math.sqrt(floor), 3),
                baseline_pct=round(100 * statistics.mean(g for g, _, _ in baseline), 3),
                response=response)


def analyze(directory):
    """Use the same native screen positions for both methods. Never report frame contents."""
    try:
        directory = Path(directory)
        with (directory / "events.jsonl").open(encoding="utf-8-sig") as file:
            events = [json.loads(line) for line in file]
        captures = {}
        for mode, key in ((1, "fxaa"), (3, "taa")):
            folder = directory / f"pan-{mode}"
            path, size, times = _capture(folder, 90)
            if not check_temporal(events, *size):
                return dict(ok=False, reason="Invalid camera, quality or temporal sampling evidence")
            back = _return_frame(folder)
            pixels = math.prod(size)
            count = min(pixels, 65536)
            pick = operator.itemgetter(*sorted(random.Random(3).sample(range(pixels), count)))
            frames = [bytes(pick(frame.tobytes())) for frame in _frames(path, size, (0, 0, *size))]
            captures[key] = frames, times, back, _references(frames, back)
        a, b = (capture[3] for capture in captures.values())
        shared = sorted(j for j in a.keys() & b.keys() if a[j][1] * b[j][1] > 0)
        if len(shared) < max(64, count // 100):
            return dict(ok=False, reason="Insufficient shared static contrast")
        modes = {key: _response(*capture, shared) for key, capture in captures.items()}
        return dict(ok=True, capture_size=list(size), sampled_pixels=count, shared_pixels=len(shared), **modes)
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, OverflowError):
        return dict(ok=False, reason="Incomplete or inconsistent pan capture")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="Temporal diagnostic run with pan-1 and pan-3")
    report = analyze(parser.parse_args().directory)
    print(json.dumps(report, indent=2))
    raise SystemExit(0 if report["ok"] else 1)
