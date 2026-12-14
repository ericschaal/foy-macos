"""Use the game's private-by-code menu in a separate diagnostic profile."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile

if __package__:
    from .lobby import BUILD, TEST, check_bundle
else:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from lobby import BUILD, TEST, check_bundle
from compatibility.metal_log import ENVIRONMENT, Validation


# Let the game resolve its own Low defaults. Override only its frame pacing.
LOW_SETTINGS = dict(CurrentPresetIndex=1, VSyncCount=0, FPSLimit=30)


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


def check_temporal(events, width, height):
    """Require actual temporal sampling and the same camera path at both settings."""
    support = [e for e in events if e["event"] == "temporal"]
    if len(support) != 1:
        return False
    info = support[0]
    if not (info["supported"] and info["motion_vectors"] and info["targets"] >= 2
            and info["shader"] and info["passes"] >= 2):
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


def run(seconds, reload, capture, validate=False, look=False, low_memory=False, play_seconds=12, flicker=False,
        performance=None, temporal=False, lighting=False):
    exe, version, identifier = check_bundle(host=True)
    if subprocess.run(["/usr/bin/pgrep", "-x", exe.name], stdout=subprocess.DEVNULL).returncode != 1:
        raise RuntimeError("Cannot confirm that the game is closed. Skipping the private host test.")
    root = Path.home() / "Library/Application Support" / identifier
    verify_profile(root, reload)
    if low_memory:
        prepare_low_memory(root, reload)
    logs = BUILD / "logs"
    logs.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix="reload-" if reload else "host-", dir=logs))
    print(f"Private local run at {directory}", flush=True)
    env = dict(os.environ, FOY_PROBE_DIR=str(directory), FOY_PROBE_SECONDS=str(seconds),
               FOY_PROBE_MENU="private-reload" if reload else "private-host",
               FOY_PROBE_LOOK="1" if look else "0",
               FOY_PROBE_FLICKER="1" if flicker else "0",
               FOY_PROBE_TEMPORAL="1" if temporal else "0",
               FOY_PROBE_LIGHTING="1" if lighting else "0",
               FOY_PROBE_PERFORMANCE=("1" if performance == "single" else performance or ""),
               FOY_PROBE_PLAY_SECONDS=str(play_seconds),
               FOY_PROBE_SCREENSHOTS="1" if capture else "0")
    if validate:
        env.update(ENVIRONMENT)
        env["FOY_PROBE_SHADOWS"] = "1"
    width, height = (1280, 720) if low_memory else (1920, 1080)
    stats = directory / "process.txt"
    with (directory / "console.log").open("xb") as f:
        result = subprocess.run(["/usr/bin/time", "-l", "-o", stats, exe, "-screen-fullscreen", "0",
                                 "-screen-width", str(width), "-screen-height", str(height),
                                 "-logFile", directory / "Player.log"],
                                cwd=TEST, stdout=f, stderr=subprocess.STDOUT, env=env)
    path = directory / "events.jsonl"
    events = [json.loads(row) for row in path.read_text().splitlines()] if path.is_file() else []
    tests = evaluate(events, version, reload, validate=validate, look=look)
    metrics = gameplay_metrics(events)
    keys = ("width", "height", "preset", "mip_limit", "vsync", "target_fps", "shadows_m", "textures")
    display = [{key: e[key] for key in keys if key in e} for e in events if e["event"] == "display"]
    if play_seconds > 12:
        tests["duration"] = metrics.get("play_seconds", 0) >= play_seconds
    if low_memory:
        requested = dict(width=width, height=height, preset=1, mip_limit=2, vsync=0, target_fps=30)
        tests["low_memory"] = len(display) == 1 and requested.items() <= display[0].items()
    if flicker:
        tests["flicker"] = check_flicker(events)
    if temporal:
        tests["temporal"] = check_temporal(events, width, height)
    if lighting:
        tests["lighting"] = check_lighting(events)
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
    if performance:
        from diagnostics.performance import performance_report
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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reload", action="store_true", help="Reload this test profile's quicksave")
    parser.add_argument("--seconds", type=int, default=190, help="In-game timeout in seconds")
    parser.add_argument("--capture", action="store_true", help="Keep local game frames in the private logs directory")
    parser.add_argument("--validate", action="store_true", help="Require Apple Metal API and shader validation")
    parser.add_argument("--look", action="store_true", help="Verify four camera turns in a reloaded test world")
    parser.add_argument("--low-memory", action="store_true", help="Use a dedicated Low world at 720p and 30 FPS")
    parser.add_argument("--play-seconds", type=int, default=12, help="Require 12 to 180 seconds of control")
    parser.add_argument("--flicker", action="store_true", help="Record 90 private game frames at each AA mode")
    parser.add_argument("--temporal", action="store_true", help="Compare FXAA and TAA at rest and during a pan")
    parser.add_argument("--lighting", action="store_true", help="Compare lighting, shadows and filtering at fixed FXAA")
    parser.add_argument("--performance", choices=("single", "compare", "matrix", "temporal"),
                        help="Time uncapped private gameplay")
    args = parser.parse_args()
    if not 60 <= args.seconds <= 600:
        parser.error("Use a timeout from 60 through 600 seconds")
    if args.look and not args.reload:
        parser.error("--look requires --reload")
    if args.flicker and (not args.reload or not args.low_memory or args.look or args.capture):
        parser.error("--flicker uses --reload --low-memory without --look or --capture")
    if args.temporal and (not args.reload or args.flicker or args.performance or args.look or args.capture):
        parser.error("--temporal requires --reload without other capture or timing modes")
    if args.lighting and (not args.reload or not args.low_memory or args.flicker or args.temporal or
                          args.performance or args.look or args.capture):
        parser.error("--lighting requires --reload --low-memory without other capture or timing modes")
    if args.performance and (not args.reload or args.validate or args.flicker or args.look or args.capture):
        parser.error("--performance measures a reloaded world without validation, view changes or captures")
    if not 12 <= args.play_seconds <= 180 or args.play_seconds >= args.seconds:
        parser.error("Use 12 to 180 seconds of play and leave time for loading and exit")
    raise SystemExit(run(args.seconds, args.reload, args.capture, args.validate, args.look,
                         args.low_memory, args.play_seconds, args.flicker, args.performance, args.temporal, args.lighting))
