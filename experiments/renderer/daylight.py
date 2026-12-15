"""Sample the islands' shared clear-weather lighting without running the game clock."""
from itertools import pairwise
from pathlib import Path

import UnityPy
from UnityPy.classes import PPtr

from compatibility.managed import generator_for
from experiments.renderer.camera_fixture import _read_script, script_type
from experiments.renderer.scene import ISLANDS


def _curve(curve, hour):
    """Unity's unweighted AnimationCurve uses cubic Hermite interpolation."""
    keys = curve["m_Curve"]
    if hour <= keys[0]["time"]:
        return keys[0]["value"]
    for a, b in pairwise(keys):
        if hour > b["time"]:
            continue
        if a["weightedMode"] or b["weightedMode"]:
            raise ValueError("Weighted daylight curves require Unity's weighted interpolation")
        span = b["time"] - a["time"]
        t = (hour - a["time"]) / span
        u = 1 - t
        return (a["value"] * u**2 * (1 + 2*t) + b["value"] * t**2 * (1 + 2*u)
                + span * (a["outSlope"] * t * u**2 - b["inSlope"] * t**2 * u))
    return keys[-1]["value"]


def _gradient(gradient, hour):
    if gradient["m_Mode"] != 0:
        raise ValueError("Expected a blended lighting gradient")

    def channel(key):
        # Unity stores independent color and alpha stop positions as uint16.
        prefix, count = ("a", "m_NumAlphaKeys") if key == "a" else ("c", "m_NumColorKeys")
        stops = [(gradient[f"{prefix}time{i}"], gradient[f"key{i}"][key])
                 for i in range(gradient[count])]
        pos = hour / 24 * 65535
        if pos <= stops[0][0]:
            return stops[0][1]
        for (start, a), (end, b) in pairwise(stops):
            if pos <= end:
                return a + (b - a) * (pos - start) / (end - start)
        return stops[-1][1]

    return {key: channel(key) for key in "rgba"}


def _sample(clock, lighting):
    # AzureTick's fallback without a simulation clock is 0.375 of the day.
    # The game's time curve converts that clock reading to the solar hour.
    if clock["timeMode"] != 0:
        raise ValueError("Expected Azure simple solar rotation")
    hour = 24 * 0.375
    if clock["setTimelineByCurve"]:
        hour = _curve(clock["dayLengthCurve"], hour)
    sample = dict(hour=hour, latitude=clock["latitude"], longitude=clock["longitude"], utc=clock["utc"])
    for key in ("directionalLightIntensity", "directionalLightColor", "ambientIntensity",
                "ambientSkyColor", "ambientEquatorColor", "ambientGroundColor", "skyReflectionIntensity"):
        prop = lighting[key]
        color = "color" in prop
        if prop["propertyType"] == 0:
            sample[key] = prop["color" if color else "slider"]
        elif prop["propertyType"] == 1:
            sample[key] = (_gradient(prop["timelineGradient"], hour) if color
                           else _curve(prop["timelineCurve"], hour))
        else:
            raise ValueError(f"Expected a constant or timeline property for {key}")
    return sample


def daylight_profile(source: Path, generator=None, *, weather_id="WEATHER_CLEAR"):
    """Follow WeatherManager -> AzureSkyManager and the selected weather preset.

    All the viewer islands share the same weather presets and solar clock.
    """
    scene = UnityPy.load(str(source / f"level{ISLANDS[0]}")).file
    if generator is None:
        generator = generator_for(source, scene.unity_version)

    def resolve(pointer):
        return PPtr(assetsfile=scene, **pointer).deref()

    seen = set()
    for obj in scene.objects.values():
        if obj.type.name != "MonoBehaviour" or obj.type_id in seen:
            continue
        seen.add(obj.type_id)
        if script_type(obj, {})[1] != "Model.WeatherManager":
            continue
        weather = _read_script(obj, generator, "Model.WeatherManager")
        sky = _read_script(resolve(weather["WeatherSystem"]), generator, "UnityEngine.AzureSky.AzureSkyManager")
        for pointer in weather["WeatherPresets"]:
            profile = resolve(pointer)
            # WeatherManager.FindWeatherPreset selects by the game's weather ID.
            if profile.parse_monobehaviour_head().m_Name == weather_id:
                preset = _read_script(profile, generator, "UnityEngine.AzureSky.AzureSkyProfile")
                return _sample(sky["timeController"], preset["lighting"])
    raise ValueError(f"Missing weather profile {weather_id} on the source island")
