#!/usr/bin/env python3
"""Exercise the real progress helper with an isolated, temporarily unresponsive AppKit host."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile
import time
import uuid

from build import HERE, ROOT, compiler


SCRATCH = ROOT / ".build/progress-ui"


def build(folder):
    app = folder / "Shader Progress Test.app"
    contents = app / "Contents"
    host = contents / "MacOS/ProgressHost"
    helper = contents / "Helpers/FOYShaderProgress"
    checks = folder / "ProgressTests"
    (folder / ".foy-test-only").touch()
    flags = [*compiler(), "-framework", "AppKit", "-framework", "Foundation"]
    for binary, source in ((host, "ProgressHost.m"), (helper, "ShaderProgress.m"), (checks, "ProgressTests.m")):
        binary.parent.mkdir(parents=True, exist_ok=True)
        extra = ["-framework", "CoreGraphics"] if binary == host else []
        subprocess.run([*flags, HERE / source, *extra, "-o", binary], check=True)
    identity = "local.foy.progress-test." + uuid.uuid4().hex
    (contents / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleIdentifier=identity, CFBundleExecutable=host.name, CFBundleName=app.stem, CFBundlePackageType="APPL",
        NSPrincipalClass="NSApplication", NSHighResolutionCapable=True, LSMinimumSystemVersion="11.0")))
    for target in (helper, app):
        subprocess.run(["codesign", "--force", "--timestamp=none", "-s", "-", target], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    subprocess.run([checks], check=True, timeout=5)
    subprocess.run([host, "--check"], check=True, timeout=5)

    # Send the complete input before starting the helper. It must exit before
    # creating NSApplication, even without a logged-in desktop.
    read, write = os.pipe()
    with os.fdopen(read, "rb") as reader:
        with os.fdopen(write, "wb") as producer:
            producer.write(b"0\n8\n1702\n")
        subprocess.run([helper, "1702"], stdin=reader, check=True, timeout=5)
    return app, checks


def snapshots(checks):
    for appearance in ("light", "dark"):
        args = [checks, "--snapshot"] + (["dark"] if appearance == "dark" else [])
        png = subprocess.check_output(args, timeout=8)
        if not png.startswith(b"\x89PNG\r\n\x1a\n"):
            raise RuntimeError("The offscreen panel did not produce a PNG")
        with tempfile.NamedTemporaryFile(dir=SCRATCH, prefix=f"panel-{appearance}-", suffix=".png", delete=False) as out:
            out.write(png)
        print(f"Offscreen {appearance} panel saved to {out.name}", flush=True)


def exercise(app, fullscreen, parent_exit):
    args = ["/usr/bin/open", "-n", "-W", app, "--args", "--host"]
    if fullscreen:
        args.append("--fullscreen")
    if parent_exit:
        args.append("--parent-exit")
    print("Leave the temporary test window in front during the 2.5-second simulation.", flush=True)
    subprocess.run(args, check=True, timeout=22)
    result = app.parent / "observations.json"
    # In the parent-exit case the observer deliberately outlives the host.
    deadline = time.monotonic() + 4
    while not result.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    if not result.is_file():
        raise RuntimeError("No observations. Check that the dummy host could become active on this desktop.")
    counts = json.loads(result.read_bytes())
    if (counts["samples"] < 20 or counts["visible"] < 10 or not counts["accessory"]
            or counts["lost_focus"] or counts["regular"]):
        raise RuntimeError(f"Progress visibility or activation check failed with {counts}")
    if parent_exit:
        if not counts["detached"]:
            raise RuntimeError("The helper did not release its pipe after the host exited")
    elif not (app.parent / "clean-exit").is_file():
        raise RuntimeError("The helper failed to exit cleanly after EOF")
    reason = "parent exit" if parent_exit else "EOF"
    print(f"Helper visible above the host in {counts['visible']} of {counts['samples']} samples. "
          f"Host kept focus. Helper closed on {reason}.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Compile, sign and test the pipe without a GUI")
    parser.add_argument("--fullscreen", action="store_true", help="Enter a native full-screen Space before the test")
    parser.add_argument("--parent-exit", action="store_true", help="Exit the host while another process holds the pipe")
    parser.add_argument("--snapshots", action="store_true", help="Also render only the synthetic panel to light/dark PNGs")
    args = parser.parse_args()
    if args.check and (args.fullscreen or args.parent_exit or args.snapshots):
        parser.error("--check runs without a desktop and cannot be combined with UI options")
    SCRATCH.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=SCRATCH, prefix="smoke-") as work:
        app, checks = build(Path(work))
        if args.check:
            print("Signed fixture, observer handshake, batch preparation and early EOF passed without a window.")
            return
        if args.snapshots:
            snapshots(checks)
        exercise(app, args.fullscreen, args.parent_exit)


if __name__ == "__main__":
    main()
