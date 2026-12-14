"""Generate a graphics-only Unity fixture from a local island scene."""
from collections import Counter
import gc
import json
from pathlib import Path
import struct
import sys

import UnityPy

ROOT = Path(__file__).resolve().parents[1]
NAME = "Survival Fountain of Youth"
DATA = ROOT / "game" / (NAME + "_Data")
LAB = ROOT / ".build/renderlab"
EFFECTS = {"GPUInstancer", "Crest", "Boxophobic.TheVegetationEngine.Runtime",
           "Unity.Postprocessing.Runtime", "MegaSplatAssembly"}
ISLANDS = (6, 8, 10, 12, 14)


def filter_components(raw, remove):
    """Unity 2022 Player GameObject starts with a vector of local component pointers."""
    count, = struct.unpack_from("<I", raw)
    if not 1 <= count <= (len(raw) - 4) // 12:
        raise ValueError("Unexpected GameObject layout")
    head = 4 + 12 * count
    kept = []
    for offset in range(4, head, 12):
        file_id, pid = struct.unpack_from("<iq", raw, offset)
        if file_id != 0:
            raise ValueError("Unexpected external component")
        if pid not in remove:
            kept.append(raw[offset:offset+12])
    if not kept:
        raise ValueError("A GameObject must retain its Transform")
    if len(kept) != count:
        return struct.pack("<I", len(kept)) + b"".join(kept) + raw[head:]


def scripts():
    assets = UnityPy.load(str(DATA / "globalgamemanagers.assets"))
    return {o.path_id: o.read_typetree()["m_AssemblyName"].removesuffix(".dll")
            for o in assets.objects if o.type.name == "MonoScript"}


def extract(index):
    if index not in ISLANDS:
        raise ValueError("Expected an island scene")
    lab = LAB / f"island-{index}"
    lab.mkdir(parents=True, exist_ok=True)
    source = DATA / f"level{index}"
    assemblies = scripts()
    env = UnityPy.load(str(source))
    file = env.file
    if (file.unity_version != "2022.3.7f1" or file.header.version != 22 or
            file.externals[0].name != "globalgamemanagers.assets"):
        raise ValueError("Unsupported scene format")
    remove = set()
    effects = Counter()
    for obj in file.objects.values():
        if obj.type.name == "MonoBehaviour":
            fid, script = struct.unpack_from("<iq", obj.get_raw_data(), 16)
            if fid == 1 and assemblies[script] in EFFECTS:
                effects[assemblies[script]] += 1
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
        if obj.type.name == "GameObject":
            changed = filter_components(obj.get_raw_data(), remove)
            if changed:
                obj.set_raw_data(changed)
                changes += 1
    print(f"Writing level{index} rendering fixture with {len(file.objects)} objects", flush=True)
    path = lab / "level0"
    path.write_bytes(file.save())
    del file, env, obj
    gc.collect()
    check = UnityPy.load(str(path))
    for obj in check.objects:
        if obj.type.name == "MonoBehaviour":
            fid, script = struct.unpack_from("<iq", obj.get_raw_data(), 16)
            if fid != 1 or assemblies[script] not in EFFECTS:
                raise ValueError("Unexpected script retained")
    report = dict(source=source.name, effects=effects, modified_objects=changes,
                  removed_components=len(remove), objects=len(check.file.objects))
    (lab / "scene.json").write_text(json.dumps(report, indent=2) + "\n")
    print(report)
    return path


if __name__ == "__main__":
    extract(int(sys.argv[1]) if len(sys.argv) > 1 else 6)
