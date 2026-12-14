"""Summarize only the probe's uncapped windows, excluding loads, resizes and warmup."""
import math


DISPLAY = ("width", "height", "mode", "quality", "mip_limit", "vsync", "target_fps")
# Column order emitted by FramePerformance.cs. CPU frame time includes waiting.
TIMINGS = ("cpu_frame_ms", "cpu_main_ms", "cpu_present_wait_ms", "cpu_render_ms", "gpu_ms")


def _number(value):
    return type(value) in (float, int) and math.isfinite(value)


def _distribution(values):
    """Nearest-rank percentiles in milliseconds. Missing samples stay missing."""
    if not values:
        return {"samples": 0}
    ordered = sorted(values)
    n = len(ordered)
    result = dict(samples=n, mean=round(math.fsum(ordered) / n, 3), maximum=ordered[-1])
    for pct in (50, 95, 99):
        result[f"p{pct}"] = ordered[math.ceil(pct * n / 100) - 1]
    return result


def _display(row):
    result = {key: row[key] for key in DISPLAY}
    if (not all(type(v) is int for v in result.values())
            or min(result["width"], result["height"]) <= 0):
        raise ValueError("display")
    return result


def _window(row, index, original, previous):
    display = _display(row)
    if (row["index"] != index or display["vsync"] != 0 or display["target_fps"] != -1
            or any(display[k] != original[k] for k in ("quality", "mode", "mip_limit"))):
        raise ValueError("settings")
    width, height = original["width"], original["height"]
    allowed = {(width, height)}
    if index:
        allowed = {(width * 3 // 4, height * 3 // 4)}
        if width <= 1280 and height <= 720:
            allowed.add((width * 3 // 2, height * 3 // 2))
    if (display["width"], display["height"]) not in allowed:
        raise ValueError("resolution")
    start, end, warmup = row["start"], row["end"], row["warmup_seconds"]
    if (not all(_number(v) for v in (start, end, warmup, previous, row["t"]))
            or warmup < 5 or start < previous + warmup - .002 or end - start < 29.999
            or end > row["t"]):
        raise ValueError("interval")
    observed = row["observed_ms"]
    if not observed or not all(_number(v) and v > 0 for v in observed):
        raise ValueError("frame times")
    frames = len(observed)
    total = math.fsum(observed)
    # Event timestamps are rounded to milliseconds, intervals to microseconds.
    if abs(total - (end - start) * 1000) > 1.01 + frames * .0005:
        raise ValueError("elapsed time")
    timings = row["timings_ms"]
    if (type(row["timing_enabled"]) is not bool or not row["timing_enabled"] and timings
            or len(timings) > frames or not 0 <= row["sync_frames"] <= len(timings)
            or not 0 <= row["focused_frames"] <= frames
            or any(not isinstance(t, list) or len(t) != len(TIMINGS) for t in timings)):
        raise ValueError("timing counts")
    result = dict(display, frames=frames, seconds=round(total / 1000, 3),
                  warmup_seconds=warmup, fps=round(1000 * frames / total, 2),
                  observed_ms=_distribution(observed), over_50_ms=sum(t > 50 for t in observed),
                  focused_frames=row["focused_frames"], timing_enabled=row["timing_enabled"],
                  timed_frames=len(timings), sync_frames=row["sync_frames"])
    for column, name in enumerate(TIMINGS):
        # A zero wait is real. A zero GPU or CPU duration is unavailable.
        values = [t[column] for t in timings if _number(t[column]) and
                  (t[column] > 0 or name == "cpu_present_wait_ms" and t[column] == 0)]
        result[name] = _distribution(values)
    result["timings_available"] = all(result[k]["samples"] == frames for k in ("gpu_ms", "cpu_frame_ms"))
    return result


def _comparison(windows):
    low, high = sorted(windows, key=lambda w: w["width"] * w["height"])
    pixels = high["width"] * high["height"] / (low["width"] * low["height"])
    result = dict(lower=[low["width"], low["height"]], higher=[high["width"], high["height"]],
                  pixel_ratio=round(pixels, 3), lower_fps=low["fps"], higher_fps=high["fps"])
    for name in ("observed_ms", "cpu_main_ms", "cpu_render_ms", "gpu_ms"):
        if (low[name]["samples"] == low["frames"] and high[name]["samples"] == high["frames"]
                and low[name]["mean"] > 0):
            result[f"higher_to_lower_{name}"] = round(high[name]["mean"] / low[name]["mean"], 3)
    return result


def performance_report(events, *, compare=False):
    """Validate the phase sequence, display restoration and independently reported timing coverage."""
    rows = [e for e in events if e["event"].startswith("performance_")]
    expected = ["performance_begin"] + ["performance_window"] * (2 if compare else 1) + ["performance_restored"]
    result = dict(ok=False, restored=False, timings_available=False, windows=[])
    if [r["event"] for r in rows] != expected:
        return dict(result, reason="interrupted" if any(r["event"] == "performance_cancelled" for r in rows)
                    else "missing or repeated phase")
    try:
        original = _display(rows[0])
        result["original"] = original
        result["restored"] = _display(rows[-1]) == original
        if not result["restored"] or rows[-1]["t"] < rows[-2]["t"]:
            return dict(result, reason="restoration")
        for i, row in enumerate(rows[1:-1]):
            result["windows"].append(_window(row, i, original, rows[i]["t"]))
        result["timings_available"] = all(w["timings_available"] for w in result["windows"])
        if compare:
            result["comparison"] = _comparison(result["windows"])
    except (KeyError, TypeError, ValueError, OverflowError):
        return dict(result, reason="invalid performance data")
    result["ok"] = True
    return result
