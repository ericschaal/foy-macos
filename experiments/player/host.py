"""Use the game's private-by-code menu in a separate diagnostic profile."""
import argparse
from collections import Counter
import json
import math
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import tempfile

if __package__:
    from .lobby import BUILD, TEST, check_bundle, read_events
else:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from lobby import BUILD, TEST, check_bundle, read_events
from compatibility.metal_log import ENVIRONMENT, Validation


# Let the game resolve its own Low defaults. Override only its frame pacing.
LOW_SETTINGS = dict(CurrentPresetIndex=1, VSyncCount=0, FPSLimit=30)
PRESET_POLICIES = {"presets": "taa", "shared": "taa-shared", "menu": "game"}
AA_POLICIES = {"apply": "taa", "restart": "taa", **PRESET_POLICIES}
# Independent expectations from the supported build's serialized graphics presets.
# Each tuple is (menu index, game AA, mip limit, shadow metres, anisotropy, HBAO).
PRESET_WINDOWS = {
    "low":        (1, 0, 2, 500, 0, 2),
    "high":       (3, 2, 0, 700, 1, 3),
    "ultra":      (4, 2, 0, 700, 1, 4),
    "fxaa":       (4, 1, 0, 700, 1, 4),
    "low_return": (1, 0, 2, 500, 0, 2),
}


def verify_profile(root, reload):
    if (root.is_symlink() or root.resolve() != root.absolute()
            or root.exists() and not root.is_dir()):
        raise ValueError("The diagnostic save root must be a private directory")
    world = False
    for folder in ("saves", "saves_coop"):
        data = root / folder
        if data.is_symlink() or data.exists() and not data.is_dir():
            raise ValueError("Linked profiles cannot be used for host tests")
        for path in data.rglob("*"):
            if path.is_symlink():
                raise ValueError("Linked saves cannot be used for host tests")
            if path.is_file():
                if not reload:
                    raise ValueError("Use --reload or rebuild with --diagnostic --fresh-profile")
                if folder == "saves_coop" and path.name == "world_coop.sav" and path.stat().st_size:
                    world = True
    if reload and not world:
        raise ValueError("The diagnostic world has no saved state")


def prepare_low_memory(root, reload):
    """Only invoked after verifying the signed, disposable profile."""
    settings = root / "GraphicsSettings.json"
    if settings.is_symlink() or root.is_symlink() or root.resolve() != root.absolute():
        raise ValueError("Linked graphics preferences cannot be used for host tests")
    if reload:
        if not settings.is_file():
            raise ValueError("The saved test profile lacks graphics preferences")
        current = json.loads(settings.read_text())
        if any(current.get(k) != v for k, v in LOW_SETTINGS.items()):
            raise ValueError("Use a new low-memory diagnostic world for this comparison")
    else:
        root.mkdir(mode=0o700, exist_ok=True)
        with settings.open("x") as f:
            json.dump(LOW_SETTINGS, f)


def memory_report(text):
    """Parse only the tested player's output from macOS /usr/bin/time -l."""
    fields = {"maximum resident set size": "peak_rss_bytes", "peak memory footprint": "peak_footprint_bytes"}
    return {fields[key]: int(value) for value, key in re.findall(
        r"^[ \t]*(\d+)[ \t]+(maximum resident set size|peak memory footprint)[ \t]*$", text, re.M)}


def gameplay_metrics(events):
    """Take only full frame windows within the last uninterrupted playable interval."""
    played = [e for e in events if e["event"] == "playable" and "seconds" in e]
    if len(played) != 1:
        return {}
    end = played[0]["t"]
    start = end - played[0]["seconds"]
    rows = [e for e in events if e["event"] == "frames" and start <= e["t"] <= end]
    fps = [e["fps"] for e in rows[1:]]
    result = dict(play_seconds=played[0]["seconds"], full_windows=len(fps))
    if fps:
        result.update(min_fps=min(fps), median_fps=statistics.median(fps), max_fps=max(fps))
    return result


def ready_world(row, reload):
    return (row["private"] and row["master"] and row["players"] == 1
            and all(row[k] for k in ("spawned", "host_ready", "loaded", "control", "clear", "can_save"))
            and not row["video"] and (row["restored"] or not reload))


def phase_counts(events, reload):
    """Keep the original severity and only report phases for observed errors."""
    phase = "loading"
    counts = dict(loading=0, gameplay=0, saving=0, exit=0)
    for event in events:
        if event["event"] == "world":
            phase = "gameplay" if ready_world(event, reload) else "loading"
        elif event["event"] == "host":
            if event["stage"] in ("save_menu", "saving"):
                phase = "saving"
            elif event["stage"] in ("quit_menu", "quit_confirm", "return"):
                phase = "exit"
        elif event["event"] in ("host_stop", "quit_requested"):
            phase = "exit"
        elif event["event"] == "unity_log" and event["severity"] != "Warning":
            counts[phase] += 1
    return counts


def evaluate(events, version, reload, *, validate=False, look=False):
    def events_of(kind):
        return [event for event in events if event["event"] == kind]

    clients = events_of("status")
    worlds = events_of("world")
    profiles = events_of("profile")
    verified = [r for r in clients if all(r.get(key) for key in
                ("steam_identity_verified", "steam_initialized", "steam_app_matches",
                 "steam_logged_on", "platform_joined")) and r["photon_version"] == version]
    private = [r for r in worlds if r["private"] and r["master"] and r["players"] == 1]
    ready = any(ready_world(r, reload) for r in private)
    checks = dict(metal=any(e["renderer"] == "Metal" for e in events_of("started")),
                isolated=len(profiles) == 1 and profiles[0]["isolated"] and profiles[0].get("host_test"),
                steam=bool(verified), lobby=any(r["photon_state"] == "JoinedLobby" for r in verified),
                room=any(r["in_room"] and r["players"] == 1 and r["photon_state"] == "Joined" for r in verified),
                solo=bool(clients) and all(r["players"] <= 1 for r in clients + worlds),
                private_host=bool(private), gameplay_ready=ready,
                movement=any(e["moved"] and .1 < e["metres"] < 10 for e in events_of("movement")),
                sustained=any(e["restored"] == reload for e in events_of("playable")),
                save_or_restore=(any(w["restored"] for w in private) if reload else
                                 any(s["complete"] for s in events_of("save"))),
                completed=[e["reason"] for e in events_of("host_stop")] == ["complete"],
                closed=len(events_of("quitting")) == 1 and not events_of("probe_error"))
    if look:
        checks["look"] = reload and [(e["turn"], e["ok"]) for e in events_of("look")] == [
            (i, True) for i in range(1, 5)]
    if validate:
        rows = events_of("shadows")
        checks["shadow_data"] = (len(rows) == 1 and rows[0]["lights"] > 0
                                 and rows[0]["cascades"] in (1, 2, 4)
                                 and rows[0]["valid"] == rows[0]["lights"] * rows[0]["cascades"])
    return checks


def check_flicker(events):
    rows = [r for r in events if r["event"] == "flicker"]
    return ([r["aa"] for r in rows] == [0, 1, 2]
            and all((r["width"], r["height"], r["count"], r["mip_limit"]) == (1280, 720, 90, 2)
                    and r["travel"] < .05 and r["turn"] < .1 for r in rows))


def temporal_support(events):
    support = [e for e in events if e["event"] == "temporal"]
    if len(support) != 1:
        return False
    info = support[0]
    return (info["supported"] and info["motion_vectors"] and info["targets"] >= 2
            and info["shader"] and info["passes"] >= 2)


def valid_route(underwater, walk, reload, play_seconds, **options):
    incompatible = ("look", "capture", "flicker", "temporal", "lighting", "shadow_study",
                    "shadow_trace", "performance", "controllers", "pad_test", "trace_errors",
                    "check_taa", "warm_timing", "prepare_shaders")
    return (not underwater and not walk or (reload and underwater != walk and
            (not walk or play_seconds >= 45) and not any(options.get(k) for k in incompatible)))


def walk_report(events, seconds):
    """Check actual travel and regular samples from one uninterrupted private reload."""
    try:
        rows = [r for r in events if r.get("event") == "walk"]
        if not rows or rows[-1]["complete"] is not True or any(r["complete"] is not False for r in rows[:-1]):
            raise ValueError
        last = rows[-1]
        counters = ("turns", "dispatches", "sends", "bytes_in", "bytes_out", "resent")
        measures = ("seconds", "metres", "furthest", "max_gap")
        if (any(type(r[k]) is not int or r[k] < 0 for r in rows for k in (*counters, "in_flight"))
                or any(type(r[k]) not in (int, float) or not math.isfinite(r[k]) or r[k] < 0
                       for r in rows for k in measures)
                or any(r["furthest"] > r["metres"] + .01 for r in rows)
                or any(b[k] < a[k] for a, b in zip(rows, rows[1:]) for k in (*counters, *measures))):
            raise ValueError
        ok = (seconds >= 45 and rows[0]["seconds"] < 6 and last["seconds"] >= seconds
              and last["turns"] >= 1 and last["metres"] >= seconds and last["furthest"] >= 3
              and last["max_gap"] < 8 and
              all(0 < b["seconds"] - a["seconds"] < 8 for a, b in zip(rows, rows[1:]))
              and all(last[k] > rows[0][k] for k in ("dispatches", "sends", "bytes_in", "bytes_out")))
        return dict(ok=ok, observations=len(rows), max_in_flight=max(r["in_flight"] for r in rows),
                    **{k: last[k] for k in measures}, turns=last["turns"],
                    delta={k: last[k] - rows[0][k] for k in counters if k != "turns"})
    except (AttributeError, KeyError, TypeError, ValueError, OverflowError):
        return dict(ok=False)


def valid_override_mode(check_taa, reload, low_memory, **options):
    other = ("look", "capture", "validate", "flicker", "temporal", "lighting", "shadow_study",
             "shadow_trace", "performance", "controllers", "pad_test")
    return check_taa is None or (check_taa in AA_POLICIES and reload and low_memory
                                 and not any(options.get(k) for k in other))


def override_settings(test, profile, require_off, *, mode="apply"):
    """Read only the verified disposable player's policy and graphics choice."""
    def unique(pairs):
        obj = dict(pairs)
        if len(obj) != len(pairs):
            raise ValueError("Duplicate diagnostic settings key")
        return obj

    def read(path, limit):
        if (path.is_symlink() or not path.is_file() or path.stat().st_nlink != 1
                or path.stat().st_size > limit):
            raise ValueError("Expected unlinked diagnostic settings files")
        obj = json.loads(path.read_text(encoding="utf-8-sig"), object_pairs_hook=unique)
        if not isinstance(obj, dict):
            raise ValueError("Expected diagnostic settings object")
        return obj

    policy = read(test / "foy-fixes.json", 4096)
    if policy != dict(version=1, aa=AA_POLICIES[mode]) or type(policy["version"]) is not int:
        raise ValueError(f"Expected version 1 and aa={AA_POLICIES[mode]} only in the diagnostic policy")
    prefs = read(profile / "GraphicsSettings.json", 16384)
    saved = prefs.get("Antialiasing")
    if type(saved) is not int or saved not in range(4) or require_off and saved != 0:
        raise ValueError("Expected a saved game AA choice, Off for the restart test")
    if require_off and mode in PRESET_POLICIES:
        low = dict(LOW_SETTINGS, TextureQuality=2, ShadowDistance=500, ShadowResolution=2,
                   AnisotropicFiltering=0, VolumetricLighting=2, FoliageQuality=0, HBAO=2)
        if any(type(prefs.get(k)) not in (int, float) or prefs[k] != v for k, v in low.items()):
            raise ValueError("Expected the Low preset and original frame pacing after the comparison")
    return saved


def preset_window(row, temporal):
    keys = ("preset", "game_aa", "mip_limit", "shadows_m", "anisotropy", "occlusion")
    integers = ("preset", "mip_limit", "anisotropy", "occlusion", "effective_aa", "intervals", "unity_level")
    return (all(type(row.get(k)) is int for k in integers) and row["unity_level"] >= 0
            and tuple(row.get(k) for k in keys) == PRESET_WINDOWS.get(row.get("phase"))
            and row["effective_aa"] == (3 if temporal else row["game_aa"])
            and row.get("saved") is True and row["intervals"] >= 16
            and row["advances"] == (row["intervals"] if temporal else 0))


def check_taa_override(events, mode, initial):
    """Require the public AA field, expected camera sampling and uninterrupted private play."""
    if type(initial) is not int or initial not in range(4):
        return False
    presets = mode in PRESET_POLICIES
    temporal = mode != "menu"
    if mode == "apply":
        expected = [("initial", 1280, 720, initial), ("resized", 1600, 900, 0), ("restored", 1280, 720, 0)]
    elif mode == "restart" and initial == 0:
        expected = [("restart", 1280, 720, 0)]
    elif presets:
        expected = [(phase, 1280, 720, values[1]) for phase, values in PRESET_WINDOWS.items()]
    else:
        return False
    ready = finished = False
    observed = []
    for row in events:
        if row["event"] == "world":
            ready = ready_world(row, True)
            if observed and not finished and not ready:
                return False
        elif row["event"] == "taa_override":
            fields = ("width", "height", "game_aa", "advances")
            if (not ready or finished or any(type(row.get(k)) is not int for k in fields)
                    or row.get("unchanged") is not True or row.get("active") is not temporal
                    or type(row.get("motion_depth")) is not bool
                    or temporal and (row["advances"] < 16 or not row["motion_depth"])
                    or presets and not preset_window(row, temporal)):
                return False
            observed.append((row.get("phase"), row["width"], row["height"], row["game_aa"]))
        elif row["event"] == "playable":
            if finished or not ready or row.get("restored") is not True:
                return False
            finished = True
    return finished and observed == expected


def check_temporal(events, width, height):
    """Require actual temporal sampling and the same camera path at both settings."""
    if not temporal_support(events):
        return False
    rows = [e for e in events if e["event"] in ("flicker", "pan")]
    expected = [(event, aa, count) for aa in (1, 3) for event, count in (("flicker", 120), ("pan", 90))]
    if [(r["event"], r["aa"], r["count"]) for r in rows] != expected:
        return False
    return all((r["width"], r["height"], r["mip_limit"]) == (width, height, rows[0]["mip_limit"])
               and r["jittered"] == (r["count"] if r["aa"] == 3 else 0)
               and 0 <= r["travel"] < .05 and 0 <= r["return_angle"] < .1
               and (0 <= r["turn"] < .1 if r["event"] == "flicker" else abs(r["turn"] - 7.2) < .1)
               for r in rows)


def check_lighting(events):
    rows = [e for e in events if e["event"] == "lighting"]
    variants = [
        ("reference", {}),
        ("scattering", dict(volume=1, blur_scattering=False)),
        ("lighting", dict(volume=3, blur_light=True)),
        ("ambient", dict(occlusion=3, resolution=0)),
        ("shadow", dict(shadow=3)),
        ("filter", dict(filter=2)),
        ("shadowless", dict(shadows=0)),
        ("volume-off", dict(fog_active=False)),
        ("ambient-off", dict(occlusion_active=False)),
        ("repeat", {}),
    ]
    if [r["case"] for r in rows] != [name for name, _ in variants]:
        return False
    expected = dict(aa=1, count=90, width=1280, height=720, mip_limit=2, volume=2,
                    fog_active=True, blur_light=False, blur_scattering=True,
                    occlusion_active=True, occlusion=2, resolution=1,
                    shadow=rows[0]["shadow"], filter=rows[0]["filter"], shadows=rows[0]["shadows"])
    return all((expected | change).items() <= r.items() and (not change or (expected | change) != expected)
               and 0 <= r["travel"] < .05 and 0 <= r["turn"] < .1
               for r, (_, change) in zip(rows, variants, strict=True))


def check_shadow_study(events):
    rows = [e for e in events if e["event"] == "shadow_study"]
    variants = [
        ("reference", {}), ("hard", dict(shadows=1)), ("near", dict(distance=200)),
        ("near-fixed", dict(distance=200)), ("projection", dict(projection=0)),
        ("two-cascades", dict(cascades=2)), ("probes-off", dict(probes=False)),
        ("clouds-off", dict(cloud_shadows=False)), ("shadowless", dict(shadows=0)), ("repeat", {}),
    ]
    if [r["case"] for r in rows] != [name for name, _ in variants]:
        return False
    expected = dict(aa=1, count=90, width=1280, height=720, mip_limit=2, volume=2,
                    fog_active=True, blur_light=False, blur_scattering=True,
                    occlusion_active=True, occlusion=2, resolution=1, shadows=2, shadow=2,
                    projection=1, filter=0, cascades=4, probes=True, distance=500, cloud_shadows=True)
    original = rows[0]["split_m"]
    if len(original) != 3 or not 0 < original[0] < original[1] < original[2] < 200:
        return False
    for r, (name, change) in zip(rows, variants, strict=True):
        scale = .4 if name == "near" else 1
        if (not (expected | change).items() <= r.items()
                or not (0 <= r["travel"] < .05 and 0 <= r["turn"] < .1)
                or len(r["split_m"]) != 3 or not all(abs(s * scale - v) < .002
                                                       for s, v in zip(original, r["split_m"]))):
            return False
    return True


def check_shadow_trace(events, directory, temporal=False):
    rows = [e for e in events if e["event"] == "shadow_trace"]
    if [row["case"] for row in rows] != ["reference", "geometric", "balanced", "projection", "repeat"]:
        return False
    if temporal and not temporal_support(events):
        return False
    expected = dict(aa=3 if temporal else 1, jittered=90 if temporal else 0,
                    count=90, width=1280, height=720, mip_limit=2, volume=2, shadows=2,
                    fog_active=True, blur_light=False, blur_scattering=True,
                    occlusion_active=True, occlusion=2, resolution=1,
                    shadow=2, filter=0, cascades=4, probes=True, distance=500, cloud_shadows=True)
    if len(rows[0]["split_m"]) != 3:
        return False
    first, second, third = rows[0]["split_m"]
    if not 0 < first < second < third < 500:
        return False
    for row in rows:
        name = row["case"]
        if (not expected.items() <= row.items() or row["projection"] != int(name != "projection")
                or not (0 <= row["travel"] < .05 and 0 <= row["turn"] < .1)):
            return False
        splits = first, second, third
        if name == "geometric":
            splits = first, second, math.sqrt(second * 500)
        if name == "balanced":
            scale = (first / 500) ** (1 / 3)
            splits = first, scale * scale * 500, scale * 500
        if len(row["split_m"]) != 3 or not all(abs(a - b) < .01 for a, b in zip(row["split_m"], splits)):
            return False
        group = [e for e in events if e["event"] == "cascade" and e["case"] == name]
        if [e["i"] for e in group] != list(range(4)) or any(min(e["atlas"], e["height"]) <= 0 for e in group):
            return False
        try:
            from experiments.player.shadow_trace import verify_trace
            verify_trace(directory / name, row["width"], row["height"], row["count"])
        except (OSError, ValueError, TypeError, KeyError):
            return False
    return True


def controller_report(events):
    """Keep initial enumeration separate from any sample taken after the stick test."""
    rows = [r for r in events if r["event"].startswith("controllers") or r["event"] in ("pad_ready", "pad_play")]
    if not rows or rows[0]["event"] != "controllers_begin":
        return dict(ok=False, reason="Controller query did not finish")
    start = rows[0]
    # Older probes had neither a mode flag nor session opt-in evidence.
    current = "pad_test" in start
    if current and type(start["pad_test"]) is not bool:
        return dict(ok=False, reason="Invalid controller test mode")
    expected = ["controllers_begin", "controllers"]
    if start.get("pad_test"):
        expected += ["pad_ready", "controllers_late", "pad_play"]
    elif not current and any(r["event"].startswith("pad_") for r in rows):
        expected += ["pad_ready", "pad_play"]
    if [r["event"] for r in rows] != expected + ["controllers_end"]:
        return dict(ok=False, reason="Controller query did not finish")
    if (start.get("licensed") is not True or start.get("initialized") is not True
            or rows[-1].get("shutdown") is not True):
        return dict(ok=False, reason="Steam Input was unavailable or failed to close")
    fields = ("unity_gamepads", "unity_joysticks", "xbox_paths", "playstation_paths",
              "other_paths", "steam_connected", "steam_emulated", "steam_slots")
    layouts = ("mac_xbox_layout", "windows_xbox_layout", "dualshock_layout", "dualsense_layout")
    ps = ("steam_playstation_connected", "steam_playstation_emulated")
    flags = ("steam_playstation_opted_in", "sample_focused")
    hid = ("xbox_hid_active", "xbox_hid_unmatched")
    samples = []
    for row in rows:
        if row["event"] not in ("controllers", "controllers_late"):
            continue
        if row.get("steam_sampled") is not True or (not current and any(k in row for k in ps + flags)):
            return dict(ok=False, reason="Incomplete Steam Input sample")
        counts = fields + (ps if current else ())
        if current or any(k in row for k in hid):
            counts += hid
        booleans = layouts + (flags if current else ())
        if (not all(type(row.get(k)) is int and row[k] >= 0 for k in counts)
                or not all(type(row.get(k)) is bool for k in booleans)
                or row["unity_gamepads"] != row["xbox_paths"] + row["playstation_paths"] + row["other_paths"]
                or not row["steam_emulated"] <= row["steam_connected"] <= 16
                or not row["steam_emulated"] <= row["steam_slots"] <= 4):
            return dict(ok=False, reason="Inconsistent controller counts")
        if current:
            connected, emulated = (row[k] for k in ps)
            if (not emulated <= connected <= row["steam_connected"]
                    or not 0 <= row["steam_emulated"] - emulated <= row["steam_connected"] - connected):
                return dict(ok=False, reason="Inconsistent PlayStation counts")
        samples.append({k: row[k] for k in counts + booleans})
    return dict(ok=True, **samples[0], late=samples[1] if len(samples) == 2 else None)


def pad_report(events):
    rows = [r for r in events if r["event"] in ("pad_ready", "pad_play")]
    if [r["event"] for r in rows] != ["pad_ready", "pad_play"]:
        return dict(ok=False, reason="Interactive controller check did not finish")
    # Historical pad-only fixtures establish gameplay but have no late sample.
    late = None
    if any(r["event"].startswith("controllers") for r in events):
        query = controller_report(events)
        if not query["ok"]:
            return query
        late = query["late"]
    response = {k: rows[1].get(k) is True for k in ("playstation", "xbox", "movement", "camera",
                                                   "focused", "left", "right")}
    passed = (response["playstation"] or response["xbox"]) and all(
        response[k] for k in ("movement", "camera", "focused", "left", "right"))
    return dict(ok=passed, late_sampled=late is not None, **response)


def valid_metal_frame(metal_frame, reload, **options):
    allowed = {"seconds", "play_seconds", "low_memory"}
    return not metal_frame or reload and not any(v for k, v in options.items() if k not in allowed)


def has_metal_frame(directory, events):
    frames = [e for e in events if e["event"] == "metal_frame"]
    path = directory / "frame.gputrace" / "capture"
    return (len(frames) == 1 and all(type(frames[0].get(k)) is int and frames[0][k] > 0
                                     for k in ("width", "height"))
            and path.resolve() == path.absolute() and path.is_file() and path.stat().st_size > 0)


def run(seconds, reload, capture, validate=False, look=False, low_memory=False, play_seconds=12, flicker=False,
        performance=None, temporal=False, lighting=False, shadow_study=False, controllers=False, pad_test=False,
        shadow_trace=False, check_taa=None, trace_errors=False, warm_timing=False, prepare_shaders=False,
        underwater=False, walk=False, metal_frame=False):
    if not valid_metal_frame(**locals()):
        raise ValueError("--metal-frame requires an isolated reload without other tests")
    if not valid_route(**locals()):
        raise ValueError("Use --underwater or --walk with --reload alone. Walking requires at least 45 seconds of play.")
    if not valid_override_mode(**locals()):
        raise ValueError("--check-taa requires --reload --low-memory without other tests or captures")
    exe, version, identifier = check_bundle(host=True)
    if subprocess.run(["/usr/bin/pgrep", "-x", exe.name], stdout=subprocess.DEVNULL).returncode != 1:
        raise RuntimeError("Cannot confirm that the game is closed. Skipping the private host test.")
    root = Path.home() / "Library/Application Support" / identifier
    verify_profile(root, reload)
    if metal_frame and shutil.disk_usage(BUILD).free < 10 * 1024**3:
        raise RuntimeError("Allow 10 GiB of free space for the Metal trace and its working files")
    if low_memory:
        prepare_low_memory(root, reload)
    if check_taa:
        initial_aa = override_settings(TEST, root, check_taa == "restart", mode=check_taa)
    logs = BUILD / "logs"
    logs.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix="reload-" if reload else "host-", dir=logs))
    print(f"Private local run at {directory}", flush=True)
    env = dict(os.environ, FOY_PROBE_DIR=str(directory), FOY_PROBE_SECONDS=str(seconds),
               FOY_PROBE_MENU="private-reload" if reload else "private-host",
               FOY_PROBE_LOOK="1" if look else "0",
               FOY_PROBE_UNDERWATER="1" if underwater else "0",
               FOY_PROBE_WALK="1" if walk else "0",
               FOY_PROBE_CHECK_TAA="presets" if check_taa == "shared" else check_taa or "",
               FOY_PROBE_TRACE_ERRORS="1" if trace_errors else "0",
               FOY_PROBE_METAL_FRAME="1" if metal_frame else "0",
               FOY_PROBE_WARM_TIMING="1" if warm_timing else "0",
               FOY_PROBE_FLICKER="1" if flicker else "0",
               FOY_PROBE_TEMPORAL="1" if temporal else "0",
               FOY_PROBE_LIGHTING="trace" if shadow_trace else "shadows" if shadow_study else "1" if lighting else "0",
               FOY_PROBE_CONTROLLERS="1" if controllers else "0",
               FOY_PROBE_PAD_TEST="1" if pad_test else "0",
               FOY_PROBE_PERFORMANCE=("1" if performance == "single" else performance or ""),
               FOY_PROBE_PLAY_SECONDS=str(play_seconds),
               FOY_PROBE_SCREENSHOTS="1" if capture else "0")
    if metal_frame:
        env["MTL_CAPTURE_ENABLED"] = "1"
    if validate:
        env.update(ENVIRONMENT)
        env["FOY_PROBE_SHADOWS"] = "1"
    width, height = (1280, 720) if low_memory else (1920, 1080)
    stats = directory / "process.txt"
    startup = ()
    if prepare_shaders:
        from converter.settings import PREPARE_ARGS
        startup = PREPARE_ARGS
    with (directory / "console.log").open("xb") as f:
        result = subprocess.run(["/usr/bin/time", "-l", "-o", stats, exe, *startup, "-screen-fullscreen", "0",
                                 "-screen-width", str(width), "-screen-height", str(height),
                                 "-logFile", directory / "Player.log"],
                                cwd=TEST, stdout=f, stderr=subprocess.STDOUT, env=env)
    events, complete = read_events(directory / "events.jsonl")
    tests = evaluate(events, version, reload, validate=validate, look=look)
    tests["telemetry_intact"] = complete
    if metal_frame:
        tests["metal_frame"] = has_metal_frame(directory, events)
    metrics = gameplay_metrics(events)
    keys = ("width", "height", "preset", "mip_limit", "vsync", "target_fps", "shadows_m", "textures")
    display = [{key: e[key] for key in keys if key in e} for e in events if e["event"] == "display"]
    if play_seconds > 12:
        tests["duration"] = metrics.get("play_seconds", 0) >= play_seconds
    if low_memory:
        requested = dict(width=width, height=height, preset=1, mip_limit=2, vsync=0, target_fps=30)
        tests["low_memory"] = len(display) == 1 and requested.items() <= display[0].items()
    if check_taa:
        try:
            saved_off = override_settings(TEST, root, True, mode=check_taa) == 0
        except (ValueError, OSError):
            saved_off = False
        observed = check_taa_override(events, check_taa, initial_aa)
        tests["taa_override"] = saved_off and observed and tests["low_memory"]
    if flicker:
        tests["flicker"] = check_flicker(events)
    if temporal and not shadow_trace:
        tests["temporal"] = check_temporal(events, width, height)
    if lighting:
        tests["lighting"] = check_lighting(events)
    if shadow_study:
        tests["shadow_study"] = check_shadow_study(events)
    if shadow_trace:
        tests["shadow_trace"] = check_shadow_trace(events, directory, temporal)
    if controllers:
        devices = controller_report(events)
        tests["controller_query"] = devices["ok"]
    if pad_test:
        pad = pad_report(events)
        tests["controller_play"] = pad["ok"]
    kinds = Counter(e["category"] for e in events if e["event"] == "unity_log" and e["severity"] != "Warning")
    errors = max([int(r.get("errors", 0)) for r in events] + [sum(kinds.values())])
    report = dict(checks=tests, version=version, reload=reload, return_code=result.returncode,
                  errors=errors, error_categories=dict(kinds), errors_by_phase=phase_counts(events, reload),
                  validation=validate, gameplay=metrics, display=display,
                  stages=[e["stage"] for e in events if e["event"] == "host"],
                  stop=[e["reason"] for e in events if e["event"] == "host_stop"],
                  ok=all(tests.values()) and result.returncode == 0 and not errors)
    if stats.is_file():
        report.update(memory_report(stats.read_text()))
    player_log = directory / "Player.log"
    if player_log.is_file():
        from experiments.player.errors import read_log
        report["job_temp"] = read_log(player_log)["job_temp"]
    if check_taa:
        report["taa_override"] = dict(mode=check_taa, saved_off_before=initial_aa == 0, saved_off_after=saved_off,
                                      verified_windows=observed, ok=tests["taa_override"])
        if check_taa in PRESET_POLICIES:
            fields = ("phase", "preset", "unity_level", "mip_limit", "shadows_m", "anisotropy", "occlusion",
                      "game_aa", "effective_aa", "active", "advances", "intervals", "motion_depth", "saved")
            report["taa_override"]["windows"] = [
                {k: row.get(k) for k in fields} for row in events if row["event"] == "taa_override"]
    if controllers:
        report["controllers"] = devices
    if pad_test:
        report["controller_play"] = pad
    if walk:
        report["walk"] = walk_report(events, play_seconds)
        tests["walk"] = report["walk"]["ok"]
        report["ok"] &= tests["walk"]
    if underwater:
        from experiments.player.underwater import underwater_report
        report["underwater"] = underwater_report(events, directory)
        tests["underwater"] = report["underwater"]["ok"]
        report["ok"] &= tests["underwater"]
    if warm_timing:
        from converter import settings
        from experiments.player.warm_timing import warm_timing_report, warmup_report
        timing = warm_timing_report(events, reload=reload)
        warm = warmup_report(events, enabled=prepare_shaders or settings.read(TEST).get("prewarm", False),
                            prepare=prepare_shaders)
        report["shader_warmup"] = warm
        report["warm_timing"] = timing
        tests["shader_warmup"] = warm["ok"]
        tests["warm_timing"] = timing["ok"]
        report["ok"] &= timing["ok"] and warm["ok"]
    if performance:
        from experiments.player.performance import performance_report
        comparison = performance_report(events, compare=performance == "compare", matrix=performance == "matrix",
                                        temporal=performance == "temporal")
        report["performance"] = comparison
        tests["performance"] = comparison["ok"]
        report["ok"] &= comparison["ok"]
    if validate:
        report["metal_validation"] = Validation.report(directory)
        report["ok"] &= report["metal_validation"]["ok"]
    text = json.dumps(report, indent=2)
    (directory / "summary.json").write_text(text + "\n")
    print(text)
    return 0 if report["ok"] else 1


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reload", action="store_true", help="Reload this test profile's quicksave")
    parser.add_argument("--seconds", type=int, default=190, help="In-game timeout in seconds")
    parser.add_argument("--capture", action="store_true", help="Keep local game frames in the private logs directory")
    parser.add_argument("--metal-frame", action="store_true",
                        help="Save a private Xcode GPU trace of one gameplay frame during --reload")
    parser.add_argument("--trace-errors", action="store_true",
                        help="Observe managed error callers, ocean readiness and controller lifetime")
    parser.add_argument("--walk", action="store_true",
                        help="Walk a dry route in an isolated private reload for --play-seconds (45–180)")
    parser.add_argument("--underwater", action="store_true",
                        help="Check air, surface and submerged camera colors in a reloaded private world")
    parser.add_argument("--warm-timing", action="store_true",
                        help="Measure private-host frame times during startup, loading and control")
    parser.add_argument("--prepare-shaders", action="store_true", help="Time the one-launch preparation option")
    parser.add_argument("--validate", action="store_true", help="Require Apple Metal API and shader validation")
    parser.add_argument("--look", action="store_true", help="Verify four camera turns in a reloaded test world")
    parser.add_argument("--low-memory", action="store_true", help="Use a dedicated Low world at 720p and 30 FPS")
    parser.add_argument("--play-seconds", type=int, default=12, help="Require 12 to 180 seconds of control")
    parser.add_argument("--flicker", action="store_true", help="Record 90 private game frames at each AA mode")
    parser.add_argument("--temporal", action="store_true", help="Compare FXAA and TAA, or use TAA in --shadow-trace")
    parser.add_argument("--check-taa", choices=tuple(AA_POLICIES),
                        help="Check resize/restart or switch presets with TAA (presets), shared TAA (shared) or game AA (menu)")
    parser.add_argument("--lighting", action="store_true", help="Compare lighting, shadows and filtering at fixed FXAA")
    parser.add_argument("--shadow-study", action="store_true", help="Compare shadow settings at fixed FXAA")
    parser.add_argument("--shadow-trace", action="store_true", help="Read back camera depth, masks and cascade transforms")
    parser.add_argument("--controllers", action="store_true", help="Count Steam Input slots and Unity controller layouts")
    parser.add_argument("--pad-test", action="store_true", help="Prompt for two live controller stick movements")
    parser.add_argument("--performance", choices=("single", "compare", "matrix", "temporal"),
                        help="Time uncapped private gameplay")
    args = parser.parse_args(argv)
    if not valid_metal_frame(**vars(args)):
        parser.error("--metal-frame requires --reload without other tests or captures")
    if not valid_route(**vars(args)):
        parser.error("Use --underwater or --walk with --reload alone. Walking requires at least 45 seconds of play.")
    if args.prepare_shaders and not args.warm_timing:
        parser.error("--prepare-shaders requires --warm-timing")
    if args.warm_timing and any((args.capture, args.validate, args.trace_errors, args.performance, args.check_taa,
                                 args.temporal, args.flicker, args.look, args.controllers, args.pad_test, args.lighting,
                                 args.shadow_study, args.shadow_trace)):
        parser.error("--warm-timing requires a private host run without other measurements")
    if not valid_override_mode(**vars(args)):
        parser.error("--check-taa requires --reload --low-memory without other tests or captures")
    if args.pad_test:
        if any((args.look, args.temporal, args.flicker, args.performance, args.shadow_study, args.shadow_trace, args.lighting,
                args.capture, args.validate)):
            parser.error("--pad-test runs on its own in a reloaded private world")
        args.controllers = True
        args.seconds = max(args.seconds, 360)
    if not 60 <= args.seconds <= 600:
        parser.error("Use a timeout from 60 through 600 seconds")
    if args.look and not args.reload:
        parser.error("--look requires --reload")
    if args.flicker and (not args.reload or not args.low_memory or args.look or args.capture):
        parser.error("--flicker uses --reload --low-memory without --look or --capture")
    if args.temporal and (not args.reload or args.flicker or args.performance or args.look or args.capture):
        parser.error("--temporal requires --reload without other capture or timing modes")
    if args.controllers and (not args.reload or args.performance):
        parser.error("--controllers requires --reload without performance timing")
    studies = sum([args.lighting, args.shadow_study, args.shadow_trace])
    if studies and (studies > 1 or not args.reload or not args.low_memory or args.flicker
                    or (args.temporal and not args.shadow_trace)
                    or args.performance or args.look or args.capture):
        parser.error("Choose one lighting or shadow study with --reload --low-memory and no other capture or timing modes")
    if args.performance and (not args.reload or args.validate or args.flicker or args.look or args.capture):
        parser.error("--performance measures a reloaded world without validation, view changes or captures")
    if not 12 <= args.play_seconds <= 180 or args.play_seconds >= args.seconds:
        parser.error("Use 12 to 180 seconds of play and leave time for loading and exit")
    return args


if __name__ == "__main__":
    raise SystemExit(run(**vars(parse_args())))
