"""Replay a private Unity frame in Xcode's Metal debugger and report attributed costs."""
import argparse
from collections import Counter
import json
import math
from pathlib import Path
import re
import subprocess
import tempfile
import time


def documents(output):
    """The CLI interleaves compact JSON, pretty JSON and plain progress messages."""
    decoder = json.JSONDecoder()
    text = re.sub(r"\x1b\[\d*K", "", output)
    cursor = 0
    while (start := text.find("{", cursor)) != -1:
        item, cursor = decoder.raw_decode(text, start)
        if item.get("success") is False:
            raise ValueError("Metal debugger failed to replay the frame")
        yield item


STAGES = {"frag": "fragment", "vert": "vertex", "comp": "compute"}
COUNTERS = ("ALU", "Instructions", "Temp registers", "Uniform registers", "Texture reads",
            "Texture writes", "Spilled bytes")


def _counter(value):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9]+", value):
        raise ValueError("Invalid Metal counter")
    return int(value)


def _program(child, symbols):
    stage = re.fullmatch(r"(frag|vert|comp)\d+", child["name"])
    fields = child["values"]
    if (not stage or [v.get("type") if v else None for v in fields] !=
            ["string", "string", "percentage", "string"]):
        raise ValueError("Unexpected Metal shader table")
    symbol, pipeline, cost, invocations = [v.get("value") for v in fields]
    uses = _counter(invocations)
    if (not isinstance(symbol, str) or not symbol or not isinstance(pipeline, str) or not pipeline
            or type(cost) not in (int, float) or not math.isfinite(cost) or not 0 <= cost <= 100 or not uses):
        raise ValueError("Invalid Metal shader row")
    label = re.sub(r"^@[rc]ps\d+ ", "", pipeline).strip('"')
    label = re.sub(r" \(\d+\)$", "", label)
    if not label:
        raise ValueError("Missing pipeline label")
    # Only replace anonymous labels when the generated symbol is unambiguous.
    if symbols and re.fullmatch(r"MTLRenderPipelineState \d+", label):
        names = symbols.get(symbol, {}).get("shaders", [])
        if len(names) == 1:
            label = names[0]
    return dict(stage=stage[1], program=symbol, pipeline=label, cost_pct=cost, uses=uses)


def _shader_table(entries):
    # 'go' emits the first page. 'list' emits the requested range.
    table = None
    for entry in entries:
        rows = entry.get("children")
        if (not rows or len(rows) != entry.get("totalCount")
                or not re.fullmatch(r"(?:frag|vert|comp)[0-9]+", rows[0]["name"])):
            continue
        names = {row["name"] for row in rows}
        if (len(names) != len(rows) or any(not re.fullmatch(r"(?:frag|vert|comp)[0-9]+", n) for n in names)
                or table is not None and table != rows):
            raise ValueError("Invalid or conflicting Metal shader tables")
        table = rows
    if not table:
        raise ValueError("Missing or incomplete Metal shader table")
    return table


def _attach_stats(rows, stats):
    # Xcode prints details in request order without repeating the symbol.
    # Check every stage, use count and rounded cost before ranking or grouping.
    if len(rows) != len(stats):
        raise ValueError("Incomplete Metal shader details")
    for row, info in zip(rows, stats):
        cost = info.get("Cost", "")
        if (info["Stage"] != STAGES[row["stage"]] or _counter(info.get("Invocations")) != row["uses"]
                or not re.fullmatch(r"\d+\.\d\d%", cost)
                or abs(float(cost[:-1]) - row["cost_pct"]) > .005001):
            raise ValueError("Metal shader details disagree with shader table")
        row["counters"] = {key: _counter(info.get(key)) for key in COUNTERS}


def summarize(output, symbols=None, *, shader_stats=False):
    entries = list(documents(output))
    rows = [_program(child, symbols) for child in _shader_table(entries)]
    groups, bandwidth = Counter(), {}
    stats = []
    timing = None
    for entry in entries:
        if shader_stats and "Stage" in entry:
            stats.append(entry)
        if "GPU time" in entry:
            if (timing or entry["Consistent state"] != "yes" or entry["Overlap"] != "yes" or
                    not re.fullmatch(r"[0-9]+(?:\.[0-9]+)? ms", entry["GPU time"]) or
                    float(entry["GPU time"].split()[0]) <= 0):
                raise ValueError("Expected one consistent overlapping replay")
            timing = {key: entry[key] for key in ("GPU time", "Cores", "Encoders", "Commands", "Profiled state")}
        if entry.get("Scope") == "timeline" and entry.get("Name") in {
            "GPU Bandwidth", "GPU Read Bandwidth", "GPU Write Bandwidth"
        }:
            value = entry["Value"]
            if entry["Name"] in bandwidth or not re.fullmatch(r"[0-9]+(?:\.[0-9]+)? GiB / Second", value):
                raise ValueError("Duplicate or invalid bandwidth measurement")
            bandwidth[entry["Name"]] = float(value.split()[0])
    if not timing or len(bandwidth) != 3 or bandwidth["GPU Bandwidth"] <= 0:
        raise ValueError("Missing or incomplete Metal replay data")
    if shader_stats:
        _attach_stats(rows, stats)
    for row in rows:
        groups[row["pipeline"]] += row["cost_pct"]
        row["cost_pct"] = round(row["cost_pct"], 4)
    # These are attributed fractions. Never rescale them to 100% or add overlapping durations.
    ranked = sorted(rows, key=lambda x: -x["cost_pct"])
    result = dict(replay=timing, gib_per_second=bandwidth, shaders=len(rows),
                  pipelines=[dict(label=k, cost_pct=round(v, 3)) for k, v in groups.most_common(15)],
                  programs=ranked[:15])
    if shader_stats:
        result["spills"] = [row for row in ranked if row["counters"]["Spilled bytes"]]
    return result


def _read_session(path, profile, working, shader_stats):
    """Wait for the performance tree, which can arrive after 'profile run' completes."""
    def invoke(*args, timeout=90):
        run = subprocess.run(["/usr/bin/gpudebug", *args], capture_output=True, text=True,
                             stdin=subprocess.DEVNULL, timeout=timeout, cwd=working)
        if run.returncode or any(line.startswith("error:") for line in run.stderr.splitlines()):
            raise RuntimeError("Unable to profile this trace. Check the replay in Xcode's Metal debugger.")
        return run.stdout

    start = invoke("-t", path, "--timeout", "180", "-o", working, "-c", "status")
    match = re.search(r"(?m)^Session ([0-9]+) created\.$", re.sub(r"\x1b\[\d*K", "", start))
    if not match:
        raise RuntimeError("Could not identify the new GPU debugger session")
    session = match[1]

    def commands(*items, timeout=90):
        return invoke("--json", "-s", session, *(arg for item in items for arg in ("-c", item)),
                      timeout=timeout)

    try:
        notice = commands(profile, "wait", "profile", timeout=360)
        if not any(row.get("state") == "loaded" for row in documents(notice)):
            raise RuntimeError("Metal debugger did not load a profile")
        for attempt in range(25):
            if attempt:
                time.sleep(1)
            # Some Xcode versions return empty tables while the counters are settling.
            try:
                status = commands("status", "profile", "go /performance", "go timeline", "info")
            except RuntimeError:
                if attempt < 4:
                    continue
                raise
            if any(row.get("Frame end") not in (None, "0 ns") for row in documents(status)):
                data = commands("go /performance", "go timeline", "go counters", "go bandwidth",
                                "info gpu_bandwidth --all", "info gpu_read_bandwidth --all",
                                "info gpu_write_bandwidth --all", "go /performance", "go shaders", "list 0-32767")
                output = [status, data]
                if shader_stats:
                    # The debugger has no bulk 'info' for this node. Use only
                    # validated local shader IDs, never a shader name or label.
                    table = _shader_table(documents(data))
                    for start in range(0, len(table), 128):
                        output.append(commands(*(f"info {r['name']} --all" for r in table[start:start + 128])))
                return "\n".join(output)
        raise RuntimeError("No complete Metal timeline. Reopen the trace in Xcode or retry the replay.")
    finally:
        invoke("--terminate", session, timeout=15)


def replay(trace, *, embedded=None, symbols=None, shader_stats=False):
    """Keep the original capture and unrelated Xcode sessions untouched."""
    path = trace.absolute()
    capture = path / "capture"
    if (path.suffix != ".gputrace" or capture.resolve() != capture or not capture.is_file()
            or not capture.stat().st_size):
        raise ValueError("Expected a local .gputrace package")
    if embedded is not None and (type(embedded) is not int or embedded < 0):
        raise ValueError("Invalid embedded session index")
    with tempfile.TemporaryDirectory() as working:
        if embedded is None:
            # Some toolchains export only encoder timings without --embed.
            # Clone on APFS so profiling never writes into the supplied trace.
            copy = Path(working) / "local.gputrace"
            subprocess.run(["/bin/cp", "-cR", path, copy], check=True, timeout=180)
            path = copy
            profile = "profile run --gpu-state default --exec overlapping --embed"
        else:
            profile = f"profile load {embedded}"
        output = _read_session(path, profile, working, shader_stats)
        return summarize(output, symbols, shader_stats=shader_stats)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--embedded", type=int, help="Reuse an existing embedded profile by index")
    parser.add_argument("--shader-stats", action="store_true", help="Include instruction, register and spill counts")
    parser.add_argument("--symbols", type=Path, help="Matching .build/graphics/symbols.json for unnamed pipelines")
    args = parser.parse_args()
    symbols = json.loads(args.symbols.read_bytes()) if args.symbols else None
    print(json.dumps(replay(args.trace, embedded=args.embedded, symbols=symbols,
                            shader_stats=args.shader_stats), indent=2))


if __name__ == "__main__":
    main()
