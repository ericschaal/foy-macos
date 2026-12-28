"""Replay a construction fly-through using only a locally converted Mac player."""
import argparse
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from build import build, NAME
from report import summarize


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path, help="Local converted .app")
    parser.add_argument("results", type=Path, help="New directory for measurements")
    parser.add_argument("--native", action="store_true", help="Disable MetalFX")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--render-only", action="store_true", help="Check Unity output only, without window sampling")
    mode.add_argument("--no-capture", action="store_true", help="Observe Metal presentation without ScreenCaptureKit")
    parser.add_argument("--uniform", action="store_true", help="Use one material across all submeshes")
    parser.add_argument("--floors", type=int, default=5)
    parser.add_argument("--frames", type=int, default=1600)
    parser.add_argument("--size", choices=["1920x1080", "2560x1440", "3200x1920"], default="2560x1440")
    args = parser.parse_args()
    if not 120 <= args.frames <= 8000 or not 1 <= args.floors <= 20:
        parser.error("Use 120–8000 frames and 1–20 floors")
    def require_idle():
        if subprocess.run(["/usr/bin/pgrep", "-ixq", "FountainOfYouth|PacingLab"]).returncode != 1:
            parser.error("Close other players before running the test")

    dest = args.results.resolve()
    if dest.is_relative_to(args.player.resolve()):
        parser.error("Choose a results directory outside the source app")
    require_idle()
    dest.mkdir(mode=0o700)
    path, log = dest / "frames.csv", dest / "player.log"
    width, height = args.size.split("x")
    with TemporaryDirectory(prefix="foy-pacing-") as work:
        app = build(args.player, Path(work))
        settings = {"version": 2, "metalfx": not args.native}
        (app.parent / "unity-port-fixes.json").write_text(json.dumps(settings))
        env = dict(os.environ, PACING_CSV=str(path), PACING_FRAMES=str(args.frames),
                   PACING_WINDOW="metal" if args.no_capture else str(int(not args.render_only)),
                   PACING_FLOORS=str(args.floors), PACING_UNIFORM=str(int(args.uniform)))
        require_idle()
        with (dest / "console.log").open("xb") as console:
            run = subprocess.run([app / "Contents/MacOS" / NAME, "-force-metal", "-screen-fullscreen", "0",
                                  "-screen-width", width, "-screen-height", height, "-logFile", log, "-silent-crashes"],
                                 cwd=work, env=env, stdin=subprocess.DEVNULL, stdout=console,
                                 stderr=subprocess.STDOUT, timeout=360)
        if run.returncode == 7:
            parser.error("The test window was hidden. Keep it visible on the active desktop throughout the run.")
        if run.returncode:
            parser.error(f"Player exited with {run.returncode}, see {log}")
    text = log.read_text(errors="replace")
    if (f"PacingLab start {width}x{height} vsync=1" not in text or "PacingLab complete" not in text or
            ("MetalFX Spatial:" in text) == args.native or "MetalFX Spatial unavailable" in text or
            any(needle in text for needle in ("Shader error", "Exception:", "script on this Behaviour"))):
        parser.error(f"Unexpected rendering configuration, see {log}")
    result = summarize(path, args.frames, not args.native,
                       window=not (args.render_only or args.no_capture), presentation=not args.render_only)
    result["window_sampled"] = "window" in result
    print(json.dumps(result, indent=2))
    if (result.get("input_mismatches") or result["output_mismatches"]
            or result.get("presentation", {}).get("content_mismatches")
            or any(result.get(stage, {}).get("reversals") for stage in ("window", "presentation"))):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
