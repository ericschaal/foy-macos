"""Check the private camera dive using its four linear half-float readbacks."""
import math
from pathlib import Path
import stat
import struct


# The initial untouched view is a screenshot only, before observers are attached.
PHASES = ("air", "shallow", "deep", "seabed", "volume-off", "repeat", "up", "return")
PLANES = ("opaque", "filtered", "before", "after")
PIXEL = struct.Struct("<eeee")


def _number(value):
    return type(value) in (float, int) and math.isfinite(value)


def _valid(row, span, initial):
    phase = row["phase"]
    wet = phase not in ("air", "return")
    expected = dict(camera=True, underwater=False, attached=True, effect_shader=True,
                    mask_shader=True, volume=phase != "volume-off", material=wet, active=wet,
                    full_screen=wet and phase != "shallow")
    if span["spans"] is not wet or any(row[k] is not v for k, v in expected.items()):
        return False
    for k in ("width", "height_px", "mask_width", "depth_width", "passes", "masks", "samples"):
        if type(row[k]) is not int or row[k] < 0:
            return False
    if (not row["width"] or not row["height_px"] or row["passes"] != wet or row["masks"] != wet
            or wet and not row["mask_width"] == row["depth_width"] == row["width"]
            or any(type(row[k]) is not bool for k in ("hdr", "msaa"))
            or any(row[k] != initial[k] for k in ("width", "height_px", "hdr", "msaa", "samples"))):
        return False
    # Only the camera submerges. Never copy the reported positions into the summary.
    for k in ("height", "y"):
        if not _number(row[k]) or not (row[k] < 0 if wet else row[k] > 0):
            return False
    factor = row["factor"]
    if not _number(factor) or factor <= 0:
        return False
    for k in ("source", "density", "effect_density"):
        values = row[k]
        if type(values) is not list or len(values) != 3 or not all(_number(v) and v >= 0 for v in values):
            return False
    return any(row["density"]) and all(
        math.isclose(src * factor, density, rel_tol=1e-4)
        and math.isclose(effect, density if wet else 0, rel_tol=1e-4)
        for src, density, effect in zip(row["source"], row["density"], row["effect_density"]))


def _pixels(path, count):
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_size != count * PIXEL.size:
        raise ValueError
    with path.open("rb") as stream:
        while count:
            n = min(count, 65536)
            data = stream.read(n * PIXEL.size)
            if len(data) != n * PIXEL.size:
                raise ValueError
            yield from PIXEL.iter_unpack(data)
            count -= n


def _plane(path, count):
    # Volume-off can have zero alpha on a perfectly valid RGB scene.
    black = nonfinite = saturated = 0
    red = green = blue = squares = adjacent = 0.
    low, high, last = math.inf, -math.inf, None
    for r, g, b, a in _pixels(path, count):
        if not math.isfinite(r + g + b + a):
            nonfinite += 1
            continue
        if r == g == b == 0:
            black += 1
        if abs(r) == 65504 or abs(g) == 65504 or abs(b) == 65504:
            saturated += 1
        red += r
        green += g
        blue += b
        y = .2126*r + .7152*g + .0722*b
        if y < low:
            low = y
        if y > high:
            high = y
        squares += y*y
        if last is not None:
            adjacent += (y-last)*(y-last)
        last = y

    summary = dict(ok=False, black=black, nonfinite=nonfinite, saturated=saturated)
    n = count - nonfinite
    if n:
        rgb = [red/n, green/n, blue/n]
        mean = .2126*rgb[0] + .7152*rgb[1] + .0722*rgb[2]
        variance = max(0., squares/n - mean*mean)
        sd = math.sqrt(variance)
        # Independent pixel noise has adjacent mean square difference ~2x its
        # variance. Require spatial structure, allowing texture and screen edges.
        noise = adjacent / ((n-1)*variance) if n > 1 and variance else 0.
        # Allow sparse true blacks and HDR highlights, but reject blank, nearly
        # flat or near-black scenes even if an isolated bright pixel survives.
        ok = (not nonfinite and not saturated and black <= .01*n and mean >= 2**-14
              and .005*mean < sd < 8*mean and (n < 256 or noise < 1.5))
        summary.update(ok=ok, rgb=[round(v, 7) for v in rgb], luma_min=low, luma_max=high,
                       luma_mean=round(mean, 7), luma_sd=round(sd, 7), noise=round(noise, 4))
    return summary


def _change(before, after, count):
    changed = 0
    total = 0.
    for (r, g, b, _), (x, y, z, _) in zip(_pixels(before, count), _pixels(after, count), strict=True):
        delta = abs(x-r) + abs(y-g) + abs(z-b)
        if delta:
            changed += 1
            total += delta
    return changed, total/(3*count)


def _similar(left, right, *, lighting_changed=False):
    """Same pose in a moving scene. Allow lighting drift and animated water."""
    a, b = left["rgb"], right["rgb"]
    lo, hi = sorted((left["luma_sd"], right["luma_sd"]))
    # The volume control can brighten or dim the scene. Require only that
    # it doesn't lose most of the signal or contrast (a factor of four).
    drift = .75 if lighting_changed else .4
    return (sum(abs(x-y) for x, y in zip(a, b)) <= drift * max(sum(a), sum(b))
            and lo >= (.25 if lighting_changed else .4) * hi)


def underwater_report(events, directory):
    """Return only fixed protocol labels and per-view statistics, never file paths or telemetry."""
    views = {}
    try:
        rows = [r for r in events if r.get("event") in ("dive", "water_pass")]
        if [(r["event"], r["phase"]) for r in rows] != [
                (event, phase) for phase in PHASES for event in ("dive", "water_pass")]:
            return dict(ok=False, reason="phase coverage", views=views)
        if not all(_valid(row, span, rows[0]) for row, span in zip(rows[::2], rows[1::2])):
            return dict(ok=False, reason="camera or pass state", views=views)
        depth = {row["phase"]: row["y"] for row in rows[::2]}
        if not all(math.isclose(depth[k], depth["seabed"], abs_tol=.1) for k in ("volume-off", "repeat")):
            return dict(ok=False, reason="seabed camera moved", views=views)
        count = rows[0]["width"] * rows[0]["height_px"]
        for phase in PHASES:
            files = {k: Path(directory) / f"{phase}-{k}.rgba16f" for k in PLANES}
            planes = {k: _plane(path, count) for k, path in files.items()}
            ok = all(p["ok"] for p in planes.values())
            view = views[phase] = dict(ok=False, pixels=count, **planes)
            if not (planes["before"]["nonfinite"] or planes["after"]["nonfinite"]):
                changed, delta = _change(files["before"], files["after"], count)
                view.update(changed=changed, mean_abs_rgb_change=round(delta, 7))
                if phase in ("air", "return"):
                    ok &= changed == 0
                else:
                    ok &= changed >= .01*count and delta > .001*planes["before"]["luma_mean"]
            view["ok"] = ok
        for phase, control in (("seabed", "volume-off"), ("repeat", "seabed"), ("return", "air")):
            view, ref = views[phase], views[control]
            view["consistent"] = all(
                view[k]["ok"] and ref[k]["ok"]
                and _similar(view[k], ref[k], lighting_changed=control == "volume-off" and k != "opaque")
                for k in PLANES)
            view["ok"] &= view["consistent"]
    except (AttributeError, KeyError, OSError, OverflowError, TypeError, ValueError, struct.error):
        return dict(ok=False, reason="invalid observation or readback", views=views)
    return dict(ok=all(v["ok"] for v in views.values()), views=views)
