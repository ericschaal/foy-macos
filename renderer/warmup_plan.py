"""Exercise a converted player's shader warmup plan on an isolated island route."""
from contextlib import contextmanager
from hashlib import sha256
import math

from converter import settings


@contextmanager
def trial_settings(directory, enabled):
    """Keep the caller's lab preferences after the child exits, including on failure."""
    with settings.locked(directory):
        path = directory / settings.FILE
        existing = path.exists()
        original = settings.read(directory)
        desired = settings.update(settings.DEFAULTS, prewarm=enabled)
        if original != desired:
            settings.write(directory, desired)
        try:
            yield
        finally:
            if original != desired and path.exists() and settings.read(directory) == desired:
                if existing:
                    settings.write(directory, original)
                else:
                    path.unlink()


def for_islands(plan, receipt, islands):
    """Keep all startup rows, remapping scene callbacks to actual lab indices."""
    version = receipt.get("format", 1)
    if (len(plan) != receipt["bytes"] or sha256(plan).hexdigest() != receipt["sha256"]
            or len(plan.splitlines()) != receipt["rows"] or version not in (1, 2)):
        raise ValueError("Warmup plan differs from its converter receipt")
    if (not islands or len(set(islands)) != len(islands)
            or any(type(i) is not int or not 0 <= i < receipt["scenes"] for i in islands)):
        raise ValueError("Expected distinct source scene indices")
    result, totals = bytearray(), [0] * len(islands)
    for row in plan.splitlines(keepends=True):
        head, sep, body = row.partition(b"\t")
        if not sep or not head.isdigit() or body.count(b"\t") != (4 if version == 2 else 3):
            raise ValueError("Unexpected warmup row")
        old, mask = int(head), 0
        for i, island in enumerate(islands):
            if old & (1 << island):
                mask |= 1 << i
                totals[i] += 1
        # A bit beyond the last lab scene matches only the all-scenes startup
        # scan. No island should trigger scene-specific work for a menu asset.
        if not mask:
            mask = 1 << len(islands)
        result.extend(str(mask).encode() + sep + body)
    if not all(totals) or totals != [receipt["scene_rows"][i] for i in islands]:
        raise ValueError("Warmup plan does not cover the requested route")
    return bytes(result)


def sweep_report(path, plan, stats, *, startup=False):
    """Count distinct plan lines separately from submissions to duplicate instances."""
    rows = len(plan.splitlines())
    submitted = [int(x) for x in path.read_text().splitlines()]
    expected = stats["variants"]
    if startup:
        expected = (stats["variants_by_island"][0] if stats.get("smoke_only")
                    else stats["islands"][0]["variants"])
    if (not (startup or stats.get("smoke_only")) or not stats["enabled"] or not submitted
            or len(submitted) != expected or not all(0 <= i < rows for i in submitted)):
        raise ValueError("Invalid warmup sweep evidence")
    distinct = len(set(submitted))
    if startup and distinct != rows:
        raise ValueError("One-time preparation missed rows at startup")
    return dict(rows=rows, submitted_rows=distinct, unavailable_rows=rows - distinct,
                extra_instances=len(submitted) - distinct)


def first_frames(path, expected, enabled, *, offscreen=False, prepare=False):
    """Keep initial frames and scene load times separate from later camera turns."""
    route = [(i, j) for i, n in enumerate(expected) for j in range(n)]
    lines = path.read_text().splitlines()
    if not route or len(lines) != len(route):
        raise ValueError("Incomplete warmup tour")
    loads, cuts, first_frames = [], [], []
    previous = previous_variants = previous_ms = previous_limited = 0
    for (i, j), line in zip(route, lines, strict=True):
        parts = line.split()
        if len(parts) not in (11, 12) or tuple(map(int, parts[:2])) != (i, j):
            raise ValueError("Unexpected warmup tour position")
        initial, transition = map(float, parts[2:4])
        startup, calls, failures, limited = map(int, parts[4:8])
        time = float(parts[8])
        variants = int(parts[10]) if len(parts) == 12 else calls
        us = list(map(int, parts[-1].split(",")))
        if (len(us) != (1 if offscreen else 60) or min(us) <= 0 or int(parts[9]) or failures
                or limited < previous_limited or time < previous_ms
                or not all(math.isfinite(x) and x >= 0 for x in (initial, transition, time))
                or not 0 <= startup <= calls <= variants <= 8 * calls or calls < previous
                or not 0 <= variants - previous_variants <= 8 * (calls - previous)
                or (enabled and not startup and (not limited or prepare))
                or (not enabled and (calls or limited or time))):
            raise ValueError("Invalid warmup counters, frames or Unity errors")
        if j == 0:
            loads.append(dict(index=i, load_ms=transition if i else initial, calls=calls - previous,
                              variants=variants - previous_variants,
                              warmup_ms=round(time - previous_ms, 3),
                              first_ms=us[0] / 1000, worst_ms=max(us) / 1000))
        else:
            if transition or calls != previous or time != previous_ms or limited != previous_limited:
                raise ValueError("Unexpected loading or warmup during a camera turn")
            cuts.extend(us)
            first_frames.append(us[0] / 1000)
        previous = calls
        previous_variants = variants
        previous_ms = time
        previous_limited = limited
    if enabled and not calls:
        raise ValueError("Warmup budget expired without a submission during the tour")
    result = dict(enabled=enabled, startup=startup, calls=calls, variants=variants,
                  startup_budget_exhausted_before_first_call=enabled and not startup,
                  limited=limited, total_ms=time, views=len(route))
    if offscreen:
        return dict(result, smoke_only=True, calls_by_island=[r["calls"] for r in loads],
                    warmup_ms_by_island=[r["warmup_ms"] for r in loads],
                    variants_by_island=[r["variants"] for r in loads])
    return dict(result,
                islands=loads, cut_first_ms=first_frames,
                cut_worst_ms=max(cuts, default=0) / 1000,
                cut_over_50_ms=sum(x > 50000 for x in cuts), cut_over_100_ms=sum(x > 100000 for x in cuts))
