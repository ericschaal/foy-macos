"""Summarize an existing private FOY self-sample without starting a sampler.

Run python -m diagnostics.hangs [report]. CPU is cumulative process time as
a percentage of one logical CPU. The call graph aggregates observations made
after the watchdog fired. Each branch has a count. No per-frame times are
available. A missing footer can mean an unfinished write, force quit or
truncation. It never proves which one occurred.
"""
import argparse
from bisect import bisect_left
from collections import Counter, defaultdict
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
if not __package__:  # Also support python diagnostics/hangs.py from another working directory.
    sys.path.insert(0, str(ROOT))
DWARF = (ROOT / ".build/runtime/module/TargetSupport.pkg.tmp/Payload/Variations"
         / "macos_arm64_player_nondevelopment_mono/UnityPlayer.dSYM/Contents/Resources/DWARF")
IMAGES = {"unity": "UnityPlayer.dylib", "mono": "libmonobdwgc-2.0.dylib"}
MAX_BYTES = 16 * 1024 * 1024
HEADER = re.compile(
    r"FOY local hang report v1\nUTC [0-9]{8}-[0-9]{6}, game PID ([1-9][0-9]{0,9}), "
    r"threshold ([1-9][0-9]{0,9}) ms\n"
    r"Elapsed ms, main queue delay ms, cumulative process CPU ms, physical footprint MiB\n")
READING = re.compile(r"([0-9]{1,20}), ([0-9]{1,20}), ([0-9]{1,20}), ([0-9]{1,20})\n")
JIT_RANGE = re.compile(r"J ([0-9a-f]{1,16}) ([1-9][0-9]{0,9}) "
                       r"([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}) ([1-9][0-9]{0,7})\n")
JIT_END = re.compile(r"FOY managed end ([0-9]{1,5})\n")
THREAD = re.compile(r"^ +([0-9]{1,9}) Thread_\w+\b")
WORKERS = {"UnityGfxDeviceWorker": "graphics", "Metal Submission Thread": "metal_submission",
           "Finalizer": "finalizer"}
FRAME = re.compile(r"^([ +!:|\t]+)([0-9]{1,9}) (.+?) +\(in ([^)]+)\).*\[(0x[0-9a-fA-F]{1,16})\] *$")
# Never copy arbitrary frame names, module names, paths or thread labels.
SYSTEM = {
    "libsystem_c.dylib": {"nanosleep", "sleep", "usleep"},
    "libsystem_kernel.dylib": {"__semwait_signal", "semaphore_wait_trap", "semaphore_timedwait_trap",
                               "__psynch_cvwait", "__psynch_mutexwait", "__ulock_wait", "__ulock_wait2",
                               "mach_msg_trap", "mach_msg2_trap", "poll", "kevent"},
    "libsystem_pthread.dylib": {"_pthread_cond_wait", "pthread_cond_wait", "pthread_mutex_lock"},
    "libdispatch.dylib": {"_dispatch_semaphore_wait_slow", "dispatch_sync", "dispatch_group_wait"},
}


def _read(path):
    try:
        if path is None:
            folder = Path.home() / "Library/Logs/FOY"
            files = (p for p in folder.glob("Hang-*.sample.txt") if stat.S_ISREG(p.lstat().st_mode))
            path = max(files, key=lambda p: (p.stat().st_mtime_ns, p.name), default=None)
            if path is None:
                raise ValueError("No local FOY hang report found")
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as stream:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise ValueError("Expected a regular hang report")
            data = stream.read(MAX_BYTES + 1)
    except OSError:
        raise ValueError("Cannot read the local hang report") from None
    return data[:MAX_BYTES].decode("utf-8", "replace"), len(data) > MAX_BYTES


def _metrics(rows):
    # The same elapsed-minus-delay means that the main heartbeat did not
    # advance. Never bridge a gap the native watchdog treats as suspension.
    start = len(rows) - 1
    while start > 0:
        t, delay, *_ = rows[start]
        prev, old, *_ = rows[start - 1]
        if t - prev > 3000 or t - delay != prev - old:
            break
        start -= 1

    def window(points):
        if len(points) < 2 or any(b[0] - a[0] > 3000 or b[2] < a[2] for a, b in zip(points, points[1:])):
            return None
        duration = points[-1][0] - points[0][0]
        percent = 100 * (points[-1][2] - points[0][2]) / duration
        return dict(duration_ms=duration, cpu_percent=round(percent, 2))

    # Compare equal numbers of adjacent readings whenever available. Omit
    # the interval straddling the last known heartbeat from both windows.
    n = len(rows) - start
    return dict(readings=len(rows), main_delay_ms=rows[-1][1] if rows else None,
                physical_footprint_mib=rows[-1][3] if rows else None,
                recent_peak_mib=max((r[3] for r in rows), default=None),
                stall=window(rows[start:]), preceding=window(rows[max(0, start - n):start]))


def _tool(*args):
    run = subprocess.run(["/usr/bin/xcrun", *args], stdout=subprocess.PIPE,
                         stderr=subprocess.DEVNULL, check=True, timeout=10)
    return run.stdout.decode("utf-8", "replace").splitlines()


def _symbols(module, pcs, images):
    """Use only the pinned file for this module and only after checking its UUID."""
    if not pcs:
        return "no_frames", {}
    name = IMAGES[module]
    path = DWARF / name
    entries = re.findall(r"^ *(0x[0-9a-fA-F]{1,16}) +- +(0x[0-9a-fA-F]{1,16}) +\+?"
                         + re.escape(name) + r" +[^<\n]*<([0-9A-Fa-f-]{36})>", images, re.M)
    if len(entries) != 1:
        return "missing_image" if not entries else "ambiguous_image", {}
    low, high, uuid = entries[0]
    base = int(low, 16)
    if not path.is_file() or path.resolve() != path:
        return "missing_dsym", {}
    try:
        ids = _tool("dwarfdump", "--uuid", str(path))
        if not any(line.upper().startswith(f"UUID: {uuid} (ARM64) ".upper()) for line in ids):
            return "uuid_mismatch", {}
        valid = sorted(pc for pc in pcs if base <= pc <= int(high, 16))
        if not valid:
            return "outside_image", {}
        # xcrun receives offsets and a trusted local dSYM, never a PID,
        # executable path from the report or the report itself.
        lines = _tool("atos", "-arch", "arm64", "-o", str(path), "-offset",
                      *(hex(pc - base) for pc in valid))
    except (OSError, subprocess.SubprocessError):
        return "tool_unavailable", {}
    if len(lines) != len(valid):
        return "unexpected_symbol_output", {}
    resolved = {}
    for pc, line in zip(valid, lines):
        label, matched, _ = line.partition(f" (in {name})")
        label = label.replace("()::", "::").partition("(")[0].strip()
        if (matched and re.fullmatch(r"[a-zA-Z_+\[-][a-zA-Z0-9_:.~+<>&* \[\],-]{0,159}", label)
                and "0x" not in label.lower()):
            resolved[pc] = label
    return ("resolved" if len(resolved) == len(pcs) else "partial" if resolved else "unknown"), resolved


def _managed(intro, pcs):
    """Map only addresses sampled here. A JIT location has no meaning in another process."""
    info = dict(status="absent", ranges=0, matched=0, resolved=0)
    if not intro.startswith("FOY managed "):
        return info, {}
    if intro.startswith("FOY managed invalidated\n"):
        return dict(info, status="invalidated"), {}
    invalid = dict(info, status="malformed"), {}
    header = re.match(r"FOY managed v1 ([0-9]{1,20})\n", intro)
    if not header:
        return invalid
    expected = int(header[1])
    cursor, count = header.end(), 0
    candidates = {}
    pcs = sorted(pcs)
    while m := JIT_RANGE.match(intro, cursor):
        start, size, row = int(m[1], 16), int(m[2]), int(m[4])
        if (count >= min(expected, 65536) or not start or start + size >= 2**64
                or size >= 2**31 or row >= 2**24):
            return invalid
        method = (m[3], row)
        for pc in pcs[bisect_left(pcs, start):bisect_left(pcs, start + size)]:
            if candidates.setdefault(pc, method) != method:
                candidates[pc] = None  # Overlapping ranges with conflicting metadata.
        cursor = m.end()
        count += 1
    end = JIT_END.match(intro, cursor)
    if not end or int(end[1]) != count:
        return invalid
    requested = set(candidates.values()) - {None}
    labels = {}
    if requested:
        from diagnostics.managed_symbols import resolve
        names = resolve(requested)
        labels = {pc: names[key] for pc, key in candidates.items() if key in names}
    return dict(status="captured" if count == expected else "partial", ranges=count,
                matched=sum(m is not None for m in candidates.values()), resolved=len(labels)), labels


def _role(suffix):
    if re.search(r"\bcom\.apple\.main-thread(?:\s|$)", suffix):
        return "main"
    label = suffix.strip().removeprefix(":").strip()
    if match := re.fullmatch(r"(Background )?Job\.worker [0-9]{1,4}", label):
        return "background_job" if match[1] else "job"
    return WORKERS.get(label)


def _stacks(graph, images, intro=""):
    # Retain the most sampled leaf per worker and the most sampled main
    # branches through Unity and Mono. Never join separate call paths.
    threads = main_samples = unknown = 0
    role = None
    stack, best, main = [], {}, {}
    counts = Counter()
    groups = defaultdict(Counter)
    samples = Counter()

    def record():
        if not stack:
            return
        count = stack[-1][1]
        # A nested native call can have a managed caller many frames
        # above the wait. Keep more of the main thread in that case.
        limit = 32 if role == "main" else 14
        path = tuple((m, value) for _, _, m, value in stack[-limit:])
        keys = {"all"}
        if role == "main":
            keys.update(m for m, _ in path)
        for key in ("all", *IMAGES, "unknown"):
            if key in keys and (key not in best or count > best[key][0]):
                best[key] = (count, path)

    def finish():
        record()
        if role == "main":
            main.update(best)
        elif role and best:
            count, path = best["all"]
            groups[role][path] += 1
            samples[role, path] += count
        stack.clear()
        best.clear()

    for line in graph.splitlines():
        if match := THREAD.match(line):
            finish()
            threads += 1
            role = _role(line[match.end():])
            if role == "main":
                main_samples = int(match[1])
            elif role:
                counts[role] += 1
        elif role and len(line) <= 8192 and (frame := FRAME.match(line)):
            indent, count, label, name, address = frame.groups()
            depth = len(indent)
            if stack and stack[-1][0] >= depth:
                record()
            while stack and stack[-1][0] >= depth:
                stack.pop()
            module = next((k for k, v in IMAGES.items() if v == name), "other")
            # Keep even unrecognized native locations distinct until
            # worker grouping. Only allowlisted labels leave this function.
            value = int(address, 16)
            if name == "<unknown binary>":
                module = "unknown"
                unknown += role == "main"
            elif label in SYSTEM.get(name, ()):
                module, value = "system", label
            stack.append((depth, int(count), module, value))
    finish()

    # Group matching locations before symbolication so a single unusual
    # job remains visible beside a pool of workers on the same semaphore.
    # Limit the number of addresses sent to atos even for large reports.
    selected = {k: sorted(groups[k], key=lambda p: (groups[k][p], samples[k, p]), reverse=True)[:3]
                for k in counts}
    paths = [path for count, path in main.values()]
    paths.extend(path for group in selected.values() for path in group)
    statuses, names = {}, {}
    for module in IMAGES:
        pcs = {v for path in paths for m, v in path if m == module}
        statuses[module], names[module] = _symbols(module, pcs, images)
    managed, methods = _managed(intro, {v for path in paths for m, v in path if m == "unknown"})

    def labels(path):
        frames = []
        for module, value in path:
            if module == "other" and frames and frames[-1] == "other":
                continue
            if module == "unknown" and value in methods:
                frames.append(methods[value])
                continue
            label = value if module == "system" else names.get(module, {}).get(value)
            frames.append(f"{module}!{label}" if label else module)
        return frames

    workers = {}
    for key, chosen in selected.items():
        dominant = [dict(threads=groups[key][p], samples=samples[key, p], frames=labels(p)) for p in chosen]
        workers[key] = dict(threads=counts[key], distinct_stacks=len(groups[key]), dominant_stacks=dominant)
    branches = []
    for count, path in main.values():
        branch = dict(samples=count, frames=labels(path))
        if branch not in branches:
            branches.append(branch)
    return dict(threads=threads, main_samples=main_samples, unknown_main_frame_nodes=unknown,
                symbols=statuses, representative_main_stacks=branches, workers=workers, managed=managed)


def summarize(path=None):
    """Read the selected report or the newest report and return a JSON-safe summary."""
    text, limited = _read(path)
    header = HEADER.match(text)
    if not header:
        raise ValueError("Expected a FOY local hang report v1")
    pid, threshold = header.groups()
    cursor, rows = header.end(), []
    while m := READING.match(text, cursor):
        point = tuple(map(int, m.groups()))
        if len(rows) >= 30 or (rows and point[0] <= rows[-1][0]):
            raise ValueError("Invalid hang report history")
        rows.append(point)
        cursor = m.end()
    sample = text[cursor:]
    end = re.search(r"^FOY sample exit status (-?[0-9]{1,10})\n?\Z", sample, re.M)
    status = int(end[1]) if end else None
    intro, _, trace = sample.partition("\nCall graph:\n")
    graph, separator, images = trace.partition("\nBinary Images:\n")
    graph = graph.partition("\nTotal number in stack")[0]
    wrong_pid = any(p != pid for p in re.findall(
        r"^(?:Sampling process |Analysis of sampling [^\n]+ \(pid |Process: +[^\n]+ \[)([0-9]+)\b",
        intro, re.M))
    # A domain or code buffer can disappear during the sampling interval.
    index = "FOY managed invalidated\n" if "\nFOY managed invalidated\n" in sample else intro
    data = _stacks("", "") if wrong_pid else _stacks(graph, images, index)
    if limited:
        reason = "size_limit"
    elif wrong_pid:
        reason = "pid_mismatch"
    elif status is None:
        reason = "missing_footer"
    elif status:
        reason = "sampler_failed"
    elif not (data["threads"] and separator and re.search(r"^ *0x[0-9a-fA-F]+ +- +0x", images, re.M)
              and "Sampling completed" in intro):
        reason = "incomplete_sample"
    else:
        reason = "complete"
    return dict(threshold_ms=int(threshold), **_metrics(rows),
                sample=dict(complete=reason == "complete", status=reason, exit_status=status, **data))


def describe(report):
    """Concise terminal view. The JSON form retains full call paths and counts."""
    sample = report["sample"]
    lines = []

    def show(label, text):
        lines.append(f"{label:<19}{text}")

    def cpu(window):
        return "unavailable" if not window else f"{window['cpu_percent']:.2f}%"

    def memory(value):
        return "unavailable" if value is None else f"{value:,} MiB"

    def path(branch):
        # A caller gives context when the leaf is just a system wait.
        # The JSON form preserves intermediate and unidentified frames.
        frames = branch["frames"]
        leaf = frames[-1]
        native = [f for f in frames if "!" in f and not f.startswith("system!")]
        managed = [f for f in native if not f.startswith(("unity!", "mono!"))]
        caller = (managed or native or [leaf])[-1]
        if "!" not in leaf:
            return f"{caller} … unknown" if caller != leaf else "symbols unavailable"
        return leaf if caller == leaf else f"{caller} … {leaf}"

    delay = report["main_delay_ms"]
    show("Main queue delay", "unavailable" if delay is None else f"{delay / 1000:.3f} s at capture")
    show("Process CPU", f"{cpu(report['stall'])} during stall, {cpu(report['preceding'])} before (100% = one core)")
    show("Memory", f"{memory(report['physical_footprint_mib'])}, recent peak {memory(report['recent_peak_mib'])}")
    status = "Complete" if sample["complete"] else "Partial, " + sample["status"].replace("_", " ")
    show("Thread sample", f"{status}. {sample['threads']} threads")
    managed = sample["managed"]
    if managed["matched"]:
        show("C# lookup", f"{managed['resolved']} of {managed['matched']} matched locations resolved")
    elif managed["status"] in ("malformed", "invalidated"):
        show("C# lookup", "unavailable, " + managed["status"] + " index")
    for branch in sample["representative_main_stacks"]:
        show("Main thread", f"{branch['samples']}/{sample['main_samples']} samples  {path(branch)}")
    roles = {"graphics": "Graphics", "metal_submission": "Metal submission", "job": "Job workers",
             "background_job": "Background jobs", "finalizer": "Finalizer"}
    for role, name in roles.items():
        group = sample["workers"].get(role)
        if group and group["dominant_stacks"]:
            top = group["dominant_stacks"][0]
            count = "1 thread" if group["threads"] == 1 else f"{top['threads']}/{group['threads']} threads"
            show(name, f"{count}  {path(top)}")
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path, nargs="?")
    args = parser.parse_args(argv)
    try:
        report = summarize(args.report)
    except ValueError as exc:
        print(json.dumps({"error": str(exc)}))
        return 2
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
