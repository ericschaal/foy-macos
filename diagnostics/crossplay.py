"""Compare the playable Mac bundle with the supplied Windows co-op build offline."""
import argparse
from collections import Counter
from hashlib import sha256
import json
import os
from pathlib import Path
import plistlib
import re
import struct
import subprocess
import sys

import dnfile
import UnityPy

from assemble import APP, EXE
from diagnostics.artifacts import ASSEMBLY, DLL
from paths import DATA_NAME, NAME, ROOT, get_game
from runtime import digest
from steam.build import LEGACY_MANAGED_SHA, MANAGED_SHA, NATIVE_SHA, REV
from text.verify import assembly


ASSEMBLIES = ("Assembly-CSharp.dll", "Assembly-CSharp-firstpass.dll", "Photon.Realtime.dll",
              "PhotonClient.dll", "Photon.Chat.dll", "Newtonsoft.Json.dll")
STARTUP = ("ScriptingAssemblies.json", "RuntimeInitializeOnLoads.json")
UNITY_FILES = ("globalgamemanagers", "resources.assets")
PACKAGES = {"text": "Unity.TextMeshPro.dll", "input": "Unity.InputSystem.dll",
            "postprocessing": "Unity.Postprocessing.Runtime.dll"}
STEAM_WRAPPER = "com.rlabrecque.steamworks.net.dll"
STEAM_LIBRARY = "PlugIns/steam_api.bundle/Contents/MacOS/libsteam_api.dylib"
STEAM_FILES = {
    "PlugIns/steam_api.bundle/Contents/Info.plist": "aec8ccc1d50d8d5b88865c59e25f64aa6d998342d28b5dc03e1ebd029d8fd2cd",
    "Resources/Notices/Steamworks.NET.txt": "62a2721fc455344e00030d589dd8212e3b6716b586e68ce54e4c265e70b64c99",
}
# The signed Mac bundle uses the ARM64 slice of the SDK pinned by steam.build.
STEAM_ARM64 = "d4d9db2856c538ac5545d5b32a86a6c6eebf48de235c199d1325d1f229a3e540"


def _regular(path):
    return not path.is_symlink() and path.is_file() and path.stat().st_size > 0


def _stock_matches(path, record):
    """Compare with the tracked Windows release independently of the generated manifest."""
    size, expected = record
    return _regular(path) and path.stat().st_size == size and digest(path) == expected


def _steam_payload(path):
    """Hash the upstream ARM64 dylib independently of Apple's local ad-hoc signature."""
    data = bytearray(path.read_bytes())
    magic, cpu, _, kind, count, size = struct.unpack_from("<6I", data)
    if (magic, cpu, kind) != (0xFEEDFACF, 0x0100000C, 6):  # MH_MAGIC_64, ARM64, MH_DYLIB
        return None
    offset = 32
    linkedit = signature = None
    for _ in range(count):
        cmd, length = struct.unpack_from("<II", data, offset)
        if length < 8 or offset + length > 32 + size:
            return None
        if cmd == 0x19 and data[offset + 8:offset + 24].rstrip(b"\0") == b"__LINKEDIT":
            # Signing resizes the final segment. All other load commands,
            # executable bytes, symbols and offsets stay part of the digest.
            linkedit, span = struct.unpack_from("<QQ", data, offset + 40)
            if linkedit + span != len(data):
                return None
            struct.pack_into("<Q", data, offset + 32, 0)  # vmsize
            struct.pack_into("<Q", data, offset + 48, 0)  # filesize
        elif cmd == 0x1D:  # LC_CODE_SIGNATURE
            signature, span = struct.unpack_from("<II", data, offset + 8)
            if not span or signature + span != len(data):
                return None
            struct.pack_into("<I", data, offset + 12, 0)
        offset += length
    if offset != 32 + size or linkedit is None or signature is None or not offset <= linkedit <= signature:
        return None
    return sha256(data[:signature]).hexdigest()


def _wrapper_matches(windows, mac):
    """Check actual import names and callback packing without loading either assembly."""
    def metadata(path):
        tables = dnfile.dnPE(data=path.read_bytes(), clr_lazy_load=True).net.mdtables
        identity, = tables.Assembly
        imports = Counter((str(r.ImportScope.row.Name), str(r.ImportName)) for r in tables.ImplMap)
        packing = {str(r.Parent.row.TypeName): r.PackingSize for r in tables.ClassLayout}
        return assembly(identity), imports, packing

    original, win, _ = metadata(windows)
    rebuilt, native, packing = metadata(mac)
    callbacks = ("CallbackMsg_t", "UserStatsReceived_t", "UserStatsStored_t", "UserAchievementStored_t")
    expected = {(lib.removesuffix("64"), name): n for (lib, name), n in win.items()}
    if digest(mac) == MANAGED_SHA:
        expected["__Internal", "FOYSteamInitializationFailed"] = 1
    return (original == rebuilt and expected == native
            and all(packing.get(name) == 4 for name in callbacks))


def _signed(app):
    return subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--deep", app.absolute()],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def _unity(data):
    """Follow the exact resource key used by BuildInfo, including its file reference."""
    file = UnityPy.load(str(data / "globalgamemanagers")).file

    def tree(kind):
        obj, = (o for o in file.objects.values() if o.type.name == kind)
        return obj.read_typetree()

    ref, = (p for name, p in tree("ResourceManager")["m_Container"] if name == "build_name")
    index = ref["m_FileID"]
    if not 0 < index <= len(file.externals) or file.externals[index - 1].name != "resources.assets":
        raise ValueError("Invalid build name resource")
    resources = UnityPy.load(str(data / "resources.assets")).file
    asset = resources.objects[ref["m_PathID"]]
    if asset.type.name != "TextAsset":
        raise ValueError("Unexpected build name resource type")
    player = tree("PlayerSettings")
    profile = (player["companyName"], player["productName"])
    return file.unity_version, tree("BuildSettings")["scenes"], asset.read().m_Script.strip(), profile


def _matches(a, b, expected=None):
    if not _regular(a) or not _regular(b):
        return False
    size = a.stat().st_size
    if not size or size != b.stat().st_size:
        return False
    hashed = digest(a)
    return hashed == digest(b) and (expected is None or hashed == expected)


def check(root=ROOT, *, candidate=None, game=None):
    """Only return fixed check names, known filenames, counts and public build metadata."""
    root = Path(root)
    game = get_game(game) if game is not None else root / "game"
    source = game / DATA_NAME
    directory = Path(candidate) if candidate is not None else root / APP.parent.relative_to(ROOT)
    app = directory / APP.name
    contents = app / "Contents"
    data = contents / "Resources/Data"
    failed = []
    report = {"ok": False, "failures": failed}

    def require(ok, label):
        if not ok and label not in failed:
            failed.append(label)

    stage = "build-inventory.json"
    try:
        inventory = json.loads((root / stage).read_bytes())
        app_id, build = (inventory["steam"][key] for key in ("appid", "buildid"))
        photon = inventory["build_name"]
        unity = inventory["files"]["globalgamemanagers"]["unity"]
        if not (re.fullmatch(r"[0-9]{1,10}", app_id) and re.fullmatch(r"[0-9]{1,10}", build)
                and re.fullmatch(r"Coop_[0-9]{1,8}", photon)
                and re.fullmatch(r"[0-9]{4}\.[0-9]+\.[0-9]+f[0-9]+", unity)
                and isinstance(inventory["scenes"], list) and inventory["scenes"]):
            raise ValueError("Invalid build metadata")
        report["expected"] = dict(steam_app_id=app_id, steam_build=build, photon_version=photon, unity=unity)
        stage = "source_checksums"
        checksums = json.loads((root / "checksums" / f"windows-{build}.json").read_bytes())
        if checksums["steam_build"] != build:
            raise ValueError("Wrong Windows release checksums")
        prefix = DATA_NAME + "/"
        stock = {p.removeprefix(prefix): r for p, r in checksums["files"].items() if p.startswith(prefix)}

        # A copied Windows install may omit Steam's sidecar. When present, only
        # compare the two public build fields in the supplied local game folder.
        stage = "source_steam_manifest"
        acf = game / "steamapps" / f"appmanifest_{app_id}.acf"
        report["source_steam_manifest"] = acf.is_file()
        if acf.exists() or acf.is_symlink():
            if acf.is_symlink() or not acf.is_file():
                raise ValueError("Invalid source Steam metadata")
            fields = re.findall(rb'"(appid|buildid)"\s+"([0-9]+)"', acf.read_bytes())
            require(sorted(fields) == [(b"appid", app_id.encode()), (b"buildid", build.encode())], stage)
        stage = "candidate"
        if directory.is_symlink() or app.is_symlink() or not app.is_dir():
            raise ValueError("Invalid bundle layout")
        bundle_files = list(app.rglob("*"))
        if any(p.is_symlink() for p in bundle_files):
            raise ValueError("Linked bundle content")
        stage = "steam_appid.txt"
        require(_regular(directory / stage) and (directory / stage).read_bytes().strip() == app_id.encode()
                and not any(p.name.casefold() == stage for p in bundle_files), stage)

        stage = "Info.plist"
        bundle = plistlib.loads((contents / stage).read_bytes())
        executable = contents / "MacOS" / EXE
        require(bundle["CFBundleIdentifier"] == "local.foy.prototype" and bundle["CFBundleName"] == NAME
                and bundle["CFBundleExecutable"] == EXE and _regular(executable) and os.access(executable, os.X_OK)
                and bundle["CFBundleVersion"] == build and bundle["UnityBuildNumber"] == unity, stage)
        stage = "manifest.json"
        if not _regular(directory / stage):
            raise ValueError("Missing or linked build manifest")
        manifest = json.loads((directory / stage).read_bytes())
        require(manifest["diagnostic"] is False and manifest["game"] == NAME
                and manifest["bundle_identifier"] == bundle["CFBundleIdentifier"]
                and manifest["steam_build"] == build and manifest["photon_version"] == photon
                and manifest["player"] == unity and manifest["arch"] == "arm64", stage)
        stage = "bundle_signature"
        require(_signed(app), stage)
        stage = "steam_verification"
        steam = manifest["steam"]
        symbols = inventory["steam"]["symbols"]
        require(steam["revision"] == REV
                and steam["macos_library_sha256_before_thinning"] == NATIVE_SHA == symbols["mac_sha256"]
                and steam["steam_api_imports"] == symbols["wrapper_imports"]
                and steam["matched_windows_exports"] == symbols["windows_matches"]
                and steam["matched_arm64_exports"] == symbols["mac_matches"]
                and steam["matched_arm64_exports"] >= steam["matched_windows_exports"] > 0
                and symbols["missing_on_mac"] == [], stage)
        stage = "managed_inventory"
        managed = manifest["managed"]
        expected_dlls = {name.removeprefix("Managed/") for name in stock
                         if re.fullmatch(r"Managed/[^/]+\.dll", name)}
        originals = {p.name for p in (source / "Managed").glob("*.dll")}
        installed = {p for p in bundle_files if p.suffix.lower() == ".dll"}
        require(expected_dlls == originals == set(managed)
                and installed == {data / "Managed" / name for name in expected_dlls}, stage)
        for name in sorted(expected_dlls & managed.keys()):
            target = data / "Managed" / name
            entry = managed[name]
            require(_regular(target) and digest(target) == entry["sha256"]
                    and (entry["source"] != "original" or _matches(source / "Managed" / name, target)), stage)
        report["managed_assemblies"] = len(installed)
        stage = "managed_packages"
        for package, name in PACKAGES.items():
            if package == "postprocessing" and package not in manifest:
                require(managed[name]["source"] == "original", stage)
            else:
                require(managed[name]["sha256"] == manifest[package]["sha256"], stage)
        stage = STEAM_WRAPPER
        win_wrapper = source / "Managed" / stage
        mac_wrapper = data / "Managed" / stage
        require(_regular(win_wrapper) and _regular(mac_wrapper)
                and digest(win_wrapper) == inventory["managed"][stage]["sha256"]
                and digest(mac_wrapper) == steam["managed_sha256"] == managed[stage]["sha256"]
                and steam["managed_sha256"] in (MANAGED_SHA, LEGACY_MANAGED_SHA)
                and _wrapper_matches(win_wrapper, mac_wrapper), stage)
        stage = "libsteam_api.dylib"
        library = contents / STEAM_LIBRARY
        require(_regular(library) and _steam_payload(library) == STEAM_ARM64, stage)
        stage = "steam_bundle"
        require(all(_regular(contents / path) and digest(contents / path) == expected
                    for path, expected in STEAM_FILES.items()), stage)

        for stage in ASSEMBLIES:
            # The inventory pins the game and Photon assemblies. The assembler
            # records additional dependencies such as Newtonsoft.Json.
            expected = inventory["managed"].get(stage) or manifest["managed"][stage]
            require(managed[stage]["source"] == "original" and managed[stage]["sha256"] == expected["sha256"]
                    and _matches(source / "Managed" / stage, data / "Managed" / stage, expected["sha256"]), stage)
        report["matching_assemblies"] = sum(name not in failed for name in ASSEMBLIES)
        stage = DLL
        require(not any(p.name.casefold() == DLL.casefold() for p in bundle_files), stage)
        for stage in (*STARTUP, "app.info"):
            require(_matches(source / stage, data / stage)
                    and ASSEMBLY.encode().lower() not in (data / stage).read_bytes().lower(), stage)

        stage = "globalgamemanagers / resources.assets"
        require(all(_regular(data / name) and digest(data / name) == manifest["final_asset_sha256"][name]
                    for name in UNITY_FILES), stage)
        win_version, win_scenes, win_build, win_profile = _unity(source)
        mac_version, mac_scenes, mac_build, mac_profile = _unity(data)
        require(win_version == mac_version == unity, "unity_version")
        require(win_build == mac_build == photon, "photon_version")
        require(win_profile == mac_profile, "player_identity")
        require(win_scenes == mac_scenes == inventory["scenes"], "scene_order")
        levels = {f"level{i}" for i in range(len(inventory["scenes"]))}
        streams = {name for name in stock if re.fullmatch(r"level[0-9]+\.resS", name)}
        stage = "scene_files"
        for folder in (source, data):
            files = {f.name for f in folder.glob("level*") if re.fullmatch(r"level[0-9]+(?:\.resS)?", f.name)}
            if files != levels | streams:
                failed.append(stage)
                break
        for stage in sorted(levels | streams):
            require(_matches(source / stage, data / stage), stage)
        report["matching_scenes"] = len(levels.difference(failed))
        report["matching_scene_streams"] = len(streams.difference(failed))
        stage = "stock_files"
        checked = {*STARTUP, *UNITY_FILES, "app.info", "Plugins/x86_64/steam_api64.dll", *levels, *streams,
                   *(f"Managed/{name}" for name in expected_dlls)}
        require(all(_stock_matches(source / name, stock[name]) for name in checked), stage)
        report["ok"] = not failed
    except Exception:
        # Unity parser failures can include private paths or asset contents.
        require(False, stage)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, help="Directory holding the app, manifest and Steam app ID")
    parser.add_argument("--game", type=Path, help="Original Windows installation directory")
    args = parser.parse_args()
    report = check(candidate=args.candidate, game=get_game(args.game))
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
