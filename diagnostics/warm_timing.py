"""Private host frame intervals and optional Unity marker observations."""
import math

PHASES = ("title", "loading", "control")
MARKERS = ("program_create", "program_compile", "async_pipeline")
CAPACITY = 131072


def _check(condition):
    if not condition:
        raise ValueError()


def _one(events, event, stage=None):
    rows = [r for r in events if r.get("event") == event and (stage is None or r.get("stage") == stage)]
    _check(len(rows) == 1)
    return rows[0]


def warmup_report(events, *, enabled, prepare=False):
    """Measure Unity submissions, without inferring actual Metal pipeline cache hits."""
    try:
        rows = [r for r in events if r.get("event") == "shader_warmup"]
        _check([r.get("stage") for r in rows] == ["title", "control", "playable"])
        last = rows[-1]
        automatic = rows[0].get("automatic", False)
        _check(type(automatic) is bool and (not automatic or enabled and not prepare))
        full = prepare or automatic
        fields = ("rows", "startup", "calls", "variants", "failed", "limited")
        for r in rows:
            _check(all(type(r[k]) is int and r[k] >= 0 for k in fields))
            _check(all(type(r[k]) in (float, int) and math.isfinite(r[k]) for k in ("total_ms", "longest_ms")))
            _check(0 <= r["longest_ms"] <= r["total_ms"] and r["startup"] <= r["calls"])
            _check(r["calls"] <= r["variants"] <= 8 * r["calls"])
            _check(r.get("prepare", False) is full and r.get("automatic", False) is automatic)
            if full or "submitted_rows" in r:
                _check(type(r["submitted_rows"]) is int and
                       0 <= r["submitted_rows"] <= min(r["rows"], r["variants"]))
        timing = {k: last[k] for k in (*fields, "total_ms", "longest_ms")}
        ok = (all(r["enabled"] is enabled and r["failed"] == 0 for r in rows)
              and rows[0]["calls"] <= rows[1]["calls"] == last["calls"]
              and rows[0]["variants"] <= rows[1]["variants"] == last["variants"])
        deferred = enabled and rows[0]["startup"] == 0 and rows[0]["limited"] > 0
        if enabled:
            ok &= (last["rows"] > 0 and last["calls"] > 0
                   and (rows[0]["startup"] > 0 or deferred and not full))
        else:
            ok &= all(not r[k] for r in rows for k in timing)
        if full:
            # Only the observation before the first multiplayer click can
            # establish coverage before joining. Older probes sampled later.
            click = next((i for i, e in enumerate(events)
                          if e.get("event") == "action" and e.get("menu") == "coop"), -1)
            ok &= (enabled and rows[0]["startup"] == rows[0]["calls"] and not rows[0]["limited"]
                   and rows[0]["variants"] == last["rows"] and events.index(rows[0]) < click
                   and not any(e.get("event") == "status" and
                               (e.get("photon_state") == "JoinedLobby" or e.get("in_room"))
                               for e in events[:click])
                   and all(r["submitted_rows"] == last["rows"] for r in rows))
        return dict(ok=ok, requested=enabled, prepare=full, automatic=automatic, title_calls=rows[0]["calls"],
                    startup_budget_exhausted_before_first_call=deferred,
                    title_rows=rows[0].get("submitted_rows"), submitted_rows=last.get("submitted_rows"), **timing)
    except (AttributeError, KeyError, TypeError, ValueError, OverflowError):
        return dict(ok=False, reason="Invalid or incomplete shader warmup observation")


def _marker(row, frames, over50, over100):
    if row is None:
        return None  # No usable recorder sample. Do not equate this with zero work.
    _check(isinstance(row, list) and all(type(n) is int and n >= 0 for n in row))
    sampled, active, calls, ns, peak, hits50, hits100 = row
    _check(0 < sampled <= frames and active <= sampled and active <= calls and peak <= ns
           and (active > 0 or calls == ns == 0) and hits100 <= hits50 <= active
           and hits100 <= over100 and hits50 <= over50)
    return dict(sampled_frames=sampled, active_frames=active, calls=calls, total_ms=round(ns / 1e6, 3),
                max_frame_ms=round(peak / 1e6, 3), coincident_over_50_ms=hits50, coincident_over_100_ms=hits100)


def _phase(row, us):
    n = len(us)
    _check(all(type(row[k]) is int and row[k] >= 0 for k in
               ("focused", "memory_samples", "unity_bytes", "texture_bytes")))
    _check(0 < row["memory_samples"] <= n and row["focused"] <= n)
    ordered = sorted(us)
    worst = ordered[-1]
    over50 = sum(t > 50000 for t in us)
    over100 = sum(t > 100000 for t in us)
    markers = {name: _marker(sample, n, over50, over100)
               for name, sample in zip(MARKERS, row["markers"], strict=True)}
    return dict(frames=n, focused_frames=row["focused"], seconds=round(sum(us) / 1e6, 6),
                p95_ms=ordered[math.ceil(.95 * n) - 1] / 1000, p99_ms=ordered[math.ceil(.99 * n) - 1] / 1000,
                worst_ms=worst / 1000, worst_start_ms=sum(us[:us.index(worst)]) / 1000,
                over_50_ms=over50, over_100_ms=over100, memory_samples=row["memory_samples"],
                peak_sampled_unity_bytes=row["unity_bytes"] or None,
                peak_sampled_texture_bytes=row["texture_bytes"] or None, markers=markers)


def warm_timing_report(events, *, reload):
    """Analyze the fixed-size capture, preserving real pacing, focus changes and loading hitches."""
    try:
        profile = _one(events, "profile")
        started = _one(events, "started")
        world = _one(events, "host", "world")
        play = _one(events, "playable")
        data = _one(events, "warm_timing")
        _check(profile.get("host_test") is True and profile.get("isolated") is True
               and started.get("renderer") == "Metal" and started.get("screenshots") is False
               and type(reload) is bool and play["restored"] is reload and world["reload"] is reload
               and data["reload"] is reload and data["incomplete"] is False
               and type(data["version"]) is int and data["version"] == 1)
        first, last = data["first_ms"], data["last_ms"]
        _check(all(type(v) in (float, int) and math.isfinite(v) and v >= 0 for v in
                   (first, last, world["t"], play["t"], play["seconds"], data["t"])))
        _check(first < last <= play["t"] * 1000 + 1 and play["t"] <= data["t"] and play["seconds"] > 0)
        us = data["us"]
        _check(isinstance(us, list) and 0 < len(us) <= CAPACITY and all(type(u) is int and 0 < u < 2**31 for u in us))
        # Timestamps in events are rounded to ms, individual intervals to us.
        tolerance = 2 + len(us) * .0005
        _check(abs(first + sum(us) / 1000 - last) <= tolerance)
        phases, offset = {}, 0
        for name, row in zip(PHASES, data["phases"], strict=True):
            n = row["frames"]
            _check(type(n) is int and 0 < n <= len(us) - offset)
            if name != "title":
                transition = world["t"] if name == "loading" else play["t"] - play["seconds"]
                start = first + sum(us[:offset]) / 1000
                _check(start - tolerance <= transition * 1000 <= start + us[offset] / 1000 + tolerance)
            phases[name] = _phase(row, us[offset:offset+n])
            offset += n
        _check(offset == len(us))
        return dict(ok=True, first_update_ms=first, control_at_seconds=round(play["t"] - play["seconds"], 3),
                    phases=phases)
    except (AttributeError, KeyError, TypeError, ValueError, OverflowError):
        return dict(ok=False, reason="Invalid or incomplete private timing capture")
