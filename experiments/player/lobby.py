"""Run the signed diagnostic player up to the game's co-op lobby, then exit."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]
BUILD = ROOT / ".build"
TEST = BUILD / "test"


def read_events(path):
    """Keep the complete prefix after a force quit. Never skip a gap to claim success."""
    events = []
    if not path.is_file():
        return events, False
    with path.open("rb") as stream:
        for line in stream:
            try:
                row = json.loads(line.decode("utf-8"))
            except ValueError:
                return events, False
            if not isinstance(row, dict) or not isinstance(row.get("event"), str):
                return events, False
            events.append(row)
    return events, bool(events)


def summary(events, expected_version):
    """Keep local evidence free of player names, account IDs, tickets, and room codes."""
    telemetry = [r for r in events if r["event"] == "status"]
    versions = sorted({r["photon_version"] for r in telemetry if r["photon_version"]})
    states = [r["photon_state"] for r in telemetry]
    authenticated = [r for r in telemetry if r.get("steam_identity_verified") and r["steam_initialized"]
                     and r["steam_app_matches"] and r["steam_logged_on"] and r["platform_joined"]]
    verified = bool(authenticated)
    connected = any(r["photon_state"] == "JoinedLobby" and r["photon_version"] == expected_version
                    for r in authenticated)
    profile = [r for r in events if r["event"] == "profile"]
    isolated = len(profile) == 1 and profile[0]["isolated"] and profile[0]["lobby_test"]
    bad = [r for r in events if r["event"] == "probe_error" or
           r["event"] == "unity_log" and r["severity"] != "Warning"]
    closed = sum(r["event"] == "quitting" for r in events) == 1
    player = any(r["event"] == "started" and r["renderer"] == "Metal" for r in events)
    room = any(r["in_room"] for r in telemetry)
    errors = max([int(r.get("errors", 0)) for r in events] + [len(bad)])
    passed = (isolated and verified and connected and player and closed and not room and not errors
              and versions == [expected_version])
    return dict(ok=passed, metal=player, isolated=isolated, verified_steam=verified,
                joined_lobby=connected, entered_room=room, received_versions=versions,
                expected_version=expected_version, states=states, closed=closed, errors=errors)


def check_bundle(host=False, *, directory=TEST):
    """Validate a signed, isolated player before any launch or profile access."""
    directory = Path(directory).absolute()
    if directory.resolve() != directory or BUILD not in directory.parents:
        raise ValueError("Keep the isolated player under the local build directory")

    def local(path):
        if path.resolve() != path or not path.is_file():
            raise ValueError("Missing or linked diagnostic player file")
        return path

    manifest = json.loads(local(directory / "manifest.json").read_bytes())
    bundle = directory / (manifest["game"] + ".app")
    if manifest["diagnostic"] is not True or bundle.resolve() != bundle or bundle.parent != directory:
        raise ValueError("Build a separate diagnostic application with assemble.py --diagnostic")
    contents = bundle / "Contents"
    info = plistlib.loads(local(contents / "Info.plist").read_bytes())
    data = contents / "Resources/Data"
    identifier = info["CFBundleIdentifier"]
    unique = re.fullmatch(r"local\.foy\.prototype\.test\.[a-f0-9]{12}", identifier)
    if ((not unique and (host or identifier != "local.foy.prototype.test")) or
            identifier != manifest.get("bundle_identifier", "local.foy.prototype.test") or
            info["CFBundleExecutable"] != "FountainOfYouth" or
            local(data / "app.info").read_text().splitlines() != ["FOY Diagnostics", "FOY Network Test"] or
            local(directory / "steam_appid.txt").read_text().strip() != "1967630"):
        raise ValueError("Use the isolated diagnostic build and the matching local Steam app ID")
    local(data / "Managed/FoyDiagnostics.dll")
    executable = local(contents / "MacOS" / info["CFBundleExecutable"])
    subprocess.run(["codesign", "--verify", "--strict", "--deep", bundle], check=True)
    return executable, manifest["photon_version"], identifier


def run(seconds, capture):
    exe, version, _ = check_bundle()
    logs = BUILD / "logs"
    logs.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix="lobby-", dir=logs))
    print(f"Private local run at {directory}", flush=True)
    env = dict(os.environ, FOY_PROBE_DIR=str(directory), FOY_PROBE_SECONDS=str(seconds),
               FOY_PROBE_MENU="coop", FOY_PROBE_SCREENSHOTS="1" if capture else "0")
    with (directory / "console.log").open("xb") as f:
        result = subprocess.run([exe, "-screen-fullscreen", "0", "-screen-width", "1280",
                                 "-screen-height", "720", "-logFile", directory / "Player.log"],
                                cwd=TEST, stdout=f, stderr=subprocess.STDOUT, env=env)
    events, complete = read_events(directory / "events.jsonl")
    report = summary(events, version)
    report["telemetry_intact"] = complete
    report["return_code"] = result.returncode
    report["ok"] &= complete and result.returncode == 0
    text = json.dumps(report, indent=2)
    (directory / "summary.json").write_text(text + "\n")
    print(text)
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=55, help="In-player seconds before normal exit")
    parser.add_argument("--capture", action="store_true", help="Keep private game screenshots for debugging")
    args = parser.parse_args()
    if not 15 <= args.seconds <= 600:
        parser.error("Choose a test length of 15 to 600 seconds")
    raise SystemExit(run(args.seconds, args.capture))
