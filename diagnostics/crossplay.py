"""Compare the playable Mac bundle with the supplied Windows co-op build offline."""
import json
import plistlib
import re
import sys

import UnityPy

from assemble import APP, DATA, EXE, NAME
from diagnostics.install import ASSEMBLY, DLL
from runtime import ROOT, digest


ASSEMBLIES = ("Assembly-CSharp.dll", "Assembly-CSharp-firstpass.dll", "Photon.Realtime.dll",
              "PhotonClient.dll", "Photon.Chat.dll", "Newtonsoft.Json.dll")
STARTUP = ("ScriptingAssemblies.json", "RuntimeInitializeOnLoads.json")
STEAM_WRAPPER = "com.rlabrecque.steamworks.net.dll"
STEAM_LIBRARY = "PlugIns/steam_api.bundle/Contents/MacOS/libsteam_api.dylib"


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
    return file.unity_version, tree("BuildSettings")["scenes"], asset.read().m_Script.strip()


def _matches(a, b, expected=None):
    if not a.is_file() or not b.is_file() or a.is_symlink() or b.is_symlink():
        return False
    size = a.stat().st_size
    if not size or size != b.stat().st_size:
        return False
    hashed = digest(a)
    return hashed == digest(b) and (expected is None or hashed == expected)


def check(root=ROOT):
    """Only return fixed check names, known filenames, counts and public build metadata."""
    source = root / DATA.relative_to(ROOT)
    app = root / APP.relative_to(ROOT)
    contents = app / "Contents"
    data = contents / "Resources/Data"
    failed = []
    report = {"ok": False, "failures": failed}

    def require(ok, label):
        if not ok:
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

        # A copied Windows install may omit Steam's sidecar. When present, only
        # compare the two public build fields in the supplied local game folder.
        stage = "source_steam_manifest"
        acf = root / "game/steamapps" / f"appmanifest_{app_id}.acf"
        report["source_steam_manifest"] = acf.is_file()
        if acf.exists() or acf.is_symlink():
            if acf.is_symlink() or not acf.is_file():
                raise ValueError("Invalid source Steam metadata")
            fields = re.findall(rb'"(appid|buildid)"\s+"([0-9]+)"', acf.read_bytes())
            require(sorted(fields) == [(b"appid", app_id.encode()), (b"buildid", build.encode())], stage)
        stage = "steam_appid.txt"
        require((app.parent / stage).read_bytes().strip() == app_id.encode(), stage)

        stage = "Info.plist"
        bundle = plistlib.loads((contents / stage).read_bytes())
        require(bundle["CFBundleIdentifier"] == "local.foy.prototype" and bundle["CFBundleName"] == NAME
                and bundle["CFBundleExecutable"] == EXE and (contents / "MacOS" / EXE).is_file()
                and bundle["CFBundleVersion"] == build and bundle["UnityBuildNumber"] == unity, stage)
        stage = "manifest.json"
        manifest = json.loads((app.parent / stage).read_bytes())
        require(manifest["diagnostic"] is False and manifest["game"] == NAME
                and manifest["bundle_identifier"] == bundle["CFBundleIdentifier"]
                and manifest["steam_build"] == build and manifest["photon_version"] == photon
                and manifest["player"] == unity and manifest["arch"] == "arm64", stage)
        stage = STEAM_WRAPPER
        require(digest(data / "Managed" / stage) == manifest["steam"]["managed_sha256"], stage)
        stage = "libsteam_api.dylib"
        library = contents / STEAM_LIBRARY
        require(library.is_file() and not library.is_symlink() and library.stat().st_size > 0, stage)

        for stage in ASSEMBLIES:
            # The inventory pins the game and Photon assemblies. The assembler
            # records additional dependencies such as Newtonsoft.Json.
            expected = inventory["managed"].get(stage) or manifest["managed"][stage]
            require(_matches(source / "Managed" / stage, data / "Managed" / stage, expected["sha256"]), stage)
        report["matching_assemblies"] = sum(name not in failed for name in ASSEMBLIES)
        stage = DLL
        require(not any(p.name.casefold() == DLL.casefold() for p in contents.rglob("*")), stage)
        for stage in (*STARTUP, "app.info"):
            require(_matches(source / stage, data / stage)
                    and ASSEMBLY.encode().lower() not in (data / stage).read_bytes().lower(), stage)

        stage = "globalgamemanagers / resources.assets"
        win_version, win_scenes, win_build = _unity(source)
        mac_version, mac_scenes, mac_build = _unity(data)
        require(win_version == mac_version == unity, "unity_version")
        require(win_build == mac_build == photon, "photon_version")
        require(win_scenes == mac_scenes == inventory["scenes"], "scene_order")
        levels = {f"level{i}" for i in range(len(inventory["scenes"]))}
        streams = {name + ".resS" for name in levels if (source / (name + ".resS")).is_file()}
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
        report["ok"] = not failed
    except Exception:
        # Unity parser failures can include private paths or asset contents.
        failed.append(stage)
    return report


def main():
    report = check()
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
