"""Exercise an isolated viewer build. Runs no game, Steam, Photon or save code."""
import argparse
import os
import plistlib
import resource
import subprocess
import tempfile
from pathlib import Path

if __package__:
    from . import check, check_water
else:
    import check
    import check_water

BUILD = Path(__file__).resolve().parents[1] / ".build"
LAB = BUILD / "renderlab/FOY Render Test.app"
VIEWER = BUILD.parent / "out/FOY Island Viewer.app"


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
    parser.add_argument("--validate", action="store_true", help="Enable Apple Metal API and shader validation")
    parser.add_argument("--island", type=int, choices=check.ISLANDS, help="Expect a single-island lab")
    args = parser.parse_args()
    if args.island and (args.viewer or args.water and args.island != 6):
        parser.error("The full viewer contains every island. The water test needs Island of Hope first.")
    exe = executable(VIEWER if args.viewer else LAB)
    logs = BUILD / "logs"
    logs.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix="water-" if args.water else "tour-", dir=logs))
    print(f"Testing in {directory}", flush=True)
    env = dict(os.environ, FOY_RENDER_DIR=str(directory), FOY_WATER_TEST=str(int(args.water)),
               FOY_LOW_MEMORY=str(int(args.low_memory)), FOY_MESH_TEST="1", FOY_PREVIEW_HUD="0")
    if args.validate:
        # Collect all failing draws in the disposable player. The offline
        # check rejects any validation errors even if Unity exits cleanly.
        env.update(MTL_DEBUG_LAYER="1", MTL_DEBUG_LAYER_ERROR_MODE="nslog", MTL_SHADER_VALIDATION="1",
                   MTL_SHADER_VALIDATION_REPORT_TO_STDERR="1", MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING="1")
    width, height = (1280, 720) if args.low_memory or args.water else (1920, 1080)
    with (directory / "console.log").open("xb") as console:
        result = subprocess.run([exe, "-screen-fullscreen", "0", "-screen-width", str(width),
                                 "-screen-height", str(height), "-logFile", directory / "Player.log"],
                                stdout=console, stderr=subprocess.STDOUT, env=env)
    if args.water:
        report = check_water.check(directory, require_validation=args.validate)
    else:
        report = check.check(directory, args.island, require_meshes=True, require_validation=args.validate)
    report.update(return_code=result.returncode, validation=args.validate,
                  peak_rss_bytes=resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
    if result.returncode:
        report["problems"].append("Test player exited abnormally")
    report["ok"] = not report["problems"]
    check.write_summary(directory / "summary.json", report)
    print("PASS" if report["ok"] else "FAIL", report["problems"])
    return int(not report["ok"])


if __name__ == "__main__":
    raise SystemExit(main())
