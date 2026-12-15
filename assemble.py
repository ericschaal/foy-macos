"""Build a self-contained, locally signed ARM64 macOS app from the verified overlays."""
import argparse
import gc
import io
from importlib.metadata import version
import json
from pathlib import Path
import plistlib
import secrets
import shutil
import struct
import subprocess
import sys
import tempfile

import UnityPy

from paths import NAME, DATA_NAME, STEAM_BUILD, STEAM_ID, get_game
from runtime import ROOT, PLAYER, PAYLOAD, LIBS, PATCHED, COMPILER_FILES, check_runtime, digest
from steam import build as steam_package
import source_check
from compatibility import gpui, meshes
from converter import preparation, settings as options
from input import build as input_package

BUILD = ROOT / ".build"
GAME = get_game()
DATA = GAME / DATA_NAME
GRAPHICS = BUILD / "graphics"
STEAM = BUILD / "steam"
TEXT = BUILD / "text"
TEXT_DLL = "Unity.TextMeshPro.dll"
TEMPLATE = PAYLOAD / "Source/Player/MacPlayer/MacPlayerEntryPoint"
EXE = "FountainOfYouth"
APP = ROOT / "out" / (NAME + ".app")
PROBE = BUILD / "test" / (NAME + ".app")


def run(*cmd):
    subprocess.run(cmd, check=True)


def require(value, message):
    if not value:
        raise ValueError(message)


def read_json(path):
    return json.loads(path.read_text())


def clone(source, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    if not destination.exists() and not subprocess.run(
            ["cp", "-c", source, destination], stderr=subprocess.DEVNULL).returncode:
        return
    shutil.copyfile(source, destination)


def settings(dest, diagnostic=False, *, shadow32=False, compact=False, shader_resources=()):
    """Configure the player through its serialized Unity settings."""
    src = DATA / "globalgamemanagers"
    env = UnityPy.load(str(src))
    require(env.file.unity_version == "2022.3.7f1", "Unexpected Unity version")
    changes = {}
    for obj in env.objects:
        kind = obj.type.name
        if kind not in {"BuildSettings", "GraphicsSettings", "PlayerSettings", "QualitySettings"}:
            continue
        tree = obj.read_typetree()
        require(obj.save_typetree(tree) == obj.get_raw_data(), f"Opaque data in {kind}")
        if kind == "BuildSettings":
            require(tree["m_GraphicsAPIs"] == [2], "Unexpected graphics API list")
            fields = tree
            update = {"m_GraphicsAPIs": [16]}
        elif kind == "GraphicsSettings":
            platforms = tree["m_ShaderDefinesPerShaderCompiler"]
            require(len(platforms) == 1 and platforms[0]["shaderPlatform"] == 4,
                    "Unexpected shader compiler list")
            fields, update = platforms[0], {"shaderPlatform": 14}
            if shadow32:
                require(diagnostic, "Precision experiments require the isolated diagnostic player")
                for tier in range(1, 4):
                    key = f"m_TierSettings_Tier{tier}"
                    require(tree[key]["prefer32BitShadowMaps"] is False, "Unexpected input shadow precision")
                    tree[key]["prefer32BitShadowMaps"] = True
                    changes[key] = {"prefer32BitShadowMaps": [False, True]}
        elif kind == "PlayerSettings":
            fields = tree
            # Keep the game's native-resolution and full-screen defaults. A Mac
            # window remains resizable when the player chooses windowed mode.
            update = dict(resizableWindow=True)
            if diagnostic:
                update.update(companyName="FOY Diagnostics", productName="FOY Network Test", enableFrameTimingStats=True,
                              defaultScreenWidth=1920, defaultScreenHeight=1080, fullscreenMode=3,
                              defaultIsNativeResolution=False)
        else:
            require(len(tree["m_QualitySettings"]) == 1, "Unexpected quality settings")
            fields = tree["m_QualitySettings"][0]
            # Keep the initial working set reasonable for 8 GB M1 machines.
            update = dict(streamingMipmapsMemoryBudget=1536.0, asyncUploadBufferSize=64) if compact else {}
        changes[kind] = {k: [fields[k], v] for k, v in update.items()}
        fields.update(update)
        obj.save_typetree(tree)
    require({"BuildSettings", "GraphicsSettings", "PlayerSettings", "QualitySettings"} <= changes.keys(),
            "Missing player settings")
    if shader_resources:
        from graphics import warmup
        warmup.register(env.file, shader_resources)
        changes["ResourceManager"] = {"shader_references": len(shader_resources)}
    with dest.open("xb") as f:
        f.write(env.file.save())
    check = UnityPy.load(str(dest)).file
    require(env.file.objects.keys() == check.objects.keys(), "Settings object table changed")
    for pid, obj in env.file.objects.items():
        expected = obj.data if obj.data is not None else obj.get_raw_data()
        require(check.objects[pid].get_raw_data() == expected, "Player settings readback failed")
    return changes


def icon(dest, work):
    """Package the game's embedded Windows icon into the macOS icon container."""
    import pefile
    with pefile.PE(str(GAME / (NAME + ".exe"))) as pe:
        resources = {r.id: r.directory.entries for r in pe.DIRECTORY_ENTRY_RESOURCE.entries}
        def contents(entry):
            desc = entry.directory.entries[0].data.struct
            return pe.get_data(desc.OffsetToData, desc.Size)
        images = {r.id: contents(r) for r in resources[3]}
        group = contents(resources[14][0])
        count, = struct.unpack_from("<H", group, 4)
        output = io.BytesIO()
        output.write(group[:6])
        offset = 6 + count*16
        bits = []
        for i in range(count):
            record = group[6+14*i:6+14*(i+1)]
            src = images[struct.unpack_from("<H", record, 12)[0]]
            output.write(record[:12] + struct.pack("<I", offset))
            offset += len(src)
            bits.append(src)
    ico = work / "PlayerIcon.ico"
    ico.write_bytes(output.getvalue() + b"".join(bits))
    run("sips", "-s", "format", "icns", ico, "--out", dest)
    require(dest.stat().st_size > 16, "Icon conversion failed")


def text_package():
    """Require the verified source build and the exact installed Unity package."""
    meta = read_json(TEXT / "verification.json")
    require(meta["package"] == "com.unity.textmeshpro" and meta["release"] == "3.0.6"
            and meta["original_sha256"] == digest(DATA / "Managed" / TEXT_DLL)
            and meta["sha256"] == digest(TEXT / TEXT_DLL)
            and meta["compiler_sha256"] == COMPILER_FILES["csc.dll"]
            and meta["patch_sha256"] == digest(ROOT / "text/active-quads.patch")
            and meta["helper_sha256"] == digest(ROOT / "text/ActiveQuadIndices.cs")
            and meta["license_sha256"] == digest(TEXT / "LICENSE.md")
            and meta["exact_baseline_bodies"] > 0 and meta["geometry_cases"] > 0,
            "Text package changed. Run text/build.py before assembling")
    return meta


def verified_steam():
    """Validate the closed set of artifacts from Steamworks.NET before assembly."""
    meta = read_json(STEAM / "verification.json")
    root = STEAM / "stage/Contents"
    expected = {
        f"Resources/Data/Managed/{steam_package.ASM}.dll": steam_package.MANAGED_SHA,
        "Resources/Notices/Steamworks.NET.txt": meta["notice_sha256"],
        "PlugIns/steam_api.bundle/Contents/MacOS/libsteam_api.dylib": meta["native_sha256"],
        "PlugIns/steam_api.bundle/Contents/Info.plist": "aec8ccc1d50d8d5b88865c59e25f64aa6d998342d28b5dc03e1ebd029d8fd2cd",
        "PlugIns/steam_api.bundle/Contents/_CodeSignature/CodeResources": None,
    }
    require(meta["managed_sha256"] == steam_package.MANAGED_SHA and meta["revision"] == steam_package.REV
            and meta["compiler_sha256"] == COMPILER_FILES["csc.dll"]
            and meta["macos_library_sha256_before_thinning"] == steam_package.NATIVE_SHA,
            "Run steam/build.py with the pinned source and compiler")
    files = set()
    for path in root.rglob("*"):
        require(not path.is_symlink(), "Unexpected symlink in the Steam integration")
        if path.is_dir():
            continue
        rel = path.relative_to(root).as_posix()
        require(path.is_file() and rel in expected and (not expected[rel] or digest(path) == expected[rel]),
                f"Unexpected Steam overlay component: {rel}")
        files.add(rel)
    require(files == set(expected), "Incomplete Steam integration")
    run("codesign", "--verify", "--strict", root / "PlugIns/steam_api.bundle")
    return meta


def managed(dest, postprocessing=None):
    def index(path):
        return {f.name: f for f in path.rglob("*.dll")}
    engine = index(PAYLOAD / "Variations/mono/Managed")
    win, mac = (index(LIBS / v) for v in ("unityjit-win32", "unityjit-macos"))
    wrapper = STEAM / "stage/Contents/Resources/Data/Managed"
    controller = input_package.verify_stage()
    sources = {}
    inventory = read_json(ROOT / "build-inventory.json")["managed"]
    for orig in sorted((DATA / "Managed").glob("*.dll")):
        name = orig.name
        if name in inventory:
            require(digest(orig) == inventory[name]["sha256"], f"Wrong assembly build: {name}")
        if name == TEXT_DLL:
            path, label = TEXT / TEXT_DLL, "TextMesh Pro 3.0.6 source build"
        elif name == controller.name:
            path, label = controller, "Unity Input System 1.6.3 macOS"
        elif postprocessing and name == postprocessing.name:
            path, label = postprocessing, "Unity Post Processing 3.0.1 source build"
        elif name == steam_package.ASM + ".dll":
            path, label = wrapper / name, "Steamworks.NET macOS"
        elif name in engine:
            path, label = engine[name], "Unity Mac player"
        elif name in win:
            require(digest(orig) == digest(win[name]), f"Unexpected Mono library: {name}")
            path, label = mac[name], "unityjit-macos"
        else:
            path, label = orig, "original"
        clone(path, dest / name)
        sources[name] = dict(source=label, sha256=digest(dest / name))
    for name in ("Assembly-CSharp.dll", "Photon.Realtime.dll", "PhotonClient.dll"):
        require(sources[name]["source"] == "original", f"Changed multiplayer dependency: {name}")
    return sources


def build(app, work, diagnostic, fresh_profile=False, reuse_profile=False, *, shadow32=False,
          compact=True, fixes=False):
    source = source_check.verify(GAME)
    check_runtime()
    contents = app / "Contents"
    resources = contents / "Resources"
    data = resources / "Data"
    data.mkdir(parents=True)
    (contents / "MacOS").mkdir()
    report = dict(game=NAME, steam_build=STEAM_BUILD, photon_version="Coop_1842", diagnostic=diagnostic,
                  player="2022.3.7f1", arch="arm64", graphics=read_json(GRAPHICS / "coverage.json"),
                  steam=verified_steam(), windows=source, memory="compact" if compact else "game",
                  fixes=dict(version=1, aa=fixes, controls=["aa", "prewarm", "prepare-shaders"] if fixes else []))
    report["text"] = text_package()
    report["input"] = read_json(input_package.BUILD / "verification.json")
    package = None
    if fixes:
        report["fixes"]["controls"].extend((preparation.CAPABILITY, "hang-reports"))
        if report["graphics"]["stats"].get("identical_color_shaders", 0) > 0:
            report["fixes"]["controls"].append(options.SHARED_TAA)
        from postprocessing import build as post
        package = post.verify_stage()
        report["postprocessing"] = read_json(post.BUILD / "verification.json")
    report["managed"] = managed(data / "Managed", package)
    if package:
        require(report["managed"][package.name]["sha256"] == report["postprocessing"]["sha256"],
                "The post-processing package changed during assembly")
    require(report["managed"][input_package.DLL]["sha256"] == report["input"]["sha256"],
            "The input library changed during assembly")
    require(report["managed"][TEXT_DLL]["sha256"] == report["text"]["sha256"],
            "The text library changed during assembly")
    report["toolchain"] = {name: version(name) for name in
                           ("UnityPy", "TypeTreeGeneratorAPI", "dnfile", "dncil", "pefile", "lz4")}
    print("Resolving native and managed mesh consumers", flush=True)
    graph = meshes.analyze(DATA)
    pending = graph.changes()
    report["meshes"] = graph.report()
    converted = report["meshes"]["converted"] = {}
    print(f"Mesh inventory: {len(graph.meshes):,} meshes, {report['meshes']['changed']} changes, "
          f"{report['meshes']['inline_bytes']:,} bytes inlined", flush=True)
    patched = report["graphics"]["files"]
    print("Cloning local assets and verifying converted shader files", flush=True)
    for path in sorted(DATA.rglob("*")):
        rel = path.relative_to(DATA)
        if path.is_dir() or rel.parts[0] in ("Managed", "Plugins", "globalgamemanagers") or path.name.startswith("."):
            continue
        source = path
        if diagnostic and rel.as_posix() == "app.info":
            (data / rel).write_text("FOY Diagnostics\nFOY Network Test")
            continue
        if str(rel) in patched:
            metadata = patched[str(rel)]
            source = GRAPHICS / "overlay" / rel
            require(digest(path) == metadata["original_sha256"] and digest(source) == metadata["sha256"],
                    f"Stale conversion for {rel}")
        if str(rel) == "Resources/unity default resources":
            source = PLAYER / "Resources" / path.name
            def ids(f):
                return {o.path_id: o.type.name for o in UnityPy.load(str(f)).objects}
            require(ids(path) == ids(source), "Incompatible engine resource IDs")
            # The Mac player opens this before the first scene. A copy under
            # Data/Resources alone crashes Unity in InitializeDefaultMaterial.
            clone(source, resources / path.name)
            report["default_resources"] = digest(source)
        if str(rel) in pending:
            require(rel.parts[0] != "Resources", "A built-in mesh requires a native resource review")
            converted[str(rel)] = meshes.convert(source, DATA, str(rel), data / rel, pending.pop(str(rel)))
            gc.collect()
        else:
            clone(source, data / rel)
    require(not pending, "Missing assets with planned mesh conversions")
    if fixes:
        from graphics import warmup
        print("Indexing Metal warmup variants across all scenes", flush=True)
        report["warmup"] = warmup.build(data, resources / "FOYWarmup.tsv", managers=DATA / "globalgamemanagers")
    report["settings"] = settings(data / "globalgamemanagers", diagnostic, shadow32=shadow32, compact=compact,
                                  shader_resources=report.get("warmup", {}).get("shader_resources", ()))
    report["gpu_instancer"] = gpui.patch(data)
    for rel in patched:
        require((data / rel).is_file(), f"Missing {rel}")
    changed = set(converted) | {report["gpu_instancer"]["file"], "globalgamemanagers",
                                "Resources/unity default resources"}
    report["final_asset_sha256"] = {rel: digest(data / rel) for rel in sorted(set(patched) | changed)}
    report["omitted_windows_plugins"] = sorted(p.name for p in (DATA / "Plugins").rglob("*.dll"))
    shutil.copytree(PAYLOAD / "MonoBleedingEdge", contents / "MonoBleedingEdge")
    for path in (PLAYER / "Frameworks").glob("*.dylib"):
        lib = contents / "Frameworks" / path.name
        clone(PATCHED if path.name == PATCHED.name else path, lib)
        lib.chmod(0o755)
        run("codesign", "--force", "--timestamp=none", "-s", "-", lib)
    for subdir in ["PlugIns", "Resources/Notices"]:
        shutil.copytree(STEAM / "stage/Contents" / subdir, contents / subdir)
    clone(TEXT / "LICENSE.md", resources / "Notices/TextMeshPro.md")
    clone(input_package.BUILD / "LICENSE.md", resources / "Notices/InputSystem.md")
    if package:
        clone(package.parent / "LICENSE.md", resources / "Notices/PostProcessing.md")
    shutil.copytree(TEMPLATE / "Resources/MainMenu.nib", resources / "MainMenu.nib")
    icon(resources / "PlayerIcon.icns", work)
    info = plistlib.loads((TEMPLATE / "Info.plist").read_bytes())
    identifier = "local.foy.prototype" + (".test" if diagnostic else "")
    if fresh_profile:
        identifier += "." + secrets.token_hex(6)
    if reuse_profile:
        # A rebuild for a reload test can only inherit a verified, previously
        # generated diagnostic identity. Never accept a path or a caller's ID.
        from experiments.player.lobby import check_bundle
        require(diagnostic and not fresh_profile, "Expected an existing test profile")
        _, version_tag, identifier = check_bundle(host=True)
        require(version_tag == report["photon_version"], "Incompatible diagnostic world version")
    report["bundle_identifier"] = identifier
    info.update(CFBundleExecutable=EXE, CFBundleName=NAME, CFBundleDisplayName=NAME,
                CFBundleIdentifier=identifier,
                CFBundleGetInfoString=NAME + " – local Apple silicon conversion", UnityBuildNumber=report["player"],
                CFBundleVersion=report["steam_build"], CFBundleShortVersionString="1.0",
                LSMinimumSystemVersion="11.0", LSApplicationCategoryType="public.app-category.games",
                NSAppSleepDisabled=True, NSHighResolutionCapable=True)
    if fixes:
        info.update(FOYShaderWarmupKey=preparation.build_key(report),
                    FOYShaderWarmupRows=report["warmup"]["rows"])
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    if fixes:
        # Unity's Metal job count is a startup option. This tiny native
        # entry works for Finder, Steam, the CLI and the optional launcher.
        from launcher import entry
        report["entry"] = entry.build(contents / "MacOS" / EXE, contents / "Frameworks/UnityPlayer.dylib")
    else:
        clone(PLAYER / "MacOS/UnityPlayer", contents / "MacOS" / EXE)
    (contents / "MacOS" / EXE).chmod(0o755)
    if diagnostic:
        run(sys.executable, ROOT / "experiments/player/install.py", app)
    print("Signing local app and checking resource seals", flush=True)
    run("codesign", "--force", "--timestamp=none", "-s", "-", app)
    run("codesign", "--verify", "--strict", "--deep", app)
    if fixes:
        report["entry"]["sha256"] = digest(contents / "MacOS" / EXE)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", type=Path, help="Empty private staging directory managed by the converter")
    parser.add_argument("--fixes", action="store_true", help="Include support for optional AA and shader warmup")
    parser.add_argument("--memory", choices=("compact", "game"), default="compact")
    parser.add_argument("--diagnostic", action="store_true", help="Build a separate instrumented test app")
    parser.add_argument("--shadow32", action="store_true", help="Request 32-bit shadow maps in the test player")
    profile = parser.add_mutually_exclusive_group()
    profile.add_argument("--fresh-profile", action="store_true", help="Use a new private host test save root")
    profile.add_argument("--reuse-profile", action="store_true", help="Keep the last signed private test profile")
    args = parser.parse_args()
    if args.diagnostic and not (ROOT / "experiments/player/install.py").is_file():
        parser.error("The optional test player requires a full checkout with experiments/player")
    if (args.fresh_profile or args.reuse_profile or args.shadow32) and not args.diagnostic:
        parser.error("Test profile options require --diagnostic")
    if not args.diagnostic and args.stage is None:
        # Direct assembly uses the same pre-promotion checks as the main entry point.
        cmd = [ROOT / "foy", "convert", GAME, "--memory", args.memory]
        run(*cmd)
        return
    if args.stage:
        directory = args.stage.absolute()
        require(directory.is_dir() and not directory.is_symlink() and not any(directory.iterdir())
                and not directory.resolve().is_relative_to(GAME)
                and directory.name.startswith(".foy-stage-"), "Provide an empty converter staging directory")
        app = directory / APP.name
    else:
        app = PROBE
        app.parent.mkdir(parents=True, exist_ok=True)
    if app.is_symlink():
        parser.error("Refusing to replace a linked bundle")
    steam_id = app.parent / "steam_appid.txt"
    if steam_id.is_symlink() or steam_id.exists() and steam_id.read_text().strip() != STEAM_ID:
        parser.error("Unrecognized Steam app ID in the output directory")
    with tempfile.TemporaryDirectory(dir=app.parent) as d:
        work = Path(d)
        new = work / app.name
        report = build(new, work, args.diagnostic, args.fresh_profile, args.reuse_profile,
                       shadow32=args.shadow32, compact=args.memory == "compact", fixes=args.fixes)
        manifest = app.parent / "manifest.json"
        private_manifest = work / "manifest.json"
        private_manifest.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
        if not steam_id.exists():
            with steam_id.open("x") as f:
                f.write(STEAM_ID + "\n")
        if app.exists():
            require(app == PROBE and args.diagnostic, "Refusing to overwrite an existing application")
            from converter.publish import ensure_idle
            ensure_idle(EXE)
            old_info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
            require(old_info.get("CFBundleIdentifier", "").startswith("local.foy.prototype.test"),
                    "Refusing to replace a non-diagnostic app")
            app.rename(work / "previous.app")
        try:
            new.rename(app)
            private_manifest.replace(manifest)
        except BaseException:
            if app.exists() and not new.exists():
                app.rename(new)
            if (work / "previous.app").exists():
                (work / "previous.app").rename(app)
            raise
    print(app)


if __name__ == "__main__":
    main()
