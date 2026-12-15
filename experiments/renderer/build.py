"""Build a scene-only ARM64 graphics test without game or platform initialization."""
import argparse
import hashlib
import json
from pathlib import Path
import plistlib
import shutil
import sys
import tempfile

if not __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from experiments.renderer.mesh_fixture import register_mesh_checks
from experiments.renderer.scene import DATA, EFFECTS, ISLANDS, LAB, ROOT, extract
from assemble import APP, EXE, clone, run, require
from tools.compile_fixture import compile_library
from experiments.renderer.camera_fixture import register_camera, register_resource
from experiments.renderer.companions import Companions
from experiments.renderer.warmup_plan import for_islands
import UnityPy

HERE = Path(__file__).resolve().parent
TITLE = "FOY Island Viewer"
BUNDLE = LAB / "FOY Render Test.app"
VIEWER = LAB / (TITLE + ".app")
IDENTIFIER = "local.foy.render-test"
LIBS = EFFECTS | {"Global", "Boxophobic.Utils.Scripts", "Unity.Jobs", "Unity.Burst", "SCPostEffectsAssembly",
                  "Unity.Burst.Unsafe", "Unity.InputSystem", "Unity.Mathematics",
                  "Unity.Collections", "Unity.Collections.LowLevel.ILSupport", "netstandard",
                  "mscorlib", "Newtonsoft.Json"}
REFERENCES = ("mscorlib", "System", "System.Core", "netstandard", "UnityEngine.CoreModule",
              "UnityEngine.ScreenCaptureModule", "UnityEngine.ImageConversionModule",
              "UnityEngine.TerrainModule", "UnityEngine.PhysicsModule", "Unity.InputSystem",
              "UnityEngine.ClothModule", "UnityEngine.ParticleSystemModule",
              "UnityEngine.IMGUIModule", "UnityEngine.TextRenderingModule",
              "Unity.Postprocessing.Runtime", "UnityEngine.JSONSerializeModule",
              "Crest", "GPUInstancer", "Global", "Unity.Collections", "Unity.Mathematics")


def managed(source, data):
    dest = data / "Managed"
    dest.mkdir()
    for path in (source / "Managed").glob("*.dll"):
        if path.stem in LIBS or path.stem.startswith(("UnityEngine", "Mono.", "Microsoft.", "System")):
            clone(path, dest / path.name)
    compile_library(dest, dest / "IslandView.dll", HERE / "IslandView.cs", REFERENCES,
                    HERE / "Navigation.cs", HERE / "CameraProfile.cs", HERE / "MeshChecks.cs",
                    HERE / "WaterChecks.cs", HERE / "ViewerQuality.cs", HERE / "GeometryChecks.cs")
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


def skybox(source, externals):
    """Find a standalone cubemap sky, independent of gameplay weather scripts."""
    for file_id, external in enumerate(externals, 1):
        if not external.name.endswith(".assets"):
            continue
        assets = UnityPy.load(str(source / external.name)).file
        for obj in assets.objects.values():
            if obj.type.name != "Material":
                continue
            material = obj.read()
            textures = material.m_SavedProperties.m_TexEnvs
            if not any(k == "_Tex" and v.m_Texture.m_PathID and
                       v.m_Texture.deref().type.name == "Cubemap" for k, v in textures):
                continue
            if material.m_Shader.m_PathID:
                shader = material.m_Shader.deref()
                if shader.type.name == "Shader" and shader.read().m_ParsedForm.m_Name == "Skybox/Cubemap":
                    return dict(m_FileID=file_id, m_PathID=obj.path_id)
    raise ValueError("No accessible Skybox/Cubemap material with a Cubemap in _Tex")


def settings(source, data, plan, manifest):
    env = UnityPy.load(str(source / "globalgamemanagers"))
    register_mesh_checks(env.file, data, manifest)
    post = register_camera(env.file, source, data)
    sky = skybox(source, env.file.externals)
    register_resource(env.file, "rendererchecks/daylight", sky)
    for obj in env.objects:
        if obj.type.name == "PlayerSettings":
            tree = obj.read_typetree()
            tree.update(companyName="FOY-test", productName=TITLE, macRetinaSupport=True,
                        defaultScreenWidth=1920, defaultScreenHeight=1080)
            for ptr in (sky, post):
                if ptr not in tree["preloadedAssets"]:
                    tree["preloadedAssets"].append(ptr)
        elif obj.type.name == "BuildSettings":
            tree = obj.read_typetree()
            tree["scenes"] = [tree["scenes"][i] for i in plan.islands]
        elif obj.type.name == "AudioManager":
            tree = obj.read_typetree()
            tree.update(m_DisableAudio=True, m_Volume=0.0)
        else:
            continue
        obj.save_typetree(tree)
    plan.retarget(env.file)
    target = data / "globalgamemanagers"
    target.write_bytes(env.file.save())
    plan.verify(env.file, target)
    (data / "app.info").write_text("FOY-test\n" + TITLE)


def build(bundle, scenes, linked_test=False, *, player=APP, warmup_lab=False):
    src = player / "Contents"
    require((src / "Resources/unity default resources").is_file(), "Build the Mac app first")
    root = bundle / "Contents"
    resources = root / "Resources"
    source = src / "Resources/Data"
    plan = Companions(source, scenes)
    data = resources / "Data"
    data.mkdir(parents=True)
    for directory in ("Frameworks", "MacOS", "MonoBleedingEdge", "Resources/MainMenu.nib",
                      "Resources/Data/Resources"):
        shutil.copytree(src / directory, root / directory)
    if warmup_lab and (src / "Helpers").is_dir():
        shutil.copytree(src / "Helpers", root / "Helpers")
    for file in ("PlayerIcon.icns", "unity default resources", "Data/boot.config"):
        clone(src / "Resources" / file, resources / file)
    # Interactive releases are fully self-contained. Fast lab runs can reuse
    # immutable inputs while iterating on camera and pipeline regression tests.
    def asset(path, target):
        if linked_test:
            target.symlink_to(path.resolve())
        else:
            clone(path, target)

    for pattern in ("*.assets", "*.assets.resS", "*.assets.resource"):
        for path in source.glob(pattern):
            plan.copy(path, data, asset)
    for level, (index, scene) in enumerate(scenes.items()):
        plan.copy(scene, data, asset, dest_name=f"level{level}")
        # Streamed resources are referenced by their original serialized
        # filename even when the scene's build index changes in this fixture.
        stream = source / f"level{index}.resS"
        if stream.exists():
            asset(stream, data / stream.name)
    settings(source, data, plan, player.parent / "manifest.json")
    if warmup_lab:
        receipt = json.loads((player.parent / "manifest.json").read_bytes()).get("warmup")
        require(receipt, "Reconvert with a version that supports shader warmup")
        payload = (src / "Resources/FOYWarmup.tsv").read_bytes()
        (resources / "FOYWarmup.tsv").write_bytes(for_islands(payload, receipt, tuple(scenes)))
    managed(source, data)
    info = plistlib.loads((src / "Info.plist").read_bytes())
    if warmup_lab and "FOYShaderWarmupKey" in info:
        # A lab route can remap the masks. Keep it separate from the playable app.
        info["FOYShaderWarmupKey"] = hashlib.sha256(
            bytes.fromhex(info["FOYShaderWarmupKey"]) + (resources / "FOYWarmup.tsv").read_bytes()).hexdigest()
    else:
        info.pop("FOYShaderWarmupKey", None)
        info.pop("FOYShaderWarmupRows", None)
    info.update(CFBundleName=TITLE, CFBundleDisplayName=TITLE, CFBundleIdentifier=IDENTIFIER,
                CFBundleExecutable="IslandView", CFBundleGetInfoString=TITLE, NSHighResolutionCapable=True)
    (root / "MacOS" / EXE).rename(root / "MacOS/IslandView")
    (root / "Info.plist").write_bytes(plistlib.dumps(info))
    require(not (root / "PlugIns").exists(), "Unexpected native plugins")
    if not linked_test:
        require(not any(p.is_symlink() for p in root.rglob("*")), "Unexpected viewer symlink")
    for name in ("Assembly-CSharp", "Photon.Realtime", "PhotonClient", "com.rlabrecque.steamworks.net"):
        require(not (data / "Managed" / (name + ".dll")).exists(), "Unexpected assembly")
    run("codesign", "--force", "--timestamp=none", "-s", "-", bundle)
    run("codesign", "--verify", "--deep", bundle)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--island", nargs="+", type=int, choices=ISLANDS, help="Build the selected islands in order")
    mode.add_argument("--viewer", action="store_true", help="Build the separate island viewer in .build/renderlab")
    parser.add_argument("--linked-test", action="store_true", help="Link read-only data into the temporary lab")
    parser.add_argument("--warmup-lab", action="store_true", help="Remap the local shader plan into the isolated lab")
    parser.add_argument("--refresh", action="store_true", help="Regenerate the island fixture")
    args = parser.parse_args()
    if args.viewer and (args.linked_test or args.warmup_lab):
        parser.error("The interactive viewer must remain independent of lab settings")
    scenes = {}
    for i in (args.island or ISLANDS):
        if i in scenes:
            parser.error("Choose each island once. Use run.py --cycles to repeat the route.")
        scene = LAB / f"island-{i}/level0"
        if (args.refresh or not (scene.parent / "scene.json").exists() or not scene.exists() or
                scene.stat().st_mtime < max(f.stat().st_mtime for f in
                                           (HERE / "scene.py", HERE / "camera_fixture.py", DATA / f"level{i}"))):
            extract(i)
        scenes[i] = scene
    target = VIEWER if args.viewer else BUNDLE
    with tempfile.TemporaryDirectory(dir=LAB) as tmp:
        bundle = Path(tmp) / target.name
        build(bundle, scenes, args.linked_test, warmup_lab=args.warmup_lab)
        previous = bundle.parent / "old.app"
        if target.exists():
            old = plistlib.loads((target / "Contents/Info.plist").read_bytes())
            require(old.get("CFBundleIdentifier") == IDENTIFIER, "Unexpected existing app")
            target.rename(previous)
        try:
            bundle.rename(target)
        except OSError:
            if previous.exists():
                previous.rename(target)
            raise
    print(target)


if __name__ == "__main__":
    main()
