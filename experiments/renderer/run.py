"""Exercise an isolated viewer build. Runs no game, Steam, Photon or save code."""
import argparse
from contextlib import nullcontext
import os
import plistlib
import resource
import subprocess
import tempfile
import time
from pathlib import Path

if __package__:
    from . import check, check_water
else:
    import check
    import check_water
from compatibility.metal_log import ENVIRONMENT

BUILD = Path(__file__).resolve().parents[2] / ".build"
LAB = BUILD / "renderlab/FOY Render Test.app"
VIEWER = BUILD / "renderlab/FOY Island Viewer.app"


def executable(bundle):
    contents = bundle / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    managed = contents / "Resources/Data/Managed"
    if (info["CFBundleIdentifier"] != "local.foy.render-test"
            or info["CFBundleExecutable"] != "IslandView"
            or not info.get("NSHighResolutionCapable")
            or not (managed / "IslandView.dll").is_file()
            or (contents / "PlugIns").exists()
            or any((managed / name).exists() for name in
                   ("Assembly-CSharp.dll", "Photon.Realtime.dll", "PhotonClient.dll",
                    "com.rlabrecque.steamworks.net.dll"))):
        raise ValueError("Rebuild the isolated viewer first")
    subprocess.run(["codesign", "--verify", "--deep", bundle], check=True)
    return contents / "MacOS/IslandView"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--viewer", action="store_true", help="Test the self-contained viewer under out")
    parser.add_argument("--water", action="store_true", help="Run the fixed-resolution water seam test")
    parser.add_argument("--low-memory", action="store_true", help="Exercise the smaller viewer preset")
    parser.add_argument("--temporal", action="store_true", help="Require active temporal AA on all settled views")
    parser.add_argument("--validate", action="store_true", help="Enable Apple Metal API and shader validation")
    parser.add_argument("--warmup-tour", choices=("on", "off", "prepare", "sweep"),
                        help="Measure first frames, or sweep the full plan in batch mode")
    parser.add_argument("--offscreen", action="store_true", help="Only smoke-test warmup with manual camera draws")
    parser.add_argument("--island", nargs="+", type=int, choices=check.ISLANDS, help="Expect these lab islands in order")
    parser.add_argument("--cycles", type=int, default=1, help="Repeat the scene sequence in one player process")
    args = parser.parse_args()
    if args.temporal and args.water:
        parser.error("The offscreen water measurement disables all post-processing")
    if args.cycles < 1 or args.water and args.cycles != 1:
        parser.error("Use a positive cycle count for island tours. The water diagnostic runs once.")
    if args.island and (args.viewer or args.water and args.island[0] != 6):
        parser.error("The full viewer contains every island. The water test needs Island of Hope first.")
    if args.warmup_tour and (args.viewer or args.water or args.temporal or args.cycles != 1):
        parser.error("--warmup-tour uses a single route through the isolated lab")
    if args.offscreen and not args.warmup_tour:
        parser.error("--offscreen requires a warmup tour")
    if args.warmup_tour == "sweep":
        args.offscreen = True
    exe = executable(VIEWER if args.viewer else LAB)
    policy = nullcontext()
    launch_options = ()
    if args.warmup_tour:
        from converter.settings import PREPARE_ARGS
        from experiments.renderer.warmup_plan import trial_settings
        if not (LAB / "Contents/Resources/FOYWarmup.tsv").is_file():
            parser.error("Build with experiments/renderer/build.py --warmup-lab first")
        if args.warmup_tour == "prepare":
            launch_options = PREPARE_ARGS
        policy = trial_settings(LAB.parent, args.warmup_tour in ("on", "sweep"))
    logs = BUILD / "logs"
    logs.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix="water-" if args.water else "tour-", dir=logs))
    print(f"Testing in {directory}", flush=True)
    env = dict(os.environ, FOY_RENDER_DIR=str(directory), FOY_WATER_TEST=str(int(args.water)),
               FOY_TOUR_CYCLES=str(args.cycles),
               FOY_VIEWER_TEMPORAL=str(int(args.temporal)),
               FOY_GEOMETRY_CHECKS=str(int(args.validate)),
               FOY_LOW_MEMORY=str(int(args.low_memory)), FOY_MESH_TEST="1", FOY_PREVIEW_HUD="0",
               FOY_WARMUP_TOUR="1" if args.warmup_tour else "0",
               FOY_WARMUP_SWEEP="1" if args.warmup_tour == "sweep" else "0")
    if args.validate:
        # Collect all failing draws in the disposable player. The offline
        # check rejects any validation errors even if Unity exits cleanly.
        env.update(ENVIRONMENT)
    width, height = (1280, 720) if args.low_memory or args.water else (1920, 1080)
    with policy, (directory / "console.log").open("xb") as console:
        timer = ["/usr/bin/time", "-l", "-o", directory / "usage.txt"] if args.warmup_tour else []
        start = time.monotonic()
        result = subprocess.run([*timer, exe, *launch_options, *(["-batchmode"] if args.offscreen else []),
                                 "-screen-fullscreen", "0", "-screen-width", str(width),
                                 "-screen-height", str(height), "-logFile", directory / "Player.log"],
                                stdout=console, stderr=subprocess.STDOUT, env=env)
        elapsed = time.monotonic() - start
    if args.warmup_tour:
        from experiments.player.host import memory_report
        from experiments.renderer.warmup_plan import first_frames, sweep_report
        problems = []
        report = dict(problems=problems, diagnostics=check.logs(directory, problems, require_validation=args.validate))
        report.update(memory_report((directory / "usage.txt").read_text()), wall_seconds=round(elapsed, 3))
        sizes = [len(check.ISLANDS[i][2]) for i in args.island or check.ISLANDS]
        try:
            report["first_frames"] = first_frames(directory / "first-frames.txt", sizes, args.warmup_tour != "off",
                                                  offscreen=args.offscreen, prepare=args.warmup_tour == "prepare")
            plan = (LAB / "Contents/Resources/FOYWarmup.tsv").read_bytes()
            if args.warmup_tour == "prepare":
                report["preparation"] = sweep_report(directory / "startup.txt", plan,
                                                     report["first_frames"], startup=True)
            if args.offscreen and args.warmup_tour != "off":
                report["sweep"] = sweep_report(directory / "sweep.txt", plan, report["first_frames"])
                if args.warmup_tour in ("prepare", "sweep") and report["sweep"]["unavailable_rows"]:
                    problems.append("Full shader list was not submitted")
        except (ValueError, OSError):
            problems.append("Invalid first frame measurements or warmup counters")
    elif args.water:
        report = check_water.check(directory, require_validation=args.validate)
    else:
        report = check.check(directory, args.island, require_meshes=True,
                             require_validation=args.validate, cycles=args.cycles, require_temporal=args.temporal)
    report.update(return_code=result.returncode, validation=args.validate)
    report.setdefault("peak_rss_bytes", resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
    if result.returncode:
        report["problems"].append("Test player exited abnormally")
    report["ok"] = not report["problems"]
    check.write_summary(directory / "summary.json", report)
    print("PASS" if report["ok"] else "FAIL", report["problems"])
    return int(not report["ok"])


if __name__ == "__main__":
    raise SystemExit(main())
