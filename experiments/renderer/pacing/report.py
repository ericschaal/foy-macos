"""Compare rendered frame IDs with samples of the test window. No inference about panel scanout."""
import csv
import math
from pathlib import Path
from statistics import median


def rows(path):
    with path.open(newline="") as stream:
        return list(csv.DictReader(stream))


def intervals(samples):
    times = [float(s["time"]) for s in samples]
    if len(times) < 2 or not all(math.isfinite(t) for t in times):
        raise ValueError("Insufficient or invalid timestamps")
    gaps = [1000 * (b - a) for a, b in zip(times, times[1:])]
    if min(gaps) <= 0:
        raise ValueError("Out-of-order timestamps")
    return gaps


def window_metrics(samples, count):
    intervals(samples)
    ids = [int(s["id"]) for s in samples]
    valid = [i for i, n in enumerate(ids) if n != -1]
    if not valid:
        raise ValueError("No window markers decoded")
    # Warm-up and shutdown have no marker. Never bridge an unreadable marker on the route.
    ids = ids[valid[0]:valid[-1] + 1]
    if any(n < 1 or n > count for n in ids):
        raise ValueError("Unreadable window marker during the walk")
    if len(set(ids)) < count / 3 or ids[0] - 1 > count * .1 or count - ids[-1] > count * .1:
        raise ValueError("Insufficient window coverage")
    backwards = [i for i in range(1, len(ids)) if ids[i] < ids[i-1]]
    return dict(samples=len(ids), unique=len(set(ids)), gaps=count - len(set(ids)),
                holds=sum(a == b for a, b in zip(ids, ids[1:])),
                reversals=len(backwards), returns=sum(i >= 2 and ids[i] == ids[i-2] for i in backwards),
                examples=[ids[max(i-2, 0):i+2] for i in backwards[:4]])


def summarize(path, count, metalfx, window):
    data = rows(path)
    if len(data) != count:
        raise ValueError(f"Expected {count} rendered frames, got {len(data)}")
    dt = intervals(data)
    first = int(data[0]["frame"])
    if any(int(r["frame"]) != first+i for i, r in enumerate(data)):
        raise ValueError("Missing Unity update")
    result = dict(frames=count, fps=round(1000*len(dt)/sum(dt), 2),
                  p99_ms=round(sorted(dt)[math.ceil(.99*len(dt))-1], 2),
                  draws=median(int(r["draws"]) for r in data),
                  set_passes=median(int(r["passes"]) for r in data))
    for stage in (["input", "output"] if metalfx else ["output"]):
        ids = [int(r[stage]) for r in data]
        if any(n < 1 or n > count for n in ids):
            raise ValueError(f"Unreadable {stage} marker")
        result[stage + "_mismatches"] = sum(i != n for i, n in enumerate(ids, 1))
    if window:
        result["window"] = window_metrics(rows(Path(str(path) + ".window")), count)
    return result
