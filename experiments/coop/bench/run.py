"""One-Mac co-op regression bench. Writes only to a private, disposable directory."""
import argparse
import itertools
import json
import math
from pathlib import Path
import platform
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import time

import fixture
from fixture import HERE
from network import PROFILES, Relay

PHYSICS = ("items", "demolition", "split", "scene")
SPLIT_PEERS = {"sender": "guest1", "receiver": "guest2"}
JOINS = ("joining", "restore", "stalled")
ADAPTIVE = ("adaptive", *JOINS)
DEFAULT_VARIANTS = {"items": ("stock", "host", "both"), "scene": ("both", "packed")}


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=2)
        except sp.TimeoutExpired:
            process.kill()
            process.wait()
    if process.stdin:
        process.stdin.close()


def parse(log, tag):
    items = [json.loads(s[len(tag) + 1:]) for s in log.splitlines() if s.startswith(tag + " ")]
    if len(items) != 1:
        raise ValueError(f"Expected one {tag} report")
    return items[0]


def patched(role, variant):
    if variant in SPLIT_PEERS:
        return role == SPLIT_PEERS[variant]
    return variant in ("both", "packed", "host" if role == "host" else "guest")


def join_times(logs, sent, arrivals):
    host = parse(logs["host"], "JOIN")
    guest = parse(logs["guest1"], "JOIN")
    if len(host) != 2 or len(guest) != 2 or guest[0]["Ask"] >= guest[1]["Ask"]:
        raise ValueError("Missing or out-of-order ownership probes")
    early = guest[0]["Ask"]
    if not (sent[0] <= early < sent[-1] and arrivals[0] <= early < arrivals[-7] and arrivals[-1] < guest[1]["Ask"]):
        raise ValueError("Ownership probes missed the active or drained phase")
    result = {}
    for phase, h, g in zip(("early", "late"), host, guest):
        ask, apply = g["Ask"], g["Apply"]
        if not (0 < ask <= h["Request"] <= h["Grant"] <= apply <= g["Usable"] and apply <= h["Confirm"]):
            raise ValueError("Incomplete ownership handoff")
        resumed = h["Resumed"]
        if resumed and not h["Grant"] <= resumed <= h["Confirm"]:
            raise ValueError("Unexpected host transfer timeout")
        result[phase] = dict(queue=g["Queue"], requestMs=h["Request"] - ask,
                             hostMs=h["Grant"] - h["Request"], replyMs=apply - h["Grant"],
                             hostResumed=bool(resumed),
                             overlapMs=max(0, h["Confirm"] - max(resumed, g["Usable"])) if resumed else 0,
                             grantMs=apply - ask, usableMs=g["Usable"] - ask, confirmMs=h["Confirm"] - ask)
    return result


def summarize(logs, case, variant, pieces, stats):
    if set(stats) != {"up", "down"} or "host" not in logs or "guest1" not in logs:
        raise ValueError("Incomplete run")
    for counts in stats.values():
        if not counts["attempted"] or counts["attempted"] != counts["delivered"] + counts["dropped"]:
            raise ValueError("Relay bypassed or packets unaccounted for")
    peers = {role: parse(log, "PEER") for role, log in logs.items()}
    if case == "scene":
        for role, peer in peers.items():
            peer.update(parse(logs[role], "SCENE"))
        sender = peers["host"]
        if variant == "packed":
            links = {f"guest{r['actor'] - 1}": r for r in sender["links"]}
            if set(links) != set(peers) - {"host"} or sum(r["batches"] for r in links.values()) != sender["batches"]:
                raise ValueError("Missing or repeated scene stream")
            for role, link in links.items():
                check_scene({**sender, **link}, peers[role], variant, pieces)
        else:
            check_scene(sender, peers["guest1"], variant, pieces)
    if variant == "packed":
        # A targeted event costs one request and one delivery. Sum each peer's worst second.
        peak = 2 * sum(p["peakSends"] for p in peers.values())
        if peak >= 500:
            raise ValueError(f"Packed room sent up to {peak} application messages/s")
        peers["host"]["roomPeakBound"] = peak
    for role, peer in peers.items():
        if any(line.startswith("[FoyCoop]") and "disabled after" in line for line in logs[role].splitlines()):
            raise ValueError(f"{role}: co-op patch disabled during run")
        enabled = patched(role, variant)
        if enabled != peer["patched"] or (case not in PHYSICS and not enabled and peer["extra"]):
            raise ValueError("Unexpected patch activity")
    if case in ("items", "scene"):
        check_items(peers, variant)
    elif case == "demolition":
        check_demolition(peers, variant)
    elif case == "split":
        check_split(peers, variant)
    elif case in ("ownership", "inventory"):
        for role, log in logs.items():
            peers[role].update(parse(log, case.upper()))
            if peers[role]["host"] != (role == "host"):
                raise ValueError("Wrong authority")
        if case == "inventory" and sum(p["bagTokens"] for p in peers.values()) != 1:
            raise ValueError("Item lost or duplicated")
    else:
        host = parse(logs["host"], "WORLD")
        sent = host["stamps"]
        if len(sent) != 7 * pieces or len(host["motionTimes"]) != host["motionSent"]:
            raise ValueError("Host count mismatch")
        if case in ADAPTIVE and pieces >= 210 and not host["pongs"]:
            raise ValueError("No game pacing replies during adaptive join")
        peers["host"]["waits"] = host["waits"]
        peers["host"]["motionSent"] = host["motionSent"]
        peers["host"]["pongs"] = host["pongs"]
        peers["host"]["lastRttMs"] = host["lastRttMs"]
        for role in logs:
            if role == "host":
                continue
            guest = parse(logs[role], "WORLD")
            arrivals = guest["stamps"]
            if len(sent) != len(arrivals) or host["motionSent"] != guest["motionSent"]:
                raise ValueError("Peer counts disagree")
            peer = peers[role]
            if case in JOINS:
                peer.update(join_times(logs, sent, arrivals))
                if case in ("restore", "stalled") and peer["early"]["queue"] <= 3:
                    raise ValueError("Restore finished without a backlog")
            samples = guest["movements"]
            times = guest["motionTimes"]
            if guest["extraBuildings"] > peer["extra"] or (peer["patched"] and pieces >= 36 and not guest["extraBuildings"]):
                raise ValueError("Unexpected building dispatch count from the patch")
            if (len(samples) != len(times) or len(set(samples)) != len(samples)
                    or any(i < 0 or i >= host["motionSent"] for i in samples)):
                raise ValueError("Incomplete movement trace")
            ages = [rx - host["motionTimes"][i] for rx, i in zip(times, samples)]
            if min(ages, default=0) < 0:
                raise ValueError("Peer clocks disagree")
            peer.update(messages=len(sent), extraBuildings=guest["extraBuildings"], scans=guest["scans"],
                        motionReceived=len(samples),
                        motionMaxMs=max(ages, default=None),
                        motionGapMs=max((b - a for a, b in zip(times, times[1:])), default=None),
                        motionReversals=sum(b < a for a, b in zip(samples, samples[1:])))
            if not sent:
                continue
            delays = sorted(rx - tx for tx, rx in zip(sent, arrivals))
            if delays[0] < 0:
                raise ValueError("Peer clocks disagree")
            peer.update(createSpanMs=arrivals[-7] - arrivals[0], p95Ms=delays[math.ceil(0.95 * len(delays)) - 1],
                        maxMs=delays[-1], drainMs=arrivals[-1] - sent[0])
    return {"peers": peers, "relay": stats}


def check_scene(host, guest, variant, pieces):
    if guest["created"] != pieces or guest["online"] != 197 or not guest["drainMs"] > 0:
        raise ValueError("Guest did not finish the mixed scene")
    if not host["pongs"]:
        raise ValueError("Missing game pacing replies during scene transfer")
    if variant == "packed":
        if not (0 < host["batches"] == guest["batches"] and host["digest"] and host["digest"] == guest["digest"]):
            raise ValueError("Scene packets lost, duplicated or changed")
        if not (0 < host["maxBytes"] < 960 and 0 < host["pending"] <= 16):
            raise ValueError("Scene packet or send window too large")
    elif host["batches"] or guest["batches"]:
        raise ValueError("Control used packed messages")
    elif guest["peakDispatch"] <= 1:
        raise ValueError("Control never exercised extra dispatch")


def check_items(peers, variant):
    fixed = patched("host", variant)
    expected = 0.065 if fixed else -2.965
    for role, result in peers.items():
        if result["host"] != (role == "host") or result["owner"] != 2:
            raise ValueError("Missing ownership handoff")
        if not 0.5 <= result["dropSeconds"] < 10:
            raise ValueError(f"{role}: deliberate drop did not settle")
        for item in ("earlyY", "lateY", "minY"):
            if not abs(result[item] - expected) < 0.04:
                raise ValueError(f"{role}: {item} plank at {result[item]}, expected {expected}")
        if fixed or result["host"]:
            if not (abs(result["bottomY"] - .065) < .02 and abs(result["topY"] - .135) < .02):
                raise ValueError(f"{role}: lost or inverted the plank stack")
        if role == "host":
            continue
        if result["floorFirst"] != fixed:
            raise ValueError(f"{role}: only a patched sender should deliver every support first")
        if not fixed and not result["gap"] >= 0.25:
            raise ValueError(f"{role}: the floor needs to arrive at least 250 ms late in the control")


def check_split(peers, variant):
    receiver = peers["guest2"]
    if receiver["floorFirst"] or not receiver["gap"] > .25:
        raise ValueError("Did not exercise two independent senders")
    fixed = patched("guest1", variant) and patched("guest2", variant)
    before = .065 if fixed else -2.965
    for role, result in peers.items():
        if result["owner"] != 3 or not abs(result["earlyY"] - before) < .04:
            raise ValueError(f"{role}: wrong authority or plank height {result['earlyY']}")
        if not abs(result["lateY"] + 2.965) < .04:
            raise ValueError(f"{role}: failed to release plank on removal")
        if fixed and not abs(result["minY"] - before) < .04:
            raise ValueError(f"{role}: plank dipped below the missing floor")


def check_demolition(peers, variant):
    fixed = patched("guest1", variant)
    owner = peers["guest1"]
    if not .19 <= owner["gap"] <= .25:
        raise ValueError("Missed the vulnerable position check")
    for role, result in peers.items():
        if result["owner"] != 2 or not abs(result["earlyY"] - .065) < .02:
            raise ValueError(f"{role}: wrong initial support or owner")
        if fixed:
            if not abs(result["lateY"] + 2.965) < .04 or (role == "guest1" and result["sleptInAir"]):
                raise ValueError(f"{role}: plank did not land cleanly at {result['lateY']}")
            if role != "guest1" and not result["landingReceived"]:
                raise ValueError(f"{role}: missing authoritative landing")
    if not fixed and not (owner["sleptInAir"] and -.5 < owner["lateY"] < .025):
        raise ValueError("Unpatched owner did not reproduce mid-fall sleep")


def play(work, env, client, case, variant, profile, fps, pieces, rows, players, seed):
    adaptive = case in ADAPTIVE or case == "scene"
    timeout = 40 + math.ceil(pieces * 7 / fps) + (pieces // 2 if adaptive else 0)
    leave = work / "leave"
    leave.unlink(missing_ok=True)
    for port in (27000, 27001, 27002, 27003):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            probe.bind(("127.0.0.1", port))
    settings = dict(cwd=work, env=env, stderr=sp.STDOUT)
    server = work / "luxon_server"
    command = fixture.server_command(work, server)
    with (work / "server.log").open("w") as log:
        backend = sp.Popen(command, stdout=log, stdin=sp.DEVNULL, **settings)
    clients = {}
    relay = Relay(profile, seed)

    def start(role):
        args = [role, patched(role, variant), players, fps, case, pieces, rows, timeout, variant]
        with (work / f"{role}.log").open("w") as log:
            clients[role] = sp.Popen(client + list(map(str, args)), stdin=sp.PIPE, stdout=log, **settings)

    def logs():
        return {name: (work / f"{name}.log").read_text(errors="replace") for name in clients}

    def wait(marker, limit=25):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            relay.check()
            if backend.poll() is not None:
                raise RuntimeError("Local game server exited")
            for name, process in clients.items():
                status = process.poll()
                if status is not None and (status or marker):
                    raise RuntimeError(f"{name} exited with status {status} waiting for {marker or 'exit'}")
            if marker:
                if all(marker in text.splitlines() for text in logs().values()):
                    return
            elif all(proc.poll() == 0 for proc in clients.values()):
                return
            time.sleep(0.02)
        raise TimeoutError(f"Timed out waiting for {marker or 'exit'}")

    try:
        with relay:
            time.sleep(0.35)
            # Serialize lobby handoffs. Only the subsequent workload is timed.
            for i in range(players):
                start("host" if i == 0 else f"guest{i}")
                wait("JOINED")
            wait("ARMED")
            relay.enable()
            for proc in clients.values():
                proc.stdin.write(b"START\n")
                proc.stdin.flush()
            if case == "rejoin":
                # The clean login path can otherwise overtake the impaired disconnect.
                wait("DEPARTED", 35)
                clients["guest1"].stdin.write(b"REJOIN\n")
            for proc in clients.values():
                proc.stdin.close()
            wait("DONE", timeout + 10)
            relay.disable()
            leave.touch()
            wait(None)
        return summarize(logs(), case, variant, pieces, relay.stats())
    except Exception:
        for role, text in logs().items():
            if case in PHYSICS:
                text = text.partition("UnloadTime:")[2] or text
                text = text.partition("Memory Statistics:")[0]
            print(role, text[-1500:], file=sys.stderr)
        raise
    finally:
        for proc in clients.values():
            stop(proc)
        stop(backend)


def trials(case=("adaptive", "ownership", "inventory"), profile=("direct",), variant=None,
           fps=(60,), players=2, pieces=None, rows=220, repeat=1, seed=7):
    joining = bool(set(case).intersection(JOINS))
    if pieces is None:
        pieces = 210 if joining else 36
        if "split" in case:
            pieces = 90
        if "scene" in case:
            pieces = 350
    limit = 10000 if set(case) == {"scene"} and variant and set(variant) == {"packed"} else 1000
    if not (0 <= pieces <= limit and 0 <= rows <= 2048 and 1 <= repeat <= 100):
        raise ValueError(f"Choose 0–{limit} pieces, 0–2048 rows and 1–100 repeats")
    if "adaptive" in case and pieces == 0:
        raise ValueError("Use --case world for an empty scene")
    if joining and pieces < 64:
        raise ValueError("Use at least 64 pieces to keep the stream active through the spawn hold")
    if "rejoin" in case and rows == 0:
        raise ValueError("The rejoin check needs a removal snapshot")
    if "split" in case and players != 3:
        raise ValueError("Use --players 3 for split ownership")
    if "split" in case and pieces < 30:
        raise ValueError("Use at least 30 pieces to keep the floor out of the first batch")
    if "scene" in case and (pieces < 350 or set(variant or ()).difference(DEFAULT_VARIANTS["scene"])):
        raise ValueError("The mixed scene needs at least 350 objects and the both or packed variants")
    if "scene" in case and players > 2 and set(variant or ()) != {"packed"}:
        raise ValueError("Use the packed variant for concurrent scene requests")
    if set(case) & {"ownership", "inventory", *ADAPTIVE, "rejoin"} and players != 2:
        raise ValueError("Use --case world, items or demolition for three or four clients")
    cases = [name for name in case if name != "logic"]
    if "packed" in (variant or ()):
        if not cases or set(cases).difference((*ADAPTIVE, "scene")):
            raise ValueError("The packed experiment requires a live scene sender")
        if joining and pieces < 640:
            raise ValueError("Use at least 640 pieces to test an ownership request during a packed join")
    if set(variant or ()).intersection(SPLIT_PEERS) and cases != ["split"]:
        raise ValueError("Use sender and receiver variants with --case split only")
    for name, link, rate, run in itertools.product(cases, profile, fps, range(repeat)):
        size = (pieces, rows) if name in ("world", *ADAPTIVE, "rejoin") else (0, 0)
        if name in ("split", "scene"):
            size = (pieces, 0)
        placements = variant or DEFAULT_VARIANTS.get(name, ("stock", "guest"))
        for placement in (placements if run % 2 == 0 else reversed(placements)):
            yield dict(case=name, variant=placement, profile=link, fps=rate, pieces=size[0],
                       rows=size[1], players=players, seed=seed + run)


def baseline():
    placements = ("stock", "host", "guest", "both")
    common = ("direct", "typical")
    impaired = (*common, "poor", "stress")
    yield from trials(["joining"], common, placements, repeat=3)
    yield from trials(["joining"], ["poor", "stress"], repeat=3)
    yield from trials(["joining"], fps=[30, 120], repeat=3)
    yield from trials(["rejoin"], common, repeat=3)
    yield from trials(["adaptive"], common, placements, pieces=210, repeat=3)
    yield from trials(["adaptive"], ["lan", "good", "poor", "stress"], pieces=210, repeat=3)
    yield from trials(["world"], fps=[30, 60, 120], pieces=210, repeat=3)
    yield from trials(["ownership", "inventory"], impaired, placements, repeat=3)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--managed", type=Path, default=fixture.MANAGED)
    parser.add_argument("--player", type=Path, default=fixture.ROOT / "out" / (fixture.TITLE + ".app"),
                        help="Converted Unity app for the physics checks")
    parser.add_argument("--patch", type=Path, default=fixture.PATCH)
    parser.add_argument("--patch-sha256", default=fixture.PATCH_SHA)
    parser.add_argument("--server", type=Path, default=fixture.SERVER)
    parser.add_argument("--server-sha256", default=fixture.SERVER_SHA)
    parser.add_argument("--baseline", action="store_true", help="run the full reference matrix")
    parser.add_argument("--case", nargs="+", choices=["logic", "world", *ADAPTIVE, "ownership",
                                                       "inventory", "rejoin", *PHYSICS])
    parser.add_argument("--variant", nargs="+", choices=["stock", "host", "guest", "both", "packed", *SPLIT_PEERS])
    parser.add_argument("--profile", nargs="+", choices=PROFILES)
    parser.add_argument("--fps", nargs="+", type=int, choices=[30, 60, 120])
    parser.add_argument("--players", type=int, choices=[2, 3, 4])
    parser.add_argument("--pieces", type=int)
    parser.add_argument("--rows", type=int)
    parser.add_argument("--repeat", type=int)
    parser.add_argument("--seed", type=int)
    args = parser.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        parser.error("Apple silicon macOS with sandbox-exec is required")
    keys = ("case", "variant", "profile", "fps", "players", "pieces", "rows", "repeat", "seed")
    selected = {k: vars(args)[k] for k in keys if vars(args)[k] is not None}
    if args.baseline and selected:
        parser.error("Use --baseline on its own or select individual scenarios")
    try:
        schedule = list(baseline() if args.baseline else trials(**selected))
    except ValueError as error:
        parser.error(str(error))
    with tempfile.TemporaryDirectory(prefix="foy-coop.", dir="/private/tmp") as tmp:
        work = Path(tmp) / "work"
        work.mkdir(mode=0o700)
        client, env = fixture.prepare(work, args.managed, args.patch, args.patch_sha256)
        for check in ["pacing", "building", "motion", "ownership", "inventory", "removals"]:
            result = sp.run(client + ["logic", check], cwd=work, env=env, stdout=sys.stderr, stderr=sp.PIPE,
                            text=True, timeout=30)
            # Negative tests intentionally trigger game warnings.
            if result.returncode:
                print(result.stderr, file=sys.stderr)
                result.check_returncode()
        if not schedule:
            return
        server = work / "luxon_server"
        server.write_bytes(fixture.checked(args.server, args.server_sha256))
        server.chmod(0o700)
        shutil.copyfile(HERE / "config.yml", work / "config.yml")
        if any(case in PHYSICS for case in args.case or ()):
            from items import physics_client
            unity = physics_client(args.player, work)
        for params in schedule:
            print("Running", *params.values(), file=sys.stderr, flush=True)
            result = play(work, env, unity if params["case"] in PHYSICS else client, **params)
            print(json.dumps({**params, **result, "patch": args.patch_sha256, "server": args.server_sha256}),
                  flush=True)
            if params["case"] in JOINS:
                guest = result["peers"]["guest1"]
                early, late = guest["early"], guest["late"]
                print(f"Grant during join {early['grantMs']} ms, after load {late['grantMs']} ms. "
                      f"Early queue {early['queue']}, host timeout {early['hostResumed']}, "
                      f"overlap {early['overlapMs']} ms. Both items converged.", file=sys.stderr)


if __name__ == "__main__":
    main()
