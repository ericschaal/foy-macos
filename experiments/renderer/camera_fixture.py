"""Transfer the gameplay camera's serialized settings into the isolated viewer."""
import json
import math
from pathlib import Path

import dnfile
import UnityPy

from compatibility.managed import generator_for, managed_node


POST = "UnityEngine.Rendering.PostProcessing."
RESOURCE_KEY = "rendererchecks/postprocessresources"


def script_type(obj, cache):
    """Resolve each MonoScript once per file, including its namespace."""
    ref = obj.parse_monobehaviour_head().m_Script
    if not ref.m_PathID:
        return None, None
    key = ref.m_FileID, ref.m_PathID
    if key not in cache:
        script = ref.deref()
        if script.type.name != "MonoScript":
            raise ValueError("Unexpected MonoBehaviour script target")
        info = script.read()
        name = f"{info.m_Namespace}.{info.m_ClassName}" if info.m_Namespace else info.m_ClassName
        cache[key] = info.m_AssemblyName.removesuffix(".dll"), name
    return cache[key]


def _read_script(obj, generator, expected):
    assembly, name = script_type(obj, {})
    if name != expected:
        raise ValueError(f"Expected {expected}, found {name}")
    return obj.read_typetree(managed_node(obj, generator, assembly, name))


def _components(scene, names):
    cache = {}
    for obj in scene.objects.values():
        if obj.type.name == "MonoBehaviour" and script_type(obj, cache)[1] in names:
            if obj.parse_monobehaviour_head().m_Enabled:
                yield obj


def _one(items, role):
    values = list(items)
    if len(values) != 1:
        raise ValueError(f"Expected one {role}, found {len(values)}")
    return values[0]


def _camera_pair(scene):
    """Use the game camera component to distinguish the player's lens from cutscenes."""
    pairs = []
    for marker in _components(scene, {"GameCamera"}):
        owner = marker.parse_monobehaviour_head().m_GameObject.deref_parse_as_object()
        if not owner.m_IsActive:
            continue
        components = [entry.component.deref() for entry in owner.m_Component]
        cameras = [o.read_typetree() for o in components if o.type.name == "Camera"]
        layers = [o for o in components if o.type.name == "MonoBehaviour"
                  and script_type(o, {})[1] == POST + "PostProcessLayer"
                  and o.parse_monobehaviour_head().m_Enabled]
        if layers:
            camera = _one(cameras, "gameplay camera")
            if camera["m_Enabled"] and not camera["orthographic"]:
                pairs.append((camera, _one(layers, "gameplay post-process layer")))
    return _one(pairs, "active gameplay camera with post-processing")


def _mask(bits):
    # Unity's serialized LayerMask is unsigned, but C# exposes it as an int.
    return int.from_bytes(bits.to_bytes(4, "little"), "little", signed=True)


def _foliage_fields(assembly):
    """Resolve the serialized foliage enum without loading any gameplay code."""
    pe = dnfile.dnPE(str(assembly), clr_lazy_load=True)
    try:
        table = pe.net.mdtables
        enum = _one((t for t in table.TypeDef if str(t.TypeNamespace) == "Game"
                     and str(t.TypeName) == "FoliageQuality"), "foliage quality enum")
        fields = {f.row_index: str(f.row.Name) for f in enum.FieldList}
        return {int.from_bytes(c.Value.value, "little", signed=True): "_foliage" + fields[c.Parent.row_index]
                for c in table.Constant if c.Parent.table.name == "Field" and c.Parent.row_index in fields}
    finally:
        pe.close()


def _quality_presets(settings, foliage_fields):
    """Use the highest authored tier and the first tier with an explicit RAM requirement."""
    presets = sorted(settings["_presets"], key=lambda p: p["Index"])
    if not presets or len({p["Index"] for p in presets}) != len(presets):
        raise ValueError("Empty or ambiguous graphics presets")
    # The zero-threshold fallback is for machines below the minimum tier.
    low = next((p for p in presets if p["SystemMemoryGB"] > 0), None)
    if low is None:
        raise ValueError("No graphics preset with a system memory requirement")
    result = []
    for reduced, preset in ((False, presets[-1]), (True, low)):
        foliage = settings.get(foliage_fields.get(preset["FoliageQuality"]))
        if not foliage or not math.isfinite(foliage["DetailDistance"]) or foliage["DetailDistance"] < 0:
            raise ValueError("Invalid foliage quality preset")
        if (preset["TextureQuality"] < 0 or not math.isfinite(preset["ShadowDistance"])
                or preset["ShadowDistance"] < 0):
            raise ValueError("Invalid texture or shadow quality")
        result.append(dict(lowMemory=reduced, name=preset["Name"],
                           mipLimit=preset["TextureQuality"], anisotropy=preset["AnisotropicFiltering"],
                           shadowDistance=preset["ShadowDistance"], shadowResolution=preset["ShadowResolution"],
                           detailDistanceScale=foliage["DetailDistance"], detailShadows=bool(foliage["DetailShadows"]),
                           antialiasingMode=preset["AntiAliasing"]))
    return result


def _profile(camera, layer, quality_presets):
    near, far, fov = (camera[k] for k in ("near clip plane", "far clip plane", "field of view"))
    if not (0 < near < far and 0 < fov < 180):
        raise ValueError("Invalid gameplay camera frustum")
    fxaa = layer["fastApproximateAntialiasing"]
    return dict(nearClipPlane=near, farClipPlane=far, fieldOfView=fov,
                cullingMask=_mask(camera["m_CullingMask"]["m_Bits"]),
                renderingPath=camera["m_RenderingPath"], allowHDR=bool(camera["m_HDR"]),
                allowMSAA=bool(camera["m_AllowMSAA"]), forceIntoRenderTexture=bool(camera["m_ForceIntoRT"]),
                useOcclusionCulling=bool(camera["m_OcclusionCulling"]),
                volumeLayer=_mask(layer["volumeLayer"]["m_Bits"]),
                stopNaNPropagation=bool(layer["stopNaNPropagation"]),
                finalBlitToCameraTarget=bool(layer["finalBlitToCameraTarget"]),
                qualityPresets=quality_presets,
                smaaQuality=layer["subpixelMorphologicalAntialiasing"]["quality"],
                fxaaFastMode=bool(fxaa["fastMode"]), fxaaKeepAlpha=bool(fxaa["keepAlpha"]),
                fogEnabled=bool(layer["fog"]["enabled"]), fogExcludeSkybox=bool(layer["fog"]["excludeSkybox"]))


def discover_camera(file, source, generator):
    """Follow LoadManager.PreGameScene through the original BuildSettings scene table."""
    build = _one((o for o in file.objects.values() if o.type.name == "BuildSettings"), "BuildSettings")
    scenes = build.read_typetree()["scenes"]
    levels = {path: source / f"level{i}" for i, path in enumerate(scenes)}
    if not scenes or len(levels) != len(scenes):
        raise ValueError("Empty or ambiguous build scene table")
    startup = UnityPy.load(str(next(iter(levels.values())))).file
    loader = _one(_components(startup, {"Common.Islander.LoadManager"}), "startup scene loader")
    path = _read_script(loader, generator, "Common.Islander.LoadManager")["PreGameScene"]["scenePath"]
    if path not in levels:
        raise ValueError("Missing pre-game scene in build settings")
    settings = _one(_components(startup, {"Game.GraphicsSettings"}), "graphics settings")
    graphics = _read_script(settings, generator, "Game.GraphicsSettings")
    assembly, _ = script_type(settings, {})
    foliage_fields = _foliage_fields(source / "Managed" / (assembly + ".dll"))
    # PostEffectsQualityController replaces the serialized AA mode at runtime.
    presets = _quality_presets(graphics, foliage_fields)
    scene = UnityPy.load(str(levels[path])).file
    camera, layer_obj = _camera_pair(scene)
    layer = _read_script(layer_obj, generator, POST + "PostProcessLayer")
    profile = _profile(camera, layer, presets)
    ptr = layer["m_Resources"]
    if not 0 < ptr["m_FileID"] <= len(scene.externals) or not ptr["m_PathID"]:
        raise ValueError("Camera requires an external PostProcessResources asset")
    name = scene.externals[ptr["m_FileID"] - 1].name
    index = _one((i for i, ext in enumerate(file.externals, 1) if ext.name == name),
                 "post-processing resource file reference")
    resources = UnityPy.load(str(source / name)).file.objects[ptr["m_PathID"]]
    profile["resourceName"] = _read_script(resources, generator, POST + "PostProcessResources")["m_Name"]
    profile["resourcesKey"] = RESOURCE_KEY
    return profile, dict(m_FileID=index, m_PathID=resources.path_id)


def register_resource(file, key, ptr):
    manager = _one((o for o in file.objects.values() if o.type.name == "ResourceManager"), "ResourceManager")
    # UnityPy reads the original bytes until file.save(). Preserve any earlier
    # in-memory registrations made by the mesh fixture.
    current = UnityPy.load(file.save()).file.objects[manager.path_id] if manager.data else manager
    tree = current.read_typetree()
    resources = tree["m_Container"]
    if any(k.casefold() == key.casefold() for k, _ in resources):
        raise ValueError(f"Resource key already in use: {key}")
    resources.append((key, ptr))
    resources.sort(key=lambda pair: pair[0])
    manager.save_typetree(tree)


def register_camera(file, source: Path, data: Path):
    """Write viewer metadata and return the PPtr for PlayerSettings.preloadedAssets."""
    from experiments.renderer.daylight import daylight_profile

    generator = generator_for(source, file.unity_version)
    profile, ptr = discover_camera(file, source, generator)
    profile["daylight"] = daylight_profile(source, generator=generator)
    register_resource(file, profile["resourcesKey"], ptr)
    target = data / "StreamingAssets/camera.json"
    target.parent.mkdir(exist_ok=True)
    target.write_text(json.dumps(profile, indent=2, allow_nan=False) + "\n")
    return ptr
