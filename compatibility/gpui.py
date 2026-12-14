"""Align GPU Instancer's managed dispatch divisors with its compiled compute kernels."""
from collections import Counter
from copy import deepcopy
from dataclasses import dataclass
from hashlib import file_digest
from itertools import pairwise
from pathlib import Path
import struct
import tempfile

import dnfile
from dncil.cil.body.reader import read_method_body_from_bytes
import UnityPy

if __package__:
    from .managed import generator_for, managed_node
else:
    from managed import generator_for, managed_node


ROOT = Path(__file__).resolve().parents[1]
D3D11, METAL = 2, 16  # Unity GraphicsDeviceType


def require(ok, message):
    if not ok:
        raise ValueError(f"GPU Instancer: {message}")


@dataclass(frozen=True)
class Contract:
    settings_path: str
    compute_paths: frozenset[str]
    metal_preset: dict
    divisors: dict[int, tuple[int, int]]


def contract(assembly):
    """Read the plug-in's resource paths, Metal preset and dispatch table without executing it."""
    pe = dnfile.dnPE(str(assembly))
    try:
        table = pe.net.mdtables
        types = {str(t.TypeName): t for t in table.TypeDef if str(t.TypeNamespace) == "GPUInstancer"}

        def instructions(cls, name):
            method, = (m.row for m in types[cls].MethodList if str(m.row.Name) == name)
            return read_method_body_from_bytes(pe.get_data(method.Rva)).instructions

        def field(store):
            return str(table.Field.rows[store.operand.rid - 1].Name)

        constants = {field(store): pe.net.user_strings.get(load.operand.rid).value
                     for load, store in pairwise(instructions("GPUInstancerConstants", ".cctor"))
                     if load.opcode.name == "ldstr" and store.opcode.name == "stsfld"}
        resource = constants["SETTINGS_PATH"] + constants["GPUI_SETTINGS_DEFAULT_NAME"]
        # These fields in the managed API declare the paths passed to Resources.Load.
        paths = frozenset(value.casefold() for key, value in constants.items()
                          if "RESOURCE_PATH" in key or ("COMPUTE" in key and "PATH" in key))
        require(paths, "no compute resource declarations")

        enum = {f.row for f in types["GPUIPlatform"].FieldList}
        metal, = (int.from_bytes(c.Value.value, "little") for c in table.Constant
                  if c.Parent.row in enum and str(c.Parent.row.Name) == "Metal")
        # Manager.Awake recreates the presets even when the asset contains a list.
        presets = []
        for load, store in pairwise(instructions("GPUInstancerSettings", "SetDefultBindings")):
            if store.opcode.name != "stfld" or not load.is_ldc():
                continue
            key = field(store)
            if key == "platform":
                presets.append({})
            if key in ("platform", "matrixHandlingType", "computeThreadCount"):
                presets[-1][key] = load.get_ldc()
        preset, = (p for p in presets if p["platform"] == metal)

        # Each switch case assigns both dispatch divisors for one enum value.
        code = instructions("GPUInstancerUtility", "SetPlatformDependentVariables")
        targets, = (op.operand for op in code if op.opcode.name == "switch")
        offsets = {op.offset: i for i, op in enumerate(code)}
        divisors = {}
        for choice, target in enumerate(targets):
            values = {}
            for load, store in pairwise(code[offsets[target]:]):
                if store.opcode.name == "ret":
                    break
                if store.opcode.name == "stsfld" and load.is_ldc():
                    value = load.get_ldc()
                    require(value == int(value) and value > 0, "invalid dispatch divisor")
                    values[field(store)] = int(value)
            divisors[choice] = (values["COMPUTE_SHADER_THREAD_COUNT"], values["COMPUTE_SHADER_THREAD_COUNT_2D"])
        return Contract(resource.casefold(), paths, preset, divisors)
    finally:
        pe.close()


def resource_objects(data, keys):
    """Resolve the actual ResourceManager PPtrs, including their external file indices."""
    catalog = UnityPy.load(str(data / "globalgamemanagers")).file
    loaded = {"globalgamemanagers": catalog}
    found = {}
    for manager in catalog.objects.values():
        if manager.type.name != "ResourceManager":
            continue
        for path, ref in manager.read_typetree()["m_Container"]:
            key = path.casefold()
            if key not in keys:
                continue
            require(key not in found, f"ambiguous resource path {path}")
            index = ref["m_FileID"]
            require(0 <= index <= len(catalog.externals), f"invalid file reference for {path}")
            name = catalog.externals[index-1].name if index else "globalgamemanagers"
            require(Path(name).name == name, f"invalid resource file {name}")
            if name not in loaded:
                loaded[name] = UnityPy.load(str(data / name)).file
            obj = loaded[name].objects.get(ref["m_PathID"])
            require(obj is not None, f"missing object for {path}")
            found[key] = (name, obj)
    require(keys == found.keys(), f"missing resources {sorted(keys - found.keys())}")
    return found


def group_sizes(tree, native):
    """Check all declared variants, including the dimensions packed into the Metal header."""
    variants = tree["variants"]
    sources = [v for v in variants if v["targetRenderer"] == D3D11]
    targets = [v for v in variants if v["targetRenderer"] == METAL] if native else sources
    require(sources and len(sources) == len(targets), "missing shader variants")
    for source, target in zip(sources, targets, strict=True):
        for a, b in zip(source["kernels"], target["kernels"], strict=True):
            require(a["name"] == b["name"], "mismatched kernel order")
            for dx, compiled in zip(a["uniqueVariants"], b["uniqueVariants"], strict=True):
                dims = tuple(dx["threadGroupSize"])
                require(len(dims) == 3 and min(dims) > 0 and dims == tuple(compiled["threadGroupSize"]),
                        "mismatched thread group sizes")
                if native:
                    payload = bytes(compiled["code"])
                    require(len(payload) > 20 and struct.unpack_from("<3I3H", payload) ==
                            (0xDEADCAFE, 1, 20, *dims), "mismatched Metal thread group header")
                yield dims


def compatible(shape, divisors):
    """Single operations need no divisor. Linear, XY and XZ dispatches share a preset."""
    x, y, z = shape
    threads, side = divisors
    return (x, y, z) in ((1, 1, 1), (threads, 1, 1), (side, side, 1), (side, 1, side))


def plan(settings, api, groups):
    """Leave a compatible setting intact and reject ambiguous or inconsistent shader layouts."""
    shapes = sorted(set(groups))
    require(shapes, "no compute kernels")
    custom = settings["hasCustomRenderingSettings"]
    effective = settings["customRenderingSettings"] if custom else api.metal_preset
    current = effective["computeThreadCount"]
    require(current in api.divisors, "unknown compute preset")
    choices = [choice for choice, pair in api.divisors.items()
               if all(compatible(shape, pair) for shape in shapes)]
    result = deepcopy(settings)
    if current not in choices:
        require(len(choices) == 1, f"cannot infer one dispatch preset for {shapes}")
        override = result["customRenderingSettings"]
        if not custom:
            override.update(api.metal_preset)
        override["computeThreadCount"] = choices[0]
        result["hasCustomRenderingSettings"] = True
    return result


def _inspect(data, native):
    api = contract(data / "Managed/GPUInstancer.dll")
    objects = resource_objects(data, api.compute_paths | {api.settings_path})
    name, obj = objects.pop(api.settings_path)
    require(obj.type.name == "MonoBehaviour", "settings resource is not a MonoBehaviour")
    header = obj.parse_monobehaviour_head()
    script = header.m_Script.deref_parse_as_object()
    fullname = f"{script.m_Namespace}.{script.m_ClassName}"
    require(fullname == "GPUInstancer.GPUInstancerSettings", f"unexpected settings type {fullname}")
    generator = generator_for(data, obj.assets_file.unity_version)
    node = managed_node(obj, generator, script.m_AssemblyName, fullname)
    settings = obj.read_typetree(node)
    require(settings["m_Script"] == {"m_FileID": header.m_Script.m_FileID, "m_PathID": header.m_Script.m_PathID},
            "script reference changed while reading managed fields")
    groups = Counter()
    for path, (_, shader) in objects.items():
        require(shader.type.name == "ComputeShader", f"expected compute shader at {path}")
        groups.update(group_sizes(shader.read_typetree(), native))
    updated = plan(settings, api, groups)
    custom = bool(settings["hasCustomRenderingSettings"])
    effective = settings["customRenderingSettings"] if custom else api.metal_preset
    threads, side = api.divisors[effective["computeThreadCount"]]
    stock = api.divisors[api.metal_preset["computeThreadCount"]]
    report = dict(file=name, settings_id=obj.path_id, custom=custom,
                  matrix_mode=effective["matrixHandlingType"], platform=api.metal_preset["platform"],
                  metal_threads=threads, side=side, compatible=updated == settings,
                  groups={"x".join(map(str, key)): value for key, value in sorted(groups.items())},
                  stock_metal_mismatches=sum(n for shape, n in groups.items() if not compatible(shape, stock)))
    return report, obj, node, settings, updated


def inspect(data, native=True):
    return _inspect(Path(data), native)[0]


def require_private(data):
    """Only a private candidate may sit under the default output directory."""
    from paths import APP_NAME, get_game
    resolved = Path(data).resolve()
    for protected in (get_game(), ROOT / "game", ROOT / ".build/graphics"):
        require(not resolved.is_relative_to(protected.resolve()), "expected a private assembly copy")
    out = (ROOT / "out").resolve()
    if resolved.is_relative_to(out):
        parts = resolved.relative_to(out).parts
        # assemble.py builds under <stage>/<temporary directory>/<app> before signing.
        require(len(parts) >= 6 and parts[-6].startswith(".foy-stage-") and parts[-5].startswith("tmp")
                and not any(p.lower().endswith(".app") or p.startswith(".foy-") for p in parts[:-6])
                and parts[-4:] == (APP_NAME, "Contents", "Resources", "Data"),
                "expected a private assembly copy")


def patch(data):
    """Convert the settings in a private assembled Data directory. Compatible inputs are a no-op."""
    data = Path(data)
    require_private(data)
    report, obj, node, settings, updated = _inspect(data, native=True)
    path = data / report["file"]
    require(not path.is_symlink() and path.is_file() and path.stat().st_nlink == 1, "expected a private file")
    changed = settings != updated
    if changed:
        original = obj.get_raw_data()
        require(obj.save_typetree(settings, node) == original, "settings do not round-trip")
        obj.save_typetree(updated, node)
        with tempfile.TemporaryDirectory(dir=data) as tmp:
            candidate = Path(tmp) / path.name
            candidate.write_bytes(obj.assets_file.save())
            check = UnityPy.load(str(candidate)).file
            require(check.objects.keys() == obj.assets_file.objects.keys(), "changed object table")
            require(check.objects[obj.path_id].read_typetree(node) == updated, "settings readback failed")
            for pid, other in obj.assets_file.objects.items():
                if pid != obj.path_id:
                    require(check.objects[pid].get_raw_data() == other.get_raw_data(),
                            f"unexpected change to object {pid}")
            candidate.replace(path)
        report = inspect(data)
        require(report["compatible"], "converted settings do not match compute kernels")
    with path.open("rb") as stream:
        return {**report, "changed": changed, "sha256": file_digest(stream, "sha256").hexdigest()}
