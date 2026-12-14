"""Generate a graphics-only Unity fixture from a local island scene."""
from collections import Counter
import gc
import json
from pathlib import Path
import sys

import UnityPy

ROOT = Path(__file__).resolve().parents[1]
NAME = "Survival Fountain of Youth"
DATA = ROOT / "game" / (NAME + "_Data")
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


def assembly(obj, cache):
    # The class-specific payload can be stripped. Unity still exposes a
    # typed MonoBehaviour header and a PPtr to the script's declaring assembly.
    ref = obj.parse_monobehaviour_head().m_Script
    if not ref.m_PathID:
        return None
    key = (ref.m_FileID, ref.m_PathID)
    if key not in cache:
        script = ref.deref()
        if script.type.name != "MonoScript":
            raise ValueError("Unexpected MonoBehaviour script target")
        cache[key] = script.read().m_AssemblyName.removesuffix(".dll")
    return cache[key]


def extract(index):
    if index not in ISLANDS:
        raise ValueError("Expected an island scene")
    lab = LAB / f"island-{index}"
    lab.mkdir(parents=True, exist_ok=True)
    source = DATA / f"level{index}"
    assemblies = {}
    env = UnityPy.load(str(source))
    file = env.file
    if file.unity_version != "2022.3.7f1" or file.header.version != 22:
        raise ValueError("Unsupported scene format")
    remove = set()
    effects = Counter()
    for obj in file.objects.values():
        if obj.type.name == "MonoBehaviour":
            name = assembly(obj, assemblies)
            if name in EFFECTS:
                effects[name] += 1
            else:
                remove.add(obj.path_id)
        if obj.type.name in {"Camera", "AudioSource", "AudioListener", "VideoPlayer"}:
            remove.add(obj.path_id)
    if not effects["Crest"] or not effects["GPUInstancer"]:
        raise ValueError("This is not a representative island")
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
            if assembly(obj, assemblies) not in EFFECTS:
                raise ValueError("Unexpected script retained")
    report = dict(source=source.name, effects=effects, modified_objects=changes,
                  removed_components=len(remove), objects=len(check.file.objects))
    candidate.replace(path)
    (lab / "scene.json").write_text(json.dumps(report, indent=2) + "\n")
    print(report)
    return path


if __name__ == "__main__":
    extract(int(sys.argv[1]) if len(sys.argv) > 1 else 6)
