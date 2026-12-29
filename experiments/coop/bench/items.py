"""Build a test-only physics scene from the local Unity player, with no game startup callbacks."""
import shutil
import sys

import UnityPy

import fixture

sys.path.insert(0, str(fixture.ROOT / "experiments/player"))
import standalone


def assets(source, dest, manager):
    # Keep the game's physics settings and script types, without any prefabs or preloads.
    shutil.copyfile(source / "level0.resS", dest / "level0.resS")
    for name in ("globalgamemanagers.assets", "resources.assets", "sharedassets0.assets"):
        shared = UnityPy.load(str(source / name)).file
        shared.objects = {i: o for i, o in shared.objects.items() if o.type.name in {"MonoScript", "PreloadData"}}
        for obj in shared.objects.values():
            if obj.type.name == "PreloadData":
                obj.save_typetree(dict(obj.read_typetree(), m_Assets=[]))
        (dest / name).write_bytes(shared.save())
    return {}, []


def physics_client(player, work):
    name = "ItemPhysics"
    app, source, dest = standalone.shell(player, work, name, "local.foy.item-physics")
    standalone.scene(source, dest, name, assets)
    managed = dest / "Managed"
    managed.mkdir()
    for path in (source / "Managed").glob("*.dll"):
        if path.stem not in (*fixture.LIBRARIES, "FoyCoop"):
            shutil.copyfile(path, managed / path.name)
    # Use the same hash-checked game and patch assemblies as the console fixture.
    for lib in (*fixture.LIBRARIES, "FoyCoop"):
        shutil.copyfile(work / (lib + ".dll"), managed / (lib + ".dll"))
    refs = ("mscorlib", "netstandard", "System", "System.Core", "UnityEngine.CoreModule", "UnityEngine",
            "UnityEngine.PhysicsModule", "UnityEngine.JSONSerializeModule", *fixture.LIBRARIES, "FoyCoop")
    standalone.scripts(source, dest, fixture.HERE / (name + ".cs"), "Bench", refs, fixture.HERE / "SceneTransfer.cs")
    standalone.sign(app)
    return fixture.client_command(work) + [app / "Contents/MacOS" / name, "-batchmode", "-nographics",
                                           "-silent-crashes", "-logFile", "-", "-bench", work]
