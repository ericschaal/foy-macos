"""Assemble the graphics-only pacing lab from a local Mac conversion in a new directory."""
from pathlib import Path
import shutil
import subprocess
import sys

import UnityPy


HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "player"))
import standalone

NAME = "PacingLab"
IDENTIFIER = "local.foy.render-pacing"
PARTS = ("Floor_Mesh", "Wall_Mesh", "Wall_Door_Mesh", "Wall_Window_Mesh", "Roof_Horizontal_Mesh")


def resources(source, manager):
    """Use authored MeshRenderer material order, including cross-file references."""
    refs = {e.name: i for i, e in enumerate(manager.externals, 1)}

    def ptr(file, pid):
        return {"m_FileID": refs[file], "m_PathID": pid}

    shared = UnityPy.load(str(source / "sharedassets1.assets")).file
    post = standalone.one((o for o in shared.objects.values() if o.type.name == "MonoBehaviour" and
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


def assets(source, dest, manager):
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
    return bindings, [bindings["pacing/post"]]


def build(player, work):
    app, source, dest = standalone.shell(player, work, NAME, IDENTIFIER)
    root = app / "Contents"
    shutil.copy2(source.parents[1] / "PlugIns/UnityPortMetalFX.bundle", root / "PlugIns")
    # APFS clones keep the test disposable without duplicating multi-GB asset streams.
    for stem in ("globalgamemanagers", "resources", "sharedassets0", "sharedassets1"):
        for path in source.glob(stem + ".*"):
            if path.suffix in {".resS", ".resource"}:
                subprocess.run(["/bin/cp", "-c", path, dest / path.name], check=True)
    shutil.copyfile(source / "level0.resS", dest / "level0.resS")
    standalone.scene(source, dest, NAME, assets)
    managed = dest / "Managed"
    managed.mkdir()
    for path in (source / "Managed").glob("*.dll"):
        if (path.stem.startswith(("UnityEngine", "System", "Mono.", "Microsoft.")) or
                path.stem in {"mscorlib", "netstandard", "Unity.Postprocessing.Runtime"}):
            shutil.copyfile(path, managed / path.name)
    refs = ("mscorlib", "netstandard", "System", "System.Core", "UnityEngine.CoreModule",
            "UnityEngine.ScreenCaptureModule", "Unity.Postprocessing.Runtime")
    standalone.scripts(source, dest, HERE / "PacingLab.cs", "Renderer", refs)
    subprocess.run(["clang", "-fobjc-arc", "-bundle", "-mmacosx-version-min=14.4", "-O2",
                    "-Wall", "-Werror", "-framework", "ScreenCaptureKit", "-framework", "AppKit",
                    "-framework", "CoreMedia", "-framework", "CoreVideo",
                    "-framework", "Metal", "-framework", "QuartzCore", HERE / "Window.m", HERE / "Presentation.m",
                    "-o", root / "PlugIns/PacingWindow.bundle"], check=True)
    return standalone.sign(app)
