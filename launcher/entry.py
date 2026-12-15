"""Build the ARM64 Unity entry point. The enclosing app is signed by assemble.py."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile

from converter.files import move_exclusive
from converter.publish import IDENTIFIER as PLAYER_ID
from paths import STEAM_ID
from .build import HERE, ROOT, TARGET, compiler


UNITY = "@executable_path/../Frameworks/UnityPlayer.dylib"
OPTION = "-max-async-pso-job-count"
SOURCES = ("ReadSettings.h", "ReadSettings.m", "PlayerEntry.mm", "SteamStartup.h", "SteamStartup.m", "Preparation.m",
           "PreparationStore.h", "PreparationStore.m", "ShaderProgress.m", "HangReports.h", "HangReports.m",
           "ManagedFrames.h", "ManagedFrames.m")
BRIDGE = {"_FOYBeginShaderPreparation", "_FOYShaderPreparationProgress", "_FOYEndShaderPreparation",
          "_FOYSteamInitializationFailed"}


def _compile(output, player, *, steam="SteamStartup.m"):
    subprocess.run([*compiler(), "-DFOY_PLAYER_ID=@" + json.dumps(PLAYER_ID),
                    "-DFOY_STEAM_ID=@" + json.dumps(STEAM_ID),
                    HERE / "ReadSettings.m", HERE / "PlayerEntry.mm", HERE / steam,
                    HERE / "Preparation.m", HERE / "PreparationStore.m", HERE / "HangReports.m",
                    HERE / "ManagedFrames.m", player, "-lc++",
                    "-Wl,-export_dynamic", "-framework", "Foundation", "-framework", "Metal", "-framework", "AppKit",
                    "-o", output], check=True)
    symbols = subprocess.check_output(["xcrun", "nm", "-gU", output], text=True)
    if not BRIDGE <= {line.split()[-1] for line in symbols.splitlines() if line.strip()}:
        raise ValueError("Missing native player startup exports")


def _helper(contents, work):
    """Test the cache and pipe protocol without opening AppKit during conversion."""
    appkit = ["-framework", "AppKit", "-framework", "Foundation"]
    recorder = work / "CheckHangReports"
    subprocess.run([*compiler(), HERE / "HangTests.m", "-o", recorder], check=True)
    home = work / "fixture-home"
    home.mkdir(mode=0o700)
    subprocess.run([recorder, home], check=True, timeout=10)
    store = work / "CheckStore"
    subprocess.run([*compiler(), HERE / "PreparationStore.m", HERE / "StoreTests.m",
                    "-framework", "Foundation", "-framework", "Metal", "-o", store], check=True)
    subprocess.run([store, work], check=True, timeout=15)
    checks = work / "CheckProgress"
    subprocess.run([*compiler(), HERE / "ProgressTests.m", *appkit, "-o", checks], check=True)
    subprocess.run([checks], check=True, timeout=10)
    # Test the helper in isolation. Starting code from inside a partially
    # assembled Unity bundle can block on assessment of its large resources.
    helper = work / "FOYShaderProgress"
    subprocess.run([*compiler(), HERE / "ShaderProgress.m", *appkit, "-o", helper], check=True)
    subprocess.run(["codesign", "--force", "--timestamp=none", "-s", "-", helper], check=True)
    subprocess.run(["codesign", "--verify", "--strict", helper], check=True)
    read, write = os.pipe()
    with os.fdopen(read, "rb") as stream:
        with os.fdopen(write, "wb") as producer:
            producer.write(b"0\n4\n12\n")
        subprocess.run([helper, "12"], stdin=stream, timeout=15, check=True)
    target = contents / "Helpers" / helper.name
    target.parent.mkdir()
    shutil.copyfile(helper, target)
    target.chmod(0o755)
    subprocess.run(["codesign", "--verify", "--strict", target], check=True)
    return hashlib.sha256(target.read_bytes()).hexdigest()


def _fixture(work):
    """Run only the argument checker, from a different directory with conflicting settings."""
    app = work / "Player fixture.app" / "Contents"
    binary = app / "MacOS/IslandView"
    binary.parent.mkdir(parents=True)
    (app / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleExecutable=binary.name, CFBundlePackageType="APPL", CFBundleIdentifier="local.foy.entry-test")))
    _compile(binary, HERE / "EntryFixture.cpp", steam="SteamFixture.m")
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
    sidecar.write_bytes(b'{"prewarm":true,"aa":"taa","version":1,"hang_reports":true}')
    check(True)
    sidecar.write_bytes(b'{"prewarm":true,"aa":"taa-shared","version":1,"hang_reports":true}')
    check(True)
    sidecar.write_bytes(b'{"version":1,"aa":"taa","hang_reports":true}')
    check(False)
    sidecar.write_bytes(b'{"prewarm":true,"aa":"taa","version":1}'.ljust(4096))
    check(True, "-screen-width", "1280")
    # The same executable now identifies as the production player. Both
    # Steam discovery and the modal UI are stand-ins linked only by this test.
    (app / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleExecutable=binary.name, CFBundlePackageType="APPL", CFBundleIdentifier=PLAYER_ID)))

    def launch(args, code, message, prompts, *, client_id=None):
        nonlocal checks
        env = os.environ.copy()
        env.pop("SteamAppId", None)
        if client_id is not None:
            env["SteamAppId"] = client_id
        run = subprocess.run([binary, *args], cwd=cwd, env=env, capture_output=True, text=True, timeout=10)
        if (run.returncode != code or message not in run.stderr or run.stdout.splitlines() != prompts
                or (not message and "FOY:" in run.stderr)):
            raise RuntimeError(f"Unexpected Steam startup result for fixture {checks + 1}: {run.returncode}")
        checks += 1

    # A correct file in the caller's working directory cannot repair an
    # incomplete Finder copy. A client launch can already have an app ID.
    app_id = work / "steam_appid.txt"
    decoy_id = cwd / app_id.name
    decoy_id.write_text(STEAM_ID)
    silent = ["--fixture-client", "-batchmode"]
    launch(["--fixture-client"], os.EX_CONFIG, app_id.name, ["appid"])
    launch(silent, os.EX_CONFIG, app_id.name, [], client_id="0")
    launch(silent, 42, "", [], client_id=STEAM_ID)
    for data in (b"", b"0", STEAM_ID.encode() + b"\0", b" " * 65):
        app_id.write_bytes(data)
        launch(silent, os.EX_CONFIG, app_id.name, [], client_id=STEAM_ID)
    app_id.unlink()
    app_id.symlink_to(decoy_id)
    launch(silent, os.EX_CONFIG, app_id.name, [])
    app_id.unlink()
    os.link(decoy_id, app_id)
    launch(silent, os.EX_CONFIG, app_id.name, [])
    app_id.unlink()
    app_id.write_text(STEAM_ID + "\r\n")
    for args, code, message, prompts in (
        ([], os.EX_UNAVAILABLE, "Steam is not running", ["player"]),
        (["-batchmode"], os.EX_UNAVAILABLE, "Steam is not running", []),
        (["--silent-crashes"], os.EX_UNAVAILABLE, "Steam is not running", []),
        (["--fixture-client"], 42, "", []),
        (["--fixture-client", "--fixture-failure"], 42, "Steam initialization failed", ["init"]),
        (["--fixture-client", "--fixture-failure", "-NOgraphics"], 42, "Steam initialization failed", []),
    ):
        launch(args, code, message, prompts)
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
        helper_digest = _helper(executable.parent.parent, Path(work))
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
                progress_helper_sha256=helper_digest,
                sources={name: hashlib.sha256((HERE / name).read_bytes()).hexdigest() for name in SOURCES})
