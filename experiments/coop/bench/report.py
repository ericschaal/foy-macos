"""Summarize run.py JSON lines on stdin. All timing columns are milliseconds."""
import argparse
import csv
import json
from statistics import median
import sys

from run import baseline

KEY = ("case", "profile", "variant", "fps", "players", "pieces", "rows")


def key(row):
    return tuple(row[k] for k in KEY)


def groups(records, full=False):
    data = {}
    seen = set()
    binaries = set()
    for row in records:
        identity = key(row), row["seed"]
        if identity in seen:
            raise ValueError(f"Duplicate run {identity}")
        if len(row["peers"]) != row["players"]:
            raise ValueError("Missing peer")
        seen.add(identity)
        binaries.add((row["patch"], row["server"]))
        data.setdefault(key(row), []).append(row)
    if len(binaries) != 1:
        raise ValueError("Expected results from one patch and one server build")
    if full and seen != {(key(r), r["seed"]) for r in baseline()}:
        raise ValueError("Results do not match the full baseline matrix")
    return data


def metrics(runs):
    hosts = [r["peers"]["host"] for r in runs]
    guests = [[p for name, p in r["peers"].items() if name != "host"] for r in runs]

    # Use the slowest guest for each metric before taking the median across repeats.
    def worst(field):
        return [max((p[field] for p in peers if p.get(field) is not None), default=None) for peers in guests]

    def typical(values):
        return round(median(values), 3) if None not in values else ""

    spans = worst("createSpanMs")
    sent = sum(h.get("motionSent", 0) * len(g) for h, g in zip(hosts, guests))
    received = sum(p.get("motionReceived", 0) for g in guests for p in g)
    stats = dict(
        runs=len(runs), waits=typical([h.get("waits") for h in hosts]), spanMs=typical(spans),
        minSpanMs=min(spans) if None not in spans else "", maxSpanMs=max(spans) if None not in spans else "",
        drainMs=typical(worst("drainMs")), p95Ms=typical(worst("p95Ms")),
        peak=typical(worst("peak")), p99TickMs=typical(worst("p99TickMs")),
        motionGapMs=typical(worst("motionGapMs")), motionMaxMs=typical(worst("motionMaxMs")),
        motionMissed=sent - received if sent else "", motionSent=sent or "",
        reversals=sum(p["motionReversals"] for g in guests for p in g) if sent else "",
        grantMs=typical(worst("grantMs")), retries=sum(worst("retried")) if "grants" in hosts[0] else "",
        inventoryMs=typical(worst("elapsedMs")), requests=typical([h.get("requests") for h in hosts]),
        resends=sum(p["resends"] for r in runs for p in r["peers"].values()),
        drops=sum(d["dropped"] for r in runs for d in r["relay"].values()),
        datagrams=sum(d["attempted"] for r in runs for d in r["relay"].values()))
    for phase in ("early", "late"):
        for field in ("queue", "requestMs", "hostMs", "replyMs", "grantMs", "usableMs"):
            stats[phase + field[0].upper() + field[1:]] = typical([g[0].get(phase, {}).get(field) for g in guests])
        probes = [g[0][phase] for g in guests if phase in g[0]]
        stats[phase + "Timeouts"] = sum(p["hostResumed"] for p in probes) if probes else ""
        stats[phase + "MaxOverlapMs"] = max((p["overlapMs"] for p in probes), default="")
    return stats


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", action="store_true", help="require the complete reference matrix")
    args = parser.parse_args()
    data = groups(map(json.loads, sys.stdin), args.baseline)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    for index, (params, rows) in enumerate(data.items()):
        stats = metrics(rows)
        if index == 0:
            writer.writerow([*KEY, *stats])
        writer.writerow([*params, *stats.values()])
