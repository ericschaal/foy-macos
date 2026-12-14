"""Build the ARM64 Unity entry point. The enclosing app is signed by assemble.py."""
import hashlib
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile

from converter.files import move_exclusive
from .build import HERE, ROOT, TARGET, compiler


UNITY = "@executable_path/../Frameworks/UnityPlayer.dylib"
OPTION = "-max-async-pso-job-count"
SOURCES = ("ReadSettings.h", "ReadSettings.m", "PlayerEntry.mm")


def _compile(output, player):
    subprocess.run([*compiler(), HERE / "ReadSettings.m", HERE / "PlayerEntry.mm",
                    player, "-lc++", "-framework", "Foundation", "-o", output], check=True)


def _fixture(work):
    """Run only the argument checker, from a different directory with conflicting settings."""
    app = work / "Player fixture.app" / "Contents"
    binary = app / "MacOS/IslandView"
    binary.parent.mkdir(parents=True)
    (app / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleExecutable=binary.name, CFBundlePackageType="APPL", CFBundleIdentifier="local.foy.entry-test")))
    _compile(binary, HERE / "EntryFixture.cpp")
    cwd = work / "unrelated"
    cwd.mkdir()
    sidecar = work / "foy-fixes.json"
    on = b'{"version":1,"aa":"game","prewarm":true}'
    off = b'{"version":1,"aa":"taa","prewarm":false}'
    decoy = cwd / sidecar.name
    checks = 0

    def check(append, *args):
        nonlocal checks
        decoy.write_bytes(off if append else on)
        # A caller can supply its own argv[0]. Locate the bundle independently.
        run = subprocess.run(["caller-supplied argv0", *args], executable=binary, cwd=cwd, timeout=10)
        if run.returncode != (42 if append else 41):
            raise RuntimeError(f"Player entry fixture {checks + 1} failed with status {run.returncode}")
        checks += 1

    check(False)
    sidecar.symlink_to(decoy)
    check(False)
    sidecar.unlink()
    os.link(decoy, sidecar)
    check(False)
    sidecar.unlink()
    for data in (off, b'{"version":1,"aa":"taa"}', b"", b"{", on + b",",
                 on.replace(b"true", b"1"), on.replace(b"true", b'"true"'),
                 on.replace(b"game", b"unknown"), on.replace(b":1", b":2"),
                 on[:-1] + b',"prew\\u0061rm":true}', on.ljust(4097)):
        sidecar.write_bytes(data)
        check(False, "-batchmode", "-logFile", "with spaces", "-1")
    sidecar.write_bytes(on)
    check(True)
    check(True, "-batchmode", "-logFile", "with spaces", "-1", "", OPTION + "er")
    check(False, OPTION, "-1")
    check(False, "-" + OPTION.upper(), "7")
    check(False, OPTION.upper())
    check(False, "-" + OPTION + "=0")
    sidecar.write_bytes(b'{"prewarm":true,"aa":"taa","version":1}'.ljust(4096))
    check(True, "-screen-width", "1280")
    return checks


def build(executable: Path, unity: Path) -> dict:
    """Link one new executable against the staged player without modifying the dylib."""
    executable, unity = Path(executable).absolute(), Path(unity).absolute()
    if os.path.lexists(executable):
        raise FileExistsError(executable)
    if unity.is_symlink() or not unity.is_file():
        raise ValueError("Expected a staged UnityPlayer.dylib")
    scratch = ROOT / ".build/launcher"
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch, prefix="entry-") as work:
        cases = _fixture(Path(work))
    with tempfile.TemporaryDirectory(dir=executable.parent, prefix=".entry-") as work:
        binary = Path(work) / executable.name
        _compile(binary, unity)
        arch = subprocess.check_output(["xcrun", "lipo", "-archs", binary], text=True).strip()
        libraries = subprocess.check_output(["xcrun", "otool", "-L", binary], text=True).splitlines()[1:]
        if arch != "arm64" or UNITY not in {line.strip().split(" (", 1)[0] for line in libraries}:
            raise ValueError("Expected an ARM64 entry linked to the bundled UnityPlayer.dylib")
        binary.chmod(0o755)
        move_exclusive(binary, executable)
    return dict(target=TARGET, unity=UNITY, option=OPTION, value="1", fixture_cases=cases,
                sources={name: hashlib.sha256((HERE / name).read_bytes()).hexdigest() for name in SOURCES})
