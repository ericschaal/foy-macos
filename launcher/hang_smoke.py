"""Exercise the real stall detector on two isolated synthetic programs."""
from pathlib import Path
import subprocess
import tempfile
import time

from build import HERE, ROOT, compiler


def check(path, force):
    folder = path / "Library/Logs"
    folder.mkdir(parents=True, mode=0o700)
    stub = path / "CheckHangReports"
    subprocess.run([*compiler(), HERE / "HangTests.m", "-o", stub], check=True)
    subprocess.run(["codesign", "--force", "--timestamp=none", "-s", "-", stub], check=True)
    start = time.monotonic()
    with subprocess.Popen([stub, path, "--stall"]) as app:
        try:
            while time.monotonic() - start < 30:
                files = list((folder / "FOY").glob("*.sample.txt"))
                if files:
                    break
                if app.poll() is not None:
                    raise RuntimeError(f"Fixture exited with {app.returncode} before capture")
                time.sleep(.1)
            else:
                raise RuntimeError("The synthetic hang was not detected")
            first = time.monotonic() - start
            if force:
                # The only target is our disposable command-line fixture.
                time.sleep(1)
                app.kill()
            status = app.wait(timeout=12)
        finally:
            if app.poll() is None:
                app.kill()
    if (status != (-9 if force else 0) or not 13 <= first <= 19 or
            len(list((folder / "FOY").glob("*.sample.txt"))) != 1):
        raise RuntimeError("Unexpected trigger time, fixture exit or report count")
    report, = files
    # macOS sample can finish writing after the fixture's forced exit.
    deadline = time.monotonic() + 15
    while True:
        contents = report.read_bytes()
        if b"Call graph:" in contents and b"Binary Images:" in contents:
            break
        if time.monotonic() > deadline:
            raise RuntimeError(f"Missing thread sample ({len(contents)} bytes)")
        time.sleep(.1)
    stack = contents.partition(b"Call graph:")[2].partition(b"Total number in stack")[0]
    if b"FOYIntentionalStall" not in stack:
        raise RuntimeError("The sampler missed the intentional stall")
    if (report.stat().st_mode & 0o777 != 0o600 or b"CheckHangReports" not in contents
            or f"game PID {app.pid},".encode() not in contents
            or not contents.startswith(b"FOY local hang report v1") or
            not force and b"FOY sample exit status 0" not in contents):
        raise RuntimeError("Private self-sample was incomplete")
    print(f"{'Forced exit' if force else 'Recovery'} passed in {first:.1f} seconds. "
          f"One private thread report ({len(contents)} bytes).", flush=True)


def main():
    scratch = ROOT / ".build/launcher"
    scratch.mkdir(parents=True, exist_ok=True)
    for force in (False, True):
        with tempfile.TemporaryDirectory(prefix="stall-", dir=scratch) as root:
            check(Path(root), force)


if __name__ == "__main__":
    main()
