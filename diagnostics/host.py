"""Use the game's private-by-code menu in a separate diagnostic profile."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

if __package__:
    from .lobby import BUILD, TEST, check_bundle
else:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from lobby import BUILD, TEST, check_bundle
from compatibility.metal_log import ENVIRONMENT, Validation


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


def evaluate(events, version, reload):
    def events_of(kind):
        return [event for event in events if event["event"] == kind]

    clients = events_of("status")
    worlds = events_of("world")
    profiles = events_of("profile")
    verified = [r for r in clients if all(r.get(key) for key in
                ("steam_identity_verified", "steam_initialized", "steam_app_matches",
                 "steam_logged_on", "platform_joined")) and r["photon_version"] == version]
    private = [r for r in worlds if r["private"] and r["master"] and r["players"] == 1]
    ready = any(all(r[k] for k in ("spawned", "host_ready", "loaded", "control", "clear", "can_save"))
                and not r["video"] and (r["restored"] or not reload) for r in private)
    return dict(metal=any(e["renderer"] == "Metal" for e in events_of("started")),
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


def run(seconds, reload, capture, validate=False):
    exe, version, identifier = check_bundle(host=True)
    verify_profile(Path.home() / "Library/Application Support" / identifier, reload)
    logs = BUILD / "logs"
    logs.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix="reload-" if reload else "host-", dir=logs))
    print(f"Private local run at {directory}", flush=True)
    env = dict(os.environ, FOY_PROBE_DIR=str(directory), FOY_PROBE_SECONDS=str(seconds),
               FOY_PROBE_MENU="private-reload" if reload else "private-host",
               FOY_PROBE_SCREENSHOTS="1" if capture else "0")
    if validate:
        env.update(ENVIRONMENT)
    with (directory / "console.log").open("xb") as f:
        result = subprocess.run([exe, "-screen-fullscreen", "0", "-screen-width", "1920",
                                 "-screen-height", "1080", "-logFile", directory / "Player.log"],
                                cwd=TEST, stdout=f, stderr=subprocess.STDOUT, env=env)
    path = directory / "events.jsonl"
    events = [json.loads(row) for row in path.read_text().splitlines()] if path.is_file() else []
    tests = evaluate(events, version, reload)
    kinds = Counter(e["category"] for e in events if e["event"] == "unity_log" and e["severity"] != "Warning")
    errors = max([int(r.get("errors", 0)) for r in events] + [sum(kinds.values())])
    report = dict(checks=tests, version=version, reload=reload, return_code=result.returncode,
                  errors=errors, error_categories=dict(kinds),
                  stages=[e["stage"] for e in events if e["event"] == "host"],
                  stop=[e["reason"] for e in events if e["event"] == "host_stop"],
                  ok=all(tests.values()) and result.returncode == 0 and not errors)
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
    args = parser.parse_args()
    if not 60 <= args.seconds <= 600:
        parser.error("Use a timeout from 60 through 600 seconds")
    raise SystemExit(run(args.seconds, args.reload, args.capture, args.validate))
