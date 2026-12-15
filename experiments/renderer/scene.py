"""Generate a graphics-only Unity fixture from a local island scene."""
from collections import Counter
import gc
import json
from pathlib import Path
import sys

import UnityPy

ROOT = Path(__file__).resolve().parents[2]
if not __package__:
    sys.path.insert(0, str(ROOT))
from compatibility.managed import generator_for, managed_node
from experiments.renderer.camera_fixture import POST, script_type
from paths import DATA_NAME, NAME, get_game

DATA = get_game() / DATA_NAME
LAB = ROOT / ".build/renderlab"
EFFECTS = {"GPUInstancer", "Crest", "Boxophobic.TheVegetationEngine.Runtime",
           "Unity.Postprocessing.Runtime", "MegaSplatAssembly"}
ISLANDS = (6, 8, 10, 12, 14)


def filter_components(obj, remove):
    """Keep local scene components and their original order, including the Transform."""
    game_object = obj.read()
    kept = []
    for pair in game_object.m_Component:
        ref = pair.component
        if ref.m_FileID:
            raise ValueError("Unexpected external component")
        if ref.m_PathID not in remove:
            kept.append(pair)
    if not kept or kept[0].component.deref().type.name not in {"Transform", "RectTransform"}:
        raise ValueError("A GameObject must retain its Transform")
    if len(kept) == len(game_object.m_Component):
        return False
    game_object.m_Component = kept
    obj.save_typetree(game_object)
    return True


def neutralize_controlled_volumes(file, removed, scripts, generator):
    """Keep global effects driven by removed gameplay scripts at their idle weight.

    The world boundary controller starts its global overlay at zero, even
    though the asset is saved at full strength. Only follow direct typed
    references. Local trigger volumes and standalone grading stay unchanged.
    """
    schemas = {}
    targets = set()
    for pid in removed:
        obj = file.objects[pid]
        if obj.type.name != "MonoBehaviour":
            continue
        assembly, name = script_type(obj, scripts)
        if not assembly:
            continue
        key = assembly, name
        if key not in schemas:
            node = managed_node(obj, generator, assembly, name)
            fields = [child.m_Name for child in node.m_Children
                      if child.m_Type in ("PPtr<$PostProcessVolume>", "PPtr<PostProcessVolume>")]
            schemas[key] = node, fields
        node, fields = schemas[key]
        if not fields:
            continue
        controller = obj.read_typetree(node)
        for field in fields:
            ptr = controller[field]
            if not ptr["m_FileID"] and ptr["m_PathID"]:
                targets.add(ptr["m_PathID"])
    changed = set()
    for pid in targets - removed:
        obj = file.objects[pid]
        assembly, name = script_type(obj, scripts)
        if name != POST + "PostProcessVolume":
            raise ValueError(f"Unexpected volume script {name}")
        node = managed_node(obj, generator, assembly, name)
        volume = obj.read_typetree(node)
        if volume["isGlobal"] and volume["weight"]:
            volume["weight"] = 0.0
            obj.save_typetree(volume, node)
            changed.add(pid)
    return changed


def extract(index):
    if index not in ISLANDS:
        raise ValueError("Expected an island scene")
    lab = LAB / f"island-{index}"
    lab.mkdir(parents=True, exist_ok=True)
    source = DATA / f"level{index}"
    scripts = {}
    env = UnityPy.load(str(source))
    file = env.file
    if file.unity_version != "2022.3.7f1" or file.header.version != 22:
        raise ValueError("Unsupported scene format")
    remove = set()
    effects = Counter()
    for obj in file.objects.values():
        if obj.type.name == "MonoBehaviour":
            name, _ = script_type(obj, scripts)
            if name in EFFECTS:
                effects[name] += 1
            else:
                remove.add(obj.path_id)
        if obj.type.name in {"Camera", "AudioSource", "AudioListener", "VideoPlayer"}:
            remove.add(obj.path_id)
    if not effects["Crest"] or not effects["GPUInstancer"]:
        raise ValueError("This is not a representative island")
    volumes = neutralize_controlled_volumes(file, remove, scripts, generator_for(DATA, file.unity_version))
    changes = 0
    for pid in remove:
        del file.objects[pid]
    for obj in file.objects.values():
        if obj.type.name == "GameObject" and filter_components(obj, remove):
            changes += 1
    print(f"Writing level{index} rendering fixture with {len(file.objects)} objects", flush=True)
    path = lab / "level0"
    candidate = lab / "level0.pending"
    candidate.write_bytes(file.save())
    del file, env, obj
    gc.collect()
    check = UnityPy.load(str(candidate))
    for obj in check.file.objects.values():
        if obj.type.name == "MonoBehaviour":
            if script_type(obj, scripts)[0] not in EFFECTS:
                raise ValueError("Unexpected script retained")
    report = dict(source=source.name, effects=effects, modified_objects=changes,
                  removed_components=len(remove), neutralized_volumes=len(volumes),
                  objects=len(check.file.objects))
    candidate.replace(path)
    (lab / "scene.json").write_text(json.dumps(report, indent=2) + "\n")
    print(report)
    return path


if __name__ == "__main__":
    extract(int(sys.argv[1]) if len(sys.argv) > 1 else 6)
