"""Assemble the graphics-only pacing lab from a local Mac conversion in a new directory."""
import json
from pathlib import Path
import plistlib
import shutil
import subprocess

import UnityPy


HERE = Path(__file__).resolve().parent
NAME = "PacingLab"
IDENTIFIER = "local.foy.render-pacing"
PARTS = ("Floor_Mesh", "Wall_Mesh", "Wall_Door_Mesh", "Wall_Window_Mesh", "Roof_Horizontal_Mesh")


def one(items, description):
    values = list(items)
    if len(values) != 1:
        raise ValueError(f"Expected one {description}, found {len(values)}")
    return values[0]


def resources(source, manager):
    """Use authored MeshRenderer material order, including cross-file references."""
    refs = {e.name: i for i, e in enumerate(manager.externals, 1)}

    def ptr(file, pid):
        return {"m_FileID": refs[file], "m_PathID": pid}

    shared = UnityPy.load(str(source / "sharedassets1.assets")).file
    post = one((o for o in shared.objects.values() if o.type.name == "MonoBehaviour" and
                o.parse_monobehaviour_head().m_Name == "PostProcessResources"), "post-processing resource")
    result = {"pacing/post": ptr(shared.name, post.path_id)}
    assets = UnityPy.load(str(source / "resources.assets")).file
    meshes = {o.path_id: o.peek_name() for o in assets.objects.values()
              if o.type.name == "Mesh" and o.peek_name() in PARTS}
    if sorted(meshes.values()) != sorted(PARTS):
        raise ValueError("Missing or ambiguous construction meshes")
    owners = {}
    for obj in assets.objects.values():
        if obj.type.name == "MeshFilter":
            component = obj.read()
            if not component.m_Mesh.m_FileID and component.m_Mesh.m_PathID in meshes:
                owners[component.m_GameObject.m_PathID] = component.m_Mesh.m_PathID
    for obj in assets.objects.values():
        if obj.type.name != "MeshRenderer":
            continue
        renderer = obj.read()
        pid = owners.get(renderer.m_GameObject.m_PathID)
        if pid is None or not renderer.m_Enabled:
            continue
        key = "pacing/" + meshes[pid].removesuffix("_Mesh").lower()
        materials = renderer.m_Materials
        if key in result or len(materials) != len(assets.objects[pid].read().m_SubMeshes):
            continue
        result[key] = ptr(assets.name, pid)
        for i, mat in enumerate(materials):
            file = assets.externals[mat.m_FileID - 1].name if mat.m_FileID else assets.name
            if not mat.m_PathID or mat.deref().type.name != "Material":
                raise ValueError(f"Invalid material on {key}")
            result[f"{key}/{i}"] = ptr(file, mat.m_PathID)
    if sum(k.count("/") == 1 for k in result) != len(PARTS) + 1:
        raise ValueError("Missing construction material bindings")
    return result


def scene(source, dest):
    # The lab starts with scene settings only. No original loader, objects or scripts run.
    level = UnityPy.load(str(source / "level0")).file
    level.objects = {i: o for i, o in level.objects.items() if o.type.name in
                     {"RenderSettings", "LightmapSettings", "NavMeshSettings", "LightingSettings", "Cubemap"}}
    (dest / "level0").write_bytes(level.save())
    manager = UnityPy.load(str(source / "globalgamemanagers")).file
    bindings = resources(source, manager)
    # Unity preloads serialized prefabs even when the scene no longer uses them.
    graphics = {"PreloadData", "MonoScript", "Shader", "ComputeShader", "Mesh", "Material",
                "Texture2D", "Texture3D", "Texture2DArray", "Cubemap", "Sprite"}
    for name in ("globalgamemanagers.assets", "resources.assets", "sharedassets0.assets", "sharedassets1.assets"):
        shared = UnityPy.load(str(source / name)).file
        post = bindings["pacing/post"]["m_PathID"] if name == "sharedassets1.assets" else None
        shared.objects = {i: o for i, o in shared.objects.items() if o.type.name in graphics or i == post}
        for obj in shared.objects.values():
            if obj.type.name == "PreloadData" and name.startswith("sharedassets"):
                obj.save_typetree(dict(obj.read_typetree(), m_Assets=[]))
        (dest / name).write_bytes(shared.save())
    changes = {
        "ResourceManager": dict(m_Container=sorted(bindings.items())),
        "PlayerSettings": dict(productName=NAME, companyName="FOY-test", submitAnalytics=False,
                               preloadedAssets=[bindings["pacing/post"]], defaultIsNativeResolution=False,
                               runInBackground=True, fullscreenMode=3),
        "BuildSettings": dict(scenes=["Assets/PacingLab.unity"]),
        "AudioManager": dict(m_DisableAudio=True, m_Volume=0.0),
    }
    for kind, fields in changes.items():
        obj = one((o for o in manager.objects.values() if o.type.name == kind), kind)
        tree = obj.read_typetree()
        if fields.keys() - tree.keys():
            raise ValueError(f"Unknown {kind} settings: {fields.keys() - tree.keys()}")
        tree.update(fields)
        if kind == "ResourceManager":
            def key(ref):
                return ref["m_FileID"], ref["m_PathID"]

            links = {key(ref["m_Object"]): ref for ref in tree["m_DependentAssets"]}
            used = set(map(key, bindings.values()))
            pending = list(used)
            while pending:
                node = links.get(pending.pop())
                if node:
                    more = set(map(key, node["m_Dependencies"])) - used
                    pending.extend(more)
                    used.update(more)
            tree["m_DependentAssets"] = [ref for k, ref in links.items() if k in used]
        obj.save_typetree(tree)
    (dest / "globalgamemanagers").write_bytes(manager.save())
    (dest / "app.info").write_text(f"FOY-test\n{NAME}")


def scripts(source, dest):
    managed = dest / "Managed"
    managed.mkdir()
    for path in (source / "Managed").glob("*.dll"):
        if (path.stem.startswith(("UnityEngine", "System", "Mono.", "Microsoft.")) or
                path.stem in {"mscorlib", "netstandard", "Unity.Postprocessing.Runtime"}):
            shutil.copyfile(path, managed / path.name)
    sdk = subprocess.check_output(["dotnet", "--version"], text=True).strip()
    versions = subprocess.check_output(["dotnet", "--list-sdks"], text=True).splitlines()
    home = one((v.split("[", 1)[1][:-1] for v in versions if v.startswith(sdk + " [")), "dotnet SDK")
    refs = ("mscorlib", "netstandard", "System", "System.Core", "UnityEngine.CoreModule",
            "UnityEngine.ScreenCaptureModule", "Unity.Postprocessing.Runtime")
    subprocess.run(["dotnet", Path(home) / sdk / "Roslyn/bincore/csc.dll", "-nologo", "-noconfig",
                    "-nostdlib+", "-target:library", "-optimize+", "-deterministic+",
                    f"-out:{managed / NAME}.dll", *(f"-r:{managed / name}.dll" for name in refs),
                    HERE / "PacingLab.cs"], check=True)
    metadata = json.loads((source / "ScriptingAssemblies.json").read_bytes())
    entries = [(n, t) for n, t in zip(metadata["names"], metadata["types"], strict=True)
               if (managed / n).is_file()] + [(NAME + ".dll", 16)]
    metadata["names"], metadata["types"] = zip(*entries)
    (dest / "ScriptingAssemblies.json").write_text(json.dumps(metadata))
    boot = dict(assemblyName=NAME, nameSpace="Renderer", className=NAME, methodName="Boot",
                loadTypes=1, isUnityClass=False)
    (dest / "RuntimeInitializeOnLoads.json").write_text(json.dumps({"root": [boot]}))


def build(player, work):
    src = player.resolve() / "Contents"
    source = src / "Resources/Data"
    info = plistlib.loads((src / "Info.plist").read_bytes())
    if info.get("CFBundleIdentifier") != "local.foy.prototype" or info.get("CFBundleExecutable") != "FountainOfYouth":
        raise ValueError("Expected the converted Fountain of Youth player")
    app = work / f"{NAME}.app"
    app.mkdir()
    root = app / "Contents"
    dest = root / "Resources/Data"
    dest.mkdir(parents=True)
    for folder in ("Frameworks", "MonoBleedingEdge", "Resources/MainMenu.nib", "Resources/Data/Resources"):
        shutil.copytree(src / folder, root / folder)
    (root / "MacOS").mkdir()
    shutil.copy2(src / "MacOS" / info["CFBundleExecutable"], root / "MacOS" / NAME)
    for key in list(info):
        if key.startswith("UnityPort"):
            info.pop(key)
    info.update(CFBundleIdentifier=IDENTIFIER, CFBundleExecutable=NAME, CFBundleName=NAME,
                CFBundleDisplayName=NAME, CFBundleGetInfoString=NAME)
    (root / "Info.plist").write_bytes(plistlib.dumps(info))
    (root / "PlugIns").mkdir()
    for file in ("Resources/unity default resources", "Resources/PlayerIcon.icns",
                 "Resources/Data/boot.config", "PlugIns/UnityPortMetalFX.bundle"):
        shutil.copy2(src / file, root / file)
    # APFS clones keep the test disposable without duplicating multi-GB asset streams.
    for stem in ("globalgamemanagers", "resources", "sharedassets0", "sharedassets1"):
        for path in source.glob(stem + ".*"):
            if path.suffix in {".resS", ".resource"}:
                subprocess.run(["/bin/cp", "-c", path, dest / path.name], check=True)
    shutil.copyfile(source / "level0.resS", dest / "level0.resS")
    scene(source, dest)
    scripts(source, dest)
    subprocess.run(["clang", "-fobjc-arc", "-bundle", "-mmacosx-version-min=14.4", "-O2",
                    "-Wall", "-Werror", "-framework", "ScreenCaptureKit", "-framework", "AppKit",
                    "-framework", "CoreMedia", "-framework", "CoreVideo",
                    "-framework", "Metal", "-framework", "QuartzCore", HERE / "Window.m", HERE / "Presentation.m",
                    "-o", root / "PlugIns/PacingWindow.bundle"], check=True)
    subprocess.run(["codesign", "--force", "--timestamp=none", "-s", "-", app], check=True)
    subprocess.run(["codesign", "--verify", "--deep", app], check=True)
    return app
