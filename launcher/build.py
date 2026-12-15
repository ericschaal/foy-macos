#!/usr/bin/env python3
"""Compile, test and sign the optional native launcher without opening it."""
import argparse
import json
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(ROOT))
from converter import settings
from converter.publish import IDENTIFIER as PLAYER_ID
from paths import APP_NAME, NAME, STEAM_ID

APP = "FOY Launcher.app"
EXE = "FOYLauncher"
IDENTIFIER = "local.foy.launcher"
TARGET = "arm64-apple-macos11.0"


def compiler():
    sdk = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip()
    return ["xcrun", "clang", "-isysroot", sdk, "-target", TARGET, "-O2",
            "-fobjc-arc", "-fblocks", "-Wall", "-Wextra", "-Werror"]


def compile_program(output, source, frameworks, *, player_id=PLAYER_ID, extra=()):
    subprocess.run([*compiler(),
                    "-DFOY_NAME=@" + json.dumps(NAME), "-DFOY_STEAM_ID=@" + json.dumps(STEAM_ID),
                    "-DFOY_PLAYER_ID=@" + json.dumps(player_id),
                    HERE / "ReadSettings.m", HERE / "Settings.m", HERE / source, *extra, "-framework", "Foundation",
                    *[arg for name in frameworks for arg in ("-framework", name)], "-o", output], check=True)


def test(work):
    """Run a Foundation-only fixture and check interoperability with the Python settings."""
    binary = work / "CheckSettings"
    compile_program(binary, "Tests.m", [])
    folder = work / "fixture"
    player = folder / APP_NAME / "Contents"
    (player / "MacOS").mkdir(parents=True)
    (folder / ".foy-test-only").touch()
    executable = player / "MacOS/FountainOfYouth"
    executable.write_bytes(b"fixture")
    executable.chmod(0o700)
    identity = PLAYER_ID
    (player / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleIdentifier=identity, CFBundleExecutable=executable.name, CFBundleName=NAME)))
    (folder / "manifest.json").write_text(json.dumps(
        dict(game=NAME, diagnostic=False, bundle_identifier=identity, arch="arm64",
             fixes=dict(version=1, aa=True, controls=["aa", "prewarm", "hang-reports", settings.SHARED_TAA]))))
    (folder / "steam_appid.txt").write_text(STEAM_ID + "\n")
    with settings.locked(folder):
        settings.write(folder, dict(settings.DEFAULTS, aa="taa", prewarm=True, hang_reports=True))
        subprocess.run([binary, "--locked"], cwd=folder, check=True)
    subprocess.run([binary], cwd=folder, check=True)
    if settings.read(folder) != {"version": 1, "aa": "smaa", "prewarm": True, "hang_reports": True}:
        raise ValueError("Launcher and converter disagree on the saved settings")


def build(output):
    output = Path(output).expanduser().absolute()
    if output.is_symlink():
        raise ValueError("Choose a real launcher output directory")
    output.mkdir(parents=True, exist_ok=True)
    destination = output / APP
    if destination.exists() or destination.is_symlink():
        raise FileExistsError("Build the launcher in a fresh staging directory")
    scratch = ROOT / ".build/launcher"
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch) as work:
        test(Path(work))
    with tempfile.TemporaryDirectory(dir=output, prefix=".launcher-") as work:
        app = Path(work) / APP
        contents = app / "Contents"
        binary = contents / "MacOS" / EXE
        binary.parent.mkdir(parents=True)
        compile_program(binary, "Launcher.m", ["AppKit"], extra=[HERE / "SteamStartup.m"])
        info = dict(CFBundleExecutable=EXE, CFBundleIdentifier=IDENTIFIER, CFBundleName="FOY Launcher",
                    CFBundlePackageType="APPL", CFBundleVersion="4", CFBundleShortVersionString="1.2.0",
                    NSPrincipalClass="NSApplication", NSHighResolutionCapable=True, LSMinimumSystemVersion="11.0")
        (contents / "Info.plist").write_bytes(plistlib.dumps(info))
        subprocess.run(["codesign", "--force", "--timestamp=none", "-s", "-", app], check=True)
        subprocess.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
        if subprocess.check_output(["lipo", "-archs", binary], text=True).strip() != "arm64":
            raise ValueError("Expected an ARM64 launcher")
        app.rename(destination)
    return destination


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="Staging directory beside the playable app")
    print(build(parser.parse_args().output))
