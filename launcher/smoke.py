#!/usr/bin/env python3
"""Exercise the launcher panel and open a disposable argument recorder on macOS."""
import json
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import time
import uuid

from build import APP, APP_NAME, EXE, HERE, NAME, ROOT, STEAM_ID, compile_program, settings


def main():
    identifier = "local.foy.smoke." + uuid.uuid4().hex
    scratch = ROOT / ".build/launcher"
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="UI check ", dir=scratch) as work:
        folder = Path(work)
        (folder / ".foy-test-only").touch()
        (folder / "manifest.json").write_text(json.dumps(dict(
            game=NAME, diagnostic=False, bundle_identifier=identifier, arch="arm64",
            fixes=dict(version=1, aa=True, controls=["aa", "prewarm"]))))
        (folder / "steam_appid.txt").write_text(STEAM_ID + "\n")
        settings.write(folder, dict(settings.DEFAULTS, aa="taa", prewarm=True))
        for app, exe, bundle_id, source, extra in (
            (APP_NAME, "FountainOfYouth", identifier, "Smoke.m", ["-DFOY_STUB"]),
            (APP, EXE, identifier + ".launcher", "Launcher.m", [HERE / "Smoke.m"]),
        ):
            contents = folder / app / "Contents"
            binary = contents / "MacOS" / exe
            binary.parent.mkdir(parents=True)
            info = dict(CFBundleName=Path(app).stem, CFBundleExecutable=exe, CFBundleIdentifier=bundle_id,
                        CFBundlePackageType="APPL", NSHighResolutionCapable=True, LSUIElement=True)
            (contents / "Info.plist").write_bytes(plistlib.dumps(info))
            compile_program(binary, source, ["AppKit"], player_id=identifier, extra=extra)
            subprocess.run(["codesign", "--force", "--timestamp=none", "-s", "-", folder / app], check=True)
        subprocess.run([folder / APP / "Contents/MacOS" / EXE], check=True, timeout=15)
        receipt = folder / "arguments.json"
        for _ in range(100):
            if receipt.exists():
                break
            time.sleep(0.05)
        if settings.read(folder) != {"version": 1, "aa": "taa", "prewarm": True}:
            raise RuntimeError("Play did not save both rendering options")
        if not receipt.is_file() or json.loads(receipt.read_text()) != []:
            raise RuntimeError("Expected the disposable player to start with zero launch arguments")
        with tempfile.NamedTemporaryFile(prefix="panel-", suffix=".png", dir=scratch, delete=False) as image:
            with (folder / "panel.png").open("rb") as source:
                shutil.copyfileobj(source, image)
        print("AA and shader warm-up passed. Play supplied no launch arguments. Panel snapshot:", image.name)


if __name__ == "__main__":
    main()
