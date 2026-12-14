"""Resolve opt-in private-host error traces against verified Windows assemblies."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path

from paths import APP_NAME, DATA_NAME, get_game
from source_check import inventory
from .errors import MESSAGES
from .host import phase_counts


LABELS = {message: key for key, message in MESSAGES.items()}
MODULES = {"Assembly-CSharp", "Assembly-CSharp-firstpass", "Photon.Realtime", "PhotonClient",
           "Crest", "Unity.InputSystem", "Unity.Postprocessing.Runtime", "Unity.TextMeshPro",
           "com.rlabrecque.steamworks.net"}


def methods(row):
    for pair in row.get("methods", ()):
        if (isinstance(pair, list) and len(pair) == 2 and isinstance(pair[0], str)
                and pair[0] in MODULES and type(pair[1]) is int and pair[1] > 0):
            yield tuple(pair)
        else:
            yield None


def resolve(rows, game, bundles):
    """Only decode metadata if every copy matches the supported Windows digest."""
    import dnfile
    expected = inventory()
    requested = {key for row in rows if row.get("event") == "error_trace" for key in methods(row) if key}
    matches = {}
    mapping = {}
    for module in sorted({key[0] for key in requested} | {"Crest"}):
        filename = module + ".dll"
        name = f"{DATA_NAME}/Managed/{filename}"
        source = game / name
        copies = [source, *(bundle / "Contents/Resources/Data/Managed" / filename for bundle in bundles)]
        matches[module] = False
        if name not in expected:
            continue
        size, digest = expected[name]
        try:
            if any(not p.is_file() or p.is_symlink() or p.stat().st_size != size for p in copies):
                continue
            data = source.read_bytes()
            if hashlib.sha256(data).hexdigest() != digest or any(p.read_bytes() != data for p in copies[1:]):
                continue
        except OSError:
            continue
        matches[module] = True
        if not any(key[0] == module for key in requested):
            continue
        image = dnfile.dnPE(data=data, clr_lazy_load=True)
        for owner in image.net.mdtables.TypeDef:
            for index in owner.MethodList:
                key = module, index.row_index
                if key in requested:
                    mapping[key] = f"{owner.TypeName}.{index.row.Name}"
    return mapping, matches


def ocean(rows, errors):
    snapshots = [r for r in rows if r.get("event") == "crest"]
    callbacks = [r for r in snapshots if r.get("on_log") is True]
    settled = [r for r in snapshots if r.get("on_log") is False and r.get("error_frame") is False]

    def active(r):
        return all(r.get(k) is True for k in ("ocean_active", "renderer_active", "displacements"))

    def waiting(r):
        return (active(r) and r.get("ready") is False and
                (r.get("owner") is False or r.get("stamp") == -1 or r.get("prior_stamp") == -1))

    def complete(r):
        prev, now = r.get("prior_stamp"), r.get("stamp")
        return (active(r) and all(r.get(k) is True for k in ("ready", "owner", "prior_owner"))
                and type(prev) in (float, int) and type(now) in (float, int)
                and prev >= 0 and now - prev >= .0001 and r.get("checked") == 512 and r.get("invalid") == 0)

    ready = next((i for i, r in enumerate(rows) if r.get("event") == "world"
                  and r.get("loaded") and r.get("control") and r.get("clear")), len(rows))
    frames = [r["frame"] for i, r in errors]
    valid = [r["frame"] for r in settled if type(r.get("frame")) is int and complete(r)]
    warm = (bool(frames and valid) and all(i < ready for i, r in errors)
            and frames == [r.get("frame") for r in callbacks] and all(map(waiting, callbacks))
            and frames == list(range(frames[0], frames[0] + len(frames)))
            and valid[0] == frames[-1] + 1 and len(valid) == len(settled))
    return dict(startup_only=warm, first_valid_frame=valid[0] if valid else None,
                validated_samples=512 * len(valid))


def controller(rows, errors):
    def indices(kind, **fields):
        return [i for i, r in enumerate(rows) if r.get("event") == kind and fields.items() <= r.items()]

    alive = indices("player_before_exit", controller_reference=True, controller_alive=True)
    leaving = indices("host", stage="return")
    quit_at = indices("quit_requested")
    stale = (bool(errors) and len(alive) == len(leaving) == len(quit_at) == 1
             and all(alive[0] < leaving[0] < i < quit_at[0] and r.get("level") is True
                     and r.get("controller_reference") is True and r.get("controller_alive") is False
                     for i, r in errors))
    return dict(frames=[r["frame"] for i, r in errors], stale_during_unload=stale)


def unnamed_children(rows):
    events = [r for r in rows if r.get("event") == "entity_check"]
    if len(events) != 1 or events[0].get("available") is not True:
        return None
    fields = ("live_unnamed", "live_with_id", "saved", "null_names", "parents_found", "single_child",
              "matched", "unique_matches", "unmatched", "serializers", "packets", "registered", "types_matched")
    if any(type(events[0].get(key)) is not int or events[0][key] < 0 for key in fields):
        return None
    return {key: events[0][key] for key in fields}


def summarize(rows, mapping):
    """Describe the evidence separately from the original strict test verdict."""
    logs = [r.get("category") for r in rows if r["event"] == "unity_log" and r["severity"] != "Warning"]
    traces = [(i, r) for i, r in enumerate(rows) if r["event"] == "error_trace"]
    resolved = bool(logs) and logs == [r.get("category") for i, r in traces]
    if any(r["event"] == "probe_error" or r.get("errors", 0) > len(logs)
           or r["event"] == "quitting" and r.get("errors") != len(logs) for r in rows):
        resolved = False
    counts = Counter()
    groups = {name: [] for name in MESSAGES}
    for i, row in traces:
        category = LABELS.get(row.get("category"))
        callers = tuple(mapping.get(key) for key in methods(row))
        observer = row.get("observer_caller")
        if (not category or not callers or not all(callers) or type(observer) is not bool
                or type(row.get("frame")) is not int or row["frame"] < 0):
            resolved = False
            continue
        counts[category, callers, observer] += 1
        groups[category].append((i, row))
    calls = [dict(category=k, callers=list(stack), observer_caller=o, count=n)
             for (k, stack, o), n in counts.items()]
    callback, failure = groups["join_callback"], groups["join_error"]
    same = (len(callback) == len(failure) == 1 and callback[0][1]["frame"] == failure[0][1]["frame"]
            and all(r.get("room_missing") is True for i, r in callback + failure))
    water = ocean(rows, groups["ocean"])
    player = controller(rows, groups["missing_controller"])
    if not resolved:
        water["startup_only"] = player["stale_during_unload"] = False
    return dict(observed_errors=len(logs), all_resolved=resolved, same_missing_room_response=same and resolved,
                ocean=water, controller=player, unnamed_children=unnamed_children(rows), calls=calls)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="Local .build/logs/host-* or reload-* directory")
    parser.add_argument("--game", type=Path, help="Windows installation (defaults to FOY_GAME_DIR or game/)")
    parser.add_argument("--playable", type=Path, help="Also require identical emitters in this playable .app")
    args = parser.parse_args(argv)
    run = args.run.resolve()
    try:
        rows = [json.loads(line) for line in (run / "events.jsonl").read_text().splitlines()]
        summary = json.loads((run / "summary.json").read_bytes())
        bundles = [run.parent.parent / "test" / APP_NAME]
        if args.playable:
            bundles.append(args.playable)
        mapping, match = resolve(rows, get_game(args.game), bundles)
        report = summarize(rows, mapping)
        report["windows_matches"] = match
        report["errors_by_phase"] = phase_counts(rows, summary["reload"])
        report["strict_host_passed"] = summary["ok"] is True
        if report["observed_errors"] != summary["errors"]:
            raise ValueError("Mismatched events and summary")
    except (OSError, KeyError, ValueError, TypeError, AttributeError):
        parser.error("Expected a complete private host run and matching summary")
    print(json.dumps(report, indent=2))
    return 0 if report["all_resolved"] and all(match.values()) else 1


if __name__ == "__main__":
    raise SystemExit(main())
