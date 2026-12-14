"""Build a scene-only ARM64 graphics test without game or platform initialization."""
import argparse
import json
import plistlib
import shutil
import sys
import tempfile

from scene import DATA, EFFECTS, ISLANDS, LAB, ROOT, extract

sys.path.insert(0, str(ROOT))
from assemble import APP, EXE, clone, run, require
from diagnostics.install import compile_library
import UnityPy

HERE = ROOT / "renderer"
TITLE = "FOY Render Test"
BUNDLE = LAB / (TITLE + ".app")
IDENTIFIER = "local.foy.render-test"
LIBS = EFFECTS | {"Global", "Boxophobic.Utils.Scripts", "Unity.Jobs", "Unity.Burst",
                  "Unity.Burst.Unsafe", "Unity.InputSystem", "Unity.Mathematics",
                  "Unity.Collections", "Unity.Collections.LowLevel.ILSupport", "netstandard",
                  "mscorlib", "Newtonsoft.Json"}
REFERENCES = ("mscorlib", "System", "System.Core", "netstandard", "UnityEngine.CoreModule",
              "UnityEngine.ScreenCaptureModule", "UnityEngine.ImageConversionModule",
              "UnityEngine.TerrainModule", "UnityEngine.PhysicsModule", "Unity.InputSystem",
              "Crest", "GPUInstancer", "Global", "Unity.Collections", "Unity.Mathematics")


def managed(source, data):
    dest = data / "Managed"
    dest.mkdir()
    for path in (source / "Managed").glob("*.dll"):
        if path.stem in LIBS or path.stem.startswith(("UnityEngine", "Mono.", "Microsoft.", "System")):
            clone(path, dest / path.name)
    compile_library(dest, dest / "IslandView.dll", HERE / "IslandView.cs", REFERENCES)
    catalog = json.loads((source / "ScriptingAssemblies.json").read_bytes())
    entries = [(name, tag) for name, tag in zip(catalog["names"], catalog["types"], strict=True)
               if (dest / name).is_file()] + [("IslandView.dll", 16)]
    catalog["names"], catalog["types"] = zip(*entries)
    (data / "ScriptingAssemblies.json").write_text(json.dumps(catalog))
    hooks = json.loads((source / "RuntimeInitializeOnLoads.json").read_bytes())
    start = dict(assemblyName="IslandView", nameSpace="Renderer", className="IslandView",
                 methodName="Boot", loadTypes=1, isUnityClass=False)
    hooks["root"] = [h for h in hooks["root"] if h["assemblyName"] in LIBS] + [start]
    (data / "RuntimeInitializeOnLoads.json").write_text(json.dumps(hooks))
    # Unity.Collections references an attribute in this managed library. Keep
    # it out of the startup list and ship no native store APIs in this test.
    clone(source / "Managed/GalaxyCSharp.dll", dest / "GalaxyCSharp.dll")


def settings(source, data, index):
    env = UnityPy.load(str(source / "globalgamemanagers"))
    for obj in env.objects:
        if obj.type.name == "PlayerSettings":
            tree = obj.read_typetree()
            tree.update(companyName="FOY-test", productName=TITLE)
        elif obj.type.name == "BuildSettings":
            tree = obj.read_typetree()
            tree["scenes"] = [tree["scenes"][index]]
        elif obj.type.name == "AudioManager":
            tree = obj.read_typetree()
            tree.update(m_DisableAudio=True, m_Volume=0.0)
        else:
            continue
        obj.save_typetree(tree)
    (data / "globalgamemanagers").write_bytes(env.file.save())
    (data / "app.info").write_text("FOY-test\n" + TITLE)


def build(bundle, scene, index, baseline):
    src = APP / "Contents"
    require((src / "Resources/unity default resources").is_file(), "Build the Mac app first")
    root = bundle / "Contents"
    resources = root / "Resources"
    source = src / "Resources/Data"
    data = resources / "Data"
    data.mkdir(parents=True)
    for directory in ("Frameworks", "MacOS", "MonoBleedingEdge", "Resources/MainMenu.nib",
                      "Resources/Data/Resources"):
        shutil.copytree(src / directory, root / directory)
    for file in ("PlayerIcon.icns", "unity default resources", "Data/boot.config"):
        clone(src / "Resources" / file, resources / file)
    # Link only large read-only asset files into this disposable test, including
    # the fixture. The playable application contains no such external links.
    for pattern in ("*.assets", "*.assets.resS", "*.assets.resource"):
        for path in source.glob(pattern):
            if baseline and path.name == "resources.assets":
                path = ROOT / ".build/graphics/overlay" / path.name
            (data / path.name).symlink_to(path)
    (data / "level0").symlink_to(scene)
    stream = DATA / f"level{index}.resS"
    if stream.exists():
        (data / "level0.resS").symlink_to(stream)
    settings(source, data, index)
    managed(source, data)
    info = plistlib.loads((src / "Info.plist").read_bytes())
    info.update(CFBundleName=TITLE, CFBundleDisplayName=TITLE, CFBundleIdentifier=IDENTIFIER,
                CFBundleExecutable="IslandView", CFBundleGetInfoString=TITLE)
    (root / "MacOS" / EXE).rename(root / "MacOS/IslandView")
    (root / "Info.plist").write_bytes(plistlib.dumps(info))
    require(not (root / "PlugIns").exists(), "Unexpected native plugins")
    for name in ("Assembly-CSharp", "Photon.Realtime", "PhotonClient", "com.rlabrecque.steamworks.net"):
        require(not (data / "Managed" / (name + ".dll")).exists(), "Unexpected assembly")
    run("codesign", "--force", "--timestamp=none", "-s", "-", bundle)
    run("codesign", "--verify", "--deep", bundle)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--island", type=int, choices=ISLANDS, default=6)
    parser.add_argument("--refresh", action="store_true", help="Regenerate the island fixture")
    parser.add_argument("--baseline", action="store_true", help="Use the original GPUI settings for comparison")
    args = parser.parse_args()
    scene = LAB / f"island-{args.island}/level0"
    if (args.refresh or not (scene.parent / "scene.json").exists() or not scene.exists() or
            scene.stat().st_mtime < max(f.stat().st_mtime for f in
                                       (HERE / "scene.py", DATA / f"level{args.island}"))):
        extract(args.island)
    with tempfile.TemporaryDirectory(dir=LAB) as tmp:
        bundle = LAB / tmp / BUNDLE.name
        build(bundle, scene, args.island, args.baseline)
        if BUNDLE.exists():
            old = plistlib.loads((BUNDLE / "Contents/Info.plist").read_bytes())
            require(old.get("CFBundleIdentifier") == IDENTIFIER, "Unexpected existing app")
            BUNDLE.rename(bundle.parent / "old.app")
        bundle.rename(BUNDLE)
    print(BUNDLE)


if __name__ == "__main__":
    main()
