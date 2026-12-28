"""Build an isolated Unity test app with just one startup method and no original scene objects."""
import json
from pathlib import Path
import plistlib
import shutil
import subprocess

import UnityPy


def one(items, description):
    values = list(items)
    if len(values) != 1:
        raise ValueError(f"Expected one {description}, found {len(values)}")
    return values[0]


def shell(player, work, name, identifier):
    src = player.resolve() / "Contents"
    source = src / "Resources/Data"
    info = plistlib.loads((src / "Info.plist").read_bytes())
    if info.get("CFBundleIdentifier") != "local.foy.prototype" or info.get("CFBundleExecutable") != "FountainOfYouth":
        raise ValueError("Expected the converted Fountain of Youth player")
    app = work / f"{name}.app"
    app.mkdir()
    root = app / "Contents"
    dest = root / "Resources/Data"
    dest.mkdir(parents=True)
    for folder in ("Frameworks", "MonoBleedingEdge", "Resources/MainMenu.nib", "Resources/Data/Resources"):
        shutil.copytree(src / folder, root / folder)
    (root / "MacOS").mkdir()
    shutil.copy2(src / "MacOS" / info["CFBundleExecutable"], root / "MacOS" / name)
    for key in list(info):
        if key.startswith("UnityPort"):
            info.pop(key)
    info.update(CFBundleIdentifier=identifier, CFBundleExecutable=name, CFBundleName=name,
                CFBundleDisplayName=name, CFBundleGetInfoString=name)
    (root / "Info.plist").write_bytes(plistlib.dumps(info))
    (root / "PlugIns").mkdir()
    for file in ("Resources/unity default resources", "Resources/PlayerIcon.icns",
                 "Resources/Data/boot.config"):
        shutil.copy2(src / file, root / file)
    return app, source, dest


def scene(source, dest, name, prepare_assets):
    # The lab starts with scene settings only. No original loader, objects or scripts run.
    level = UnityPy.load(str(source / "level0")).file
    level.objects = {i: o for i, o in level.objects.items() if o.type.name in
                     {"RenderSettings", "LightmapSettings", "NavMeshSettings", "LightingSettings", "Cubemap"}}
    (dest / "level0").write_bytes(level.save())
    manager = UnityPy.load(str(source / "globalgamemanagers")).file
    bindings, preload = prepare_assets(source, dest, manager)
    changes = {
        "ResourceManager": dict(m_Container=sorted(bindings.items())),
        "PlayerSettings": dict(productName=name, companyName="FOY-test", submitAnalytics=False,
                               preloadedAssets=preload, defaultIsNativeResolution=False,
                               runInBackground=True, fullscreenMode=3),
        "BuildSettings": dict(scenes=[f"Assets/{name}.unity"]),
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
    (dest / "app.info").write_text(f"FOY-test\n{name}")


def scripts(source, dest, script, namespace, refs, *additional):
    managed = dest / "Managed"
    name = script.stem
    sdk = subprocess.check_output(["dotnet", "--version"], text=True).strip()
    versions = subprocess.check_output(["dotnet", "--list-sdks"], text=True).splitlines()
    home = one((v.split("[", 1)[1][:-1] for v in versions if v.startswith(sdk + " [")), "dotnet SDK")
    subprocess.run(["dotnet", Path(home) / sdk / "Roslyn/bincore/csc.dll", "-nologo", "-noconfig",
                    "-nostdlib+", "-target:library", "-optimize+", "-deterministic+",
                    f"-out:{managed / name}.dll", *(f"-r:{managed / ref}.dll" for ref in refs),
                    script, *additional], check=True)
    metadata = json.loads((source / "ScriptingAssemblies.json").read_bytes())
    entries = [(n, t) for n, t in zip(metadata["names"], metadata["types"], strict=True)
               if (managed / n).is_file()] + [(name + ".dll", 16)]
    metadata["names"], metadata["types"] = zip(*entries)
    (dest / "ScriptingAssemblies.json").write_text(json.dumps(metadata))
    boot = dict(assemblyName=name, nameSpace=namespace, className=name, methodName="Boot",
                loadTypes=1, isUnityClass=False)
    (dest / "RuntimeInitializeOnLoads.json").write_text(json.dumps({"root": [boot]}))


def sign(app):
    subprocess.run(["codesign", "--force", "--timestamp=none", "-s", "-", app], check=True)
    subprocess.run(["codesign", "--verify", "--deep", app], check=True)
    return app
