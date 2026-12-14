"""Check a completed IslandView tour offline. Use the same Pillow environment as UnityPy."""
import argparse
from collections import Counter, deque
import json
import math
from pathlib import Path
import re
import sys
import tempfile

if not __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from compatibility.metal_log import Validation

try:
    from PIL import Image, ImageStat
except ModuleNotFoundError:
    raise SystemExit("Pillow is required. Run this with the UnityPy environment.") from None

BUILD = Path(__file__).resolve().parents[1] / ".build"
# Keep expected coverage independent of the run being tested.
ISLANDS = {
    6: ("Island_Of_Hope", 44, ("beach", "shore", "water", "sea", "palms", "forest")),
    8: ("Island_Copper", 44, ("copper-aerial", "copper-ocotillo")),
    10: ("Island_Iron", 44, ("iron-aerial", "iron-pine")),
    12: ("Sulfur_Island", 44.15, ("sulfur-aerial", "sulfur-mangrove")),
    14: ("Bimini", 44, ("bimini-aerial", "bimini-rainforest")),
}
GPUI = dict(platform="Metal", custom="True", mode="Default", threads="x512", dispatch="512", side="16")
PROBES = 512
WARMUP = 5  # IslandView.Update ignores the first five successful queries after each cut.


def capture(path, size, problems):
    """Measure downsampled RGB. Alpha can be unused in a Unity screen capture."""
    try:
        with Image.open(path, formats=["PNG"]) as image:
            if image.size != size:
                problems.append(f"{path.stem} has the wrong resolution")
                return
            image.verify()
        with Image.open(path, formats=["PNG"]) as image:
            rgb = image.convert("RGB")
            rgb.thumbnail((256, 144), Image.Resampling.BOX)
    except (OSError, ValueError, SyntaxError, Image.DecompressionBombError):
        problems.append(f"{path.stem} has a missing or invalid PNG")
        return
    luma = rgb.convert("L")
    deviation = ImageStat.Stat(luma).stddev[0]
    count = rgb.width * rgb.height
    channels = [band.tobytes() for band in rgb.split()]
    pink = sum(r > 190 and b > 190 and g < 75 for r, g, b in zip(*channels)) / count
    black = sum(luma.histogram()[:12]) / count
    # Deliberately allow the dark mangrove and interior views.
    if pink > .001:
        problems.append(f"{path.stem} has magenta pixels typical of a missing shader")
    if black > .95:
        problems.append(f"{path.stem} is nearly black")
    if deviation < 3:
        problems.append(f"{path.stem} has almost no contrast")
    return dict(luma_stddev=round(deviation, 2), magenta_fraction=round(pink, 5),
                black_fraction=round(black, 5))


def logs(directory, problems, *, require_validation=False):
    """Return counts only. Unity logs contain local paths and object names."""
    counts = Counter()
    streams = set()
    validation = Validation()
    for name in ("Player.log", "console.log"):
        path = directory / name
        if name == "console.log" and not path.exists():
            continue
        try:
            lines = path.read_text(errors="replace").splitlines()
        except OSError:
            problems.append(f"Could not read {name}")
            continue
        if name == "Player.log" and "Memory Statistics:" not in lines:
            problems.append("Unity shutdown statistics missing")
        for line in lines:
            if line.startswith(("The referenced script", "A scripted object")):
                if re.search(r"\((?:probably )?(?:Crest[.]|GPUInstancer|MegaSplat|Boxophobic[.])", line):
                    counts["renderer_script_errors"] += 1
                elif line.startswith("The referenced script"):
                    counts["omitted_script_lines"] += 1
                else:
                    counts["omitted_layout_lines"] += 1
                continue
            if validation.receive(line):
                continue
            text = line.lower()
            if re.search(r"\b\w*exception\b", text):
                counts["exceptions"] += 1
            if re.search(r"segmentation fault|sig(?:abrt|bus|segv|kill|ill|term|trap)\b|fatal error|"
                         r"crash!!!|crashed|abort trap|killed: [0-9]+|assertion failed|"
                         r"terminated (?:by|with) signal|"
                         r"\bexit(?:ed)?(?: with)?(?:[ _-](?:code|status))?[ :=]+-?[1-9]\d*\b", text):
                counts["unclean_exits"] += 1
            if re.search(r"async texture load.*fail|(?:failed|unable|could not).*load.*texture|"
                         r"texture.*(?:not found|failed to load)", text):
                counts["texture_load_failures"] += 1
            if ".ress" in text and re.search(r"could not open|failed|not found|unable to read", text):
                # Count the file-open and subsequent texture-load messages once.
                streams.add(text.split(".ress")[0].rsplit("/", 1)[-1].rsplit("\\", 1)[-1])
            if "releasing render texture that is set as camera.targettexture" in text:
                counts["camera_target_errors"] += 1
            if "cannot initialize cloth" in text or "collisionmeshdata couldn't be created" in text:
                counts["cloth_errors"] += 1
            if (re.search(r"\bmetal\b|\bmtl\w+|\bshader\b|render pipeline|command buffer", text)
                    and re.search(r"warn|error|fail|invalid|unsupported|not supported|"
                                  r"could not|cannot|validation|timed out", text)):
                counts["graphics_diagnostics"] += 1
    counts.update(validation.counts)
    if require_validation and not validation.active():
        problems.append("Metal API and GPU validation must both be active")
    counts["missing_texture_streams"] = len(streams)
    for category, count in counts.items():
        if count and category not in ("omitted_script_lines", "omitted_layout_lines"):
            label = category.replace("_", " ")
            problems.append(f"{count} {label.removesuffix('s') if count == 1 else label}")
    return dict(counts)


def number(value):
    result = float(value)
    if not math.isfinite(result):
        raise ValueError
    return result


def route(islands, cycles):
    for cycle in range(cycles):
        prefix = f"cycle{cycle + 1}-" if cycle else ""
        for index, island in enumerate(islands):
            scene, sea, views = ISLANDS[island]
            yield cycle, index, scene, sea, [prefix + v for v in views]


def measurements(path, islands, report, cycles=1):
    problems = report["problems"]
    records = deque()
    for line in path.read_text().splitlines():
        if not line.strip():
            continue
        fields = line.split()
        row = dict(field.split("=", 1) for field in fields)
        if len(row) != len(fields):
            raise ValueError
        records.append(row)

    # Consume IslandView's ordered records so truncated, stale or concatenated
    # runs cannot pass by supplying another scene's valid values.
    def take(key):
        if not records or next(iter(records[0])) != key:
            raise ValueError
        return records.popleft()

    device = take("device")
    if device["device"] != "Metal":
        problems.append("Metal device required")
    # The first IslandView build used the same fixed grid without logging its size.
    report["probe_batch_size_inferred"] = "probes" not in device
    probes = report["probe_batch_size"] = int(device.get("probes", PROBES))
    if probes != PROBES:
        problems.append("Expected 512 probes per Crest batch")
    width, height = map(int, device["size"].split("x"))
    if width <= 0 or height <= 0:
        raise ValueError
    report["size"] = [width, height]

    for cycle, index, scene, sea, views in route(islands, cycles):
        info = take("scene")
        if info["scene"] != scene or int(info["index"]) != index or info["sky"] != "Skybox":
            problems.append(f"Expected {scene} at scene index {index} with skybox")
        if cycle == 0 and index == 0 and not GPUI.items() <= take("platform").items():
            problems.append("Expected Metal GPU Instancer configuration with 512 threads")
        terrain = take("terrain")
        if (int(terrain["terrain"]) < 1 or terrain["ocean"] != "True"
                or terrain["provider"] != "QueryDisplacements"):
            problems.append(f"{scene} is missing terrain or Crest displacement queries")
        ocean = take("initial_wind")
        wind = number(ocean["wind"])
        if (ocean["material"] != "Crest/Ocean" or abs(number(ocean["level"]) - sea) > .01
                or not 0 <= wind <= 60):
            problems.append(f"{scene} has incorrect Crest settings")
        fft = []
        while records and "fft_wind" in records[0]:
            row = take("fft_wind")
            fft.append(row["enabled"] == "True" and number(row["weight"]) > 0
                       and number(row["fft_wind"]) >= 0)
        if not any(fft):
            problems.append(f"{scene} has no active FFT waves")
        for name in views:
            texture = take("textures")
            if int(texture["textures"]) <= 0:
                problems.append(f"{name} has no resident textures")
            view = take("view")
            if view["view"] != name:
                problems.append(f"Expected camera {name}")
                continue
            managers, active = int(view["managers"]), int(view["initialized"])
            if managers <= 0 or active != managers:
                problems.append(f"{name} has inactive GPU Instancer managers")
            batches, missed, invalid = (int(view[k]) for k in ("water", "missed", "invalid"))
            low, high, speed, fps = (number(view[k]) for k in ("min", "max", "speed", "fps"))
            if (batches <= WARMUP or missed < 0 or invalid != 0
                    or not sea - 100 < low <= high < sea + 100 or not 0 <= speed < 1000
                    or wind > 0 and (high == low or speed == 0)):
                problems.append(f"{name} has invalid Crest probe results")
            if fps <= 0:
                problems.append(f"{name} has invalid frame timing")
            for key in ("errors", "warnings"):
                value = int(view[key])
                if value < report[key]:
                    problems.append(f"{name} has inconsistent event counters")
                report[key] = max(report[key], value)
            report["views"][name] = dict(fps=fps, managers=managers, initialized=active,
                                        aa=view.get("aa"), jittered=int(view.get("jittered", 0)),
                                        batches=batches, missed=missed, invalid=invalid,
                                        low=low, high=high, speed=speed,
                                        checked_probes=max(0, batches - WARMUP) * max(0, probes))
    final = take("finished")
    for key in ("errors", "warnings"):
        if int(final[key]) < report[key]:
            problems.append(f"Inconsistent final {key}")
        report[key] = max(report[key], int(final[key]))
    report["finished"] = final["finished"] == "true" and not records


def mesh_results(path, required, problems):
    """Reconcile the per-operation records and final counts. A missing run cannot pass."""
    roles = Counter()
    cases = {}
    seen = set()
    summary = []
    with path.open(errors="replace") as stream:
        for line in stream:
            if line.startswith("MeshCheck "):
                row = dict(f.split("=", 1) for f in line.split()[1:])
                key, role = row["key"], row["role"]
                changed = int(row["changed"])
                if (key, role) in seen or key in cases and cases[key] != changed:
                    raise ValueError("Inconsistent mesh records")
                if changed not in (0, 1) or role not in {"collider", "cloth", "read", "particle"}:
                    raise ValueError("Unknown mesh validation role")
                seen.add((key, role))
                cases[key] = changed
                roles[role] += 1
                if not int(row["vertices"]) == int(row["expected"]) > 0 or int(row["result"]) <= 0:
                    problems.append(f"Failed {role} mesh check")
            elif line.startswith("MeshChecks "):
                summary.append(dict(f.split("=", 1) for f in line.split()[1:]))
    if not required and not summary and not cases:
        return None
    counts = dict(total=len(cases), converted=sum(cases.values()), roles=roles)
    if (len(summary) != 1 or not cases or int(summary[0]["total"]) != len(cases)
            or int(summary[0]["passed"]) != len(cases)
            or int(summary[0]["converted"]) != counts["converted"]):
        problems.append("Missing or incomplete runtime mesh checks")
    return counts


def check(directory, island=None, require_meshes=False, *, require_validation=False, cycles=1,
          require_temporal=False):
    islands = [island] if isinstance(island, int) else list(island or ISLANDS)
    if cycles < 1 or len(set(islands)) != len(islands):
        raise ValueError("A tour needs a positive cycle count and distinct scenes")
    expected = [name for *_, views in route(islands, cycles) for name in views]
    problems = []
    report = dict(expected_views=len(expected), views={}, errors=0, warnings=0,
                  finished=False, problems=problems)
    try:
        measurements(directory / "measurements.txt", islands, report, cycles)
    except (OSError, ValueError, KeyError):
        problems.append("Incomplete or malformed measurements")
    if not report["finished"]:
        problems.append("Missing clean finish or extra run data")
    if require_temporal:
        for name, view in report["views"].items():
            if view["aa"] != "TAA" or view["jittered"] < 8:
                problems.append(f"{name} did not complete a temporal AA sequence")
    if report["errors"]:
        problems.append(f"Unity recorded {report['errors']} error event{'s' if report['errors'] != 1 else ''}")
    report["log"] = logs(directory, problems, require_validation=require_validation)
    try:
        report["mesh_checks"] = mesh_results(directory / "Player.log", require_meshes, problems)
    except (ValueError, KeyError, OSError):
        problems.append("Missing or malformed mesh results")
    if "size" in report:
        for name in expected:
            image = capture(directory / f"{name}.png", tuple(report["size"]), problems)
            if name in report["views"]:
                report["views"][name]["image"] = image
        if any(p.stem not in expected for p in directory.glob("*.png")):
            problems.append("Unexpected PNG files in run directory")
    report["ok"] = not problems
    return report


def write_summary(path, report, *, build=BUILD):
    target = path.resolve()
    if target.suffix != ".json" or not target.is_relative_to(build):
        raise ValueError("Choose a .json file under the project's .build directory")
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=target.parent, delete=False) as out:
        json.dump(report, out, indent=2, allow_nan=False)
        out.write("\n")
    Path(out.name).replace(target)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_dir", type=Path)
    parser.add_argument("--island", nargs="+", type=int, choices=ISLANDS, help="Match these lab islands in order")
    parser.add_argument("--cycles", type=int, default=1, help="Expected number of full tour cycles")
    parser.add_argument("--json", type=Path, help="Write a summary under .build")
    parser.add_argument("--require-meshes", action="store_true", help="Require a complete FOY_MESH_TEST run")
    parser.add_argument("--require-temporal", action="store_true", help="Require active temporal AA on all views")
    args = parser.parse_args()
    report = check(args.run_dir, args.island, args.require_meshes, cycles=args.cycles,
                   require_temporal=args.require_temporal)
    if args.json:
        try:
            write_summary(args.json, report)
        except (ValueError, OSError):
            parser.error("Could not write summary. Choose a writable .json file under .build")
    log = report["log"]
    print(f"{'PASS' if report['ok'] else 'FAIL'}  {len(report['views'])}/{report['expected_views']} views, "
          f"Unity errors {report['errors']}, warnings {report['warnings']}")
    if report.get("mesh_checks"):
        meshes = report["mesh_checks"]
        print(f"{meshes['total']} CPU mesh cases, {meshes['converted']} converted, "
              + ", ".join(f"{n} {role}" for role, n in sorted(meshes["roles"].items())))
    if report["views"]:
        views = report["views"].values()
        fps = [v["fps"] for v in views]
        inferred = " (batch size inferred)" if report["probe_batch_size_inferred"] else ""
        print(f"{sum(v['checked_probes'] for v in views):,} Crest probes checked{inferred}, "
              f"{min(fps):.1f}–{max(fps):.1f} FPS")
    print(f"Renderer fixture omitted scripts produced {log.get('omitted_script_lines', 0)} missing "
          f"references and {log.get('omitted_layout_lines', 0)} layout messages")
    for problem in report["problems"]:
        print(f"- {problem}")
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
