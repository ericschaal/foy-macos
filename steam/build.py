"""Build a Steamworks.NET overlay and validate it offline using Unity's ARM64 Mono."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
if not __package__:
    sys.path.insert(0, str(ROOT))
from paths import DATA_NAME, get_game
from runtime import ROSLYN, COMPILER_FILES, check_compiler

BUILD = ROOT / ".build/steam"
SOURCE = BUILD / "source"
ASM = "com.rlabrecque.steamworks.net"
REV = "53d17180582752d7d8c9a757742da3a52dfc33d4"
NATIVE_SHA = "162b0c71e1e724582a884c95f2748cb20944a003e858c017dc6bdd10c18e1536"
LEGACY_MANAGED_SHA = "134a6d2e1005e36922866029d96dfae32077827d37f3a5195acf9a834cd1a7a4"
MANAGED_SHA = "02897a59e7f29aa54389277550f689576fd2c6c1394e8881667277b1b2255d3e"
STARTUP_SOURCE = ROOT / "vendor/steamworks.net/Steam.cs"
MACROS = "UNITY_STANDALONE_OSX,UNITY_STANDALONE,UNITY_64,UNITY_2017_1_OR_NEWER,UNITY_2022_3_OR_NEWER"


def require(condition, detail):
    if not condition:
        raise SystemExit(detail)


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def run(*args):
    subprocess.run(args, cwd=ROOT, check=True)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def checkout():
    if not SOURCE.exists():
        require(os.environ.get("FOY_OFFLINE") != "1", "Steamworks.NET is absent from the offline cache")
        run("git", "clone", "--depth", "1", "--branch", "20.1.0",
            "https://github.com/rlabrecque/Steamworks.NET.git", SOURCE)
    require(output("git", "-C", SOURCE, "rev-parse", "HEAD") == REV,
            f"Expected Steamworks.NET 20.1.0 at {REV}")
    require(not output("git", "-C", SOURCE, "status", "--porcelain", "--", ASM),
            f"Expected an unchanged source checkout in {SOURCE}")


def compile_dll(path, refs, sources):
    run("dotnet", "--roll-forward", "Major", ROSLYN / "csc.dll",
        "-nologo", "-noconfig", "-nostdlib+", "-langversion:9.0",
        "-target:library", "-optimize+", "-deterministic+", "-define:" + MACROS,
        *[f"-r:{ref}" for ref in refs], f"-out:{path}", *sources)


def validate_api(payload, windows, managed, mac_refs):
    runtime = payload / "Variations/macos_arm64_player_nondevelopment_mono"
    mono = runtime / "UnityPlayer.app/Contents/Frameworks/libmonobdwgc-2.0.dylib"
    for platform, dirs in [("win", [mac_refs, windows]), ("mac", [managed, mac_refs, windows])]:
        run(sys.executable, ROOT / "steam/check_mono.py", mono, os.pathsep.join(map(str, dirs)),
            BUILD / "CheckLayout.dll", BUILD / (platform + ".api"), platform)
    win = (BUILD / "win.api").read_text().splitlines()
    mac = (BUILD / "mac.api").read_text().splitlines()
    normalized = [re.sub(r"^import (steam_api|sdkencryptedappticket)64 ", r"import \1 ", row)
                  for row in win]
    require(normalized == mac, "Steamworks.NET identity, public members or imports changed. Compare .build/steam/*.api")
    imports = {row.split()[2] for row in mac if row.startswith("import steam_api ")}
    require(len(imports) == 930, "Unexpected Steamworks.NET API import count")
    return mac, imports


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", type=Path, default=get_game() / DATA_NAME)
    parser.add_argument("--payload", type=Path,
                        default=ROOT / ".build/runtime/module/TargetSupport.pkg.tmp/Payload")
    args = parser.parse_args()
    data, payload = args.data.resolve(), args.payload.resolve()
    windows = data / "Managed"
    mac_refs = payload / "Variations/mono/Managed"
    require((mac_refs / "UnityEngine.CoreModule.dll").is_file(), "Missing Unity Mac Mono support module")
    BUILD.mkdir(parents=True, exist_ok=True)
    checkout()
    package = SOURCE / ASM
    win_dll = data / "Plugins/x86_64/steam_api64.dll"
    require(digest(win_dll) == digest(package / "Plugins/steam_api64.dll"),
            "The Windows Steam SDK changed. Recheck the Steamworks.NET version first.")
    bundle = package / "Plugins/steam_api.bundle/Contents"
    lib = bundle / "MacOS/libsteam_api.dylib"
    require(digest(lib) == NATIVE_SHA, "Steamworks.NET library checksum mismatch")

    contents = BUILD / "stage/Contents"
    managed = contents / "Resources/Data/Managed"
    plugin = contents / "PlugIns/steam_api.bundle"
    native = plugin / "Contents/MacOS/libsteam_api.dylib"
    managed.mkdir(parents=True, exist_ok=True)
    native.parent.mkdir(parents=True, exist_ok=True)
    wrapper = managed / (ASM + ".dll")
    check_compiler()
    refs = [windows / "mscorlib.dll", windows / "System.dll", windows / "netstandard.dll",
            mac_refs / "UnityEngine.CoreModule.dll"]
    sources = [SOURCE / name for name in output(
        "git", "-C", SOURCE, "ls-files", "--", f"{ASM}/Runtime/*.cs").splitlines()]
    # Keep upstream order and leave the pinned checkout untouched.
    sources[sources.index(package / "Runtime/Steam.cs")] = STARTUP_SOURCE
    compile_dll(wrapper, refs, sources)
    require(digest(wrapper) == MANAGED_SHA, "Unexpected Steamworks.NET source build")
    compile_dll(BUILD / "CheckLayout.dll", refs + [wrapper], [ROOT / "steam/CheckLayout.cs"])
    api, imports = validate_api(payload, windows, managed, mac_refs)

    shutil.copyfile(bundle / "Info.plist", plugin / "Contents/Info.plist")
    run("lipo", lib, "-thin", "arm64", "-output", native)
    run("codesign", "--force", "--sign", "-", "--timestamp=none", plugin)
    run("codesign", "--verify", "--strict", plugin)
    require(output("lipo", "-archs", native) == "arm64", "Expected an arm64-only Steam library")
    win_exports = set(re.findall(r"^\s*\d+\s+0x[0-9a-fA-F]+\s+(\w+)$",
                                 output("objdump", "-p", win_dll), re.M))
    mac_exports = {name.removeprefix("_") for name in output("nm", "-gjU", native).splitlines()}
    needed = imports & win_exports
    require(len(needed) == 924, "Unexpected Windows export count or objdump format")
    require(not (needed - mac_exports), f"Missing ARM64 exports: {sorted(needed - mac_exports)}")
    notices = contents / "Resources/Notices"
    notices.mkdir(exist_ok=True)
    shutil.copyfile(package / "LICENSE.md", notices / "Steamworks.NET.txt")
    report = {
        "revision": REV, "macos_library_sha256_before_thinning": NATIVE_SHA,
        "compiler_sha256": COMPILER_FILES["csc.dll"], "native_sha256": digest(native),
        "notice_sha256": digest(notices / "Steamworks.NET.txt"),
        "managed_sha256": digest(wrapper), "assembly": api[0].removeprefix("assembly "),
        "exported_types": sum(row.startswith("type ") for row in api),
        "public_member_signatures": sum(row.startswith("member ") for row in api),
        "steam_api_imports": len(imports), "matched_windows_exports": len(needed),
        "matched_arm64_exports": len(mac_exports & imports),
        "unresolved_on_both": sorted(imports - win_exports - mac_exports),
        "layout": "Unity ARM64 Mono callback ABI passed",
        "scope": "Offline metadata and packing only. No account, Steam API or network calls.",
    }
    (BUILD / "verification.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"Verified {len(needed)} Windows API exports on ARM64. Overlay ready in {contents}")


if __name__ == "__main__":
    main()
