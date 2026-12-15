"""Verify camera discovery and viewer serialization without running Unity."""
import json
from pathlib import Path
import tempfile
import unittest

import UnityPy

from compatibility.managed import generator_for, managed_node
from experiments.renderer import camera_fixture as fixture
from experiments.renderer.scene import DATA, EFFECTS, ISLANDS, LAB, neutralize_controlled_volumes


def object_of_type(file, kind):
    obj, = (o for o in file.objects.values() if o.type.name == kind)
    return obj


class ProfileTests(unittest.TestCase):
    def test_signed_layer_masks(self):
        for value in (0, 1, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFF):
            mask = fixture._mask(value)
            self.assertTrue(-(1 << 31) <= mask < 1 << 31)
            self.assertEqual(value, mask & 0xFFFFFFFF)

    def test_normalizes_camera_and_uses_runtime_preset(self):
        camera = {"near clip plane": 0.3, "far clip plane": 900, "field of view": 75,
                  "m_CullingMask": {"m_Bits": 0x80000000}, "m_RenderingPath": 1,
                  "m_HDR": 0, "m_AllowMSAA": 1, "m_ForceIntoRT": 0, "m_OcclusionCulling": 1}
        layer = dict(volumeLayer={"m_Bits": 4}, stopNaNPropagation=1, finalBlitToCameraTarget=0,
                     antialiasingMode=0, subpixelMorphologicalAntialiasing={"quality": 1},
                     fastApproximateAntialiasing={"fastMode": 1, "keepAlpha": 0},
                     fog={"enabled": 1, "excludeSkybox": 0})
        presets = [dict(lowMemory=False, antialiasingMode=3)]
        profile = fixture._profile(camera, layer, presets)
        self.assertEqual(profile["qualityPresets"], presets)
        self.assertEqual(profile["volumeLayer"], 4)
        self.assertEqual(profile["cullingMask"], -(1 << 31))
        self.assertIs(profile["allowHDR"], False)
        self.assertIs(profile["fxaaFastMode"], True)
        camera["near clip plane"] = 901
        with self.assertRaisesRegex(ValueError, "frustum"):
            fixture._profile(camera, layer, presets)

    def test_quality_follows_authored_tiers_and_enum_values(self):
        # Deliberately move indices, reorder records and use unfamiliar names.
        high = dict(Name="A", Index=41, SystemMemoryGB=24, FoliageQuality=5,
                    TextureQuality=1, ShadowDistance=625, ShadowResolution=3,
                    AnisotropicFiltering=2, AntiAliasing=2)
        low = dict(high, Name="B", Index=12, SystemMemoryGB=6, FoliageQuality=74,
                   TextureQuality=3, ShadowDistance=365, ShadowResolution=1,
                   AnisotropicFiltering=0, AntiAliasing=0)
        settings = dict(_presets=[high, dict(low, Index=3, SystemMemoryGB=0, Name="fallback"),
                                  dict(high, Index=16, SystemMemoryGB=12), low],
                        _foliageFine=dict(DetailDistance=.9, DetailShadows=1),
                        _foliageCoarse=dict(DetailDistance=.4, DetailShadows=0))
        normal, reduced = fixture._quality_presets(settings, {74: "_foliageCoarse", 5: "_foliageFine"})
        self.assertEqual(normal, dict(lowMemory=False, name="A", mipLimit=1, anisotropy=2,
                                      shadowDistance=625, shadowResolution=3, detailDistanceScale=.9,
                                      detailShadows=True, antialiasingMode=2))
        self.assertEqual(reduced, dict(lowMemory=True, name="B", mipLimit=3, anisotropy=0,
                                       shadowDistance=365, shadowResolution=1, detailDistanceScale=.4,
                                       detailShadows=False, antialiasingMode=0))

    def test_rejects_missing_or_ambiguous_quality_data(self):
        tier = dict(Index=1, SystemMemoryGB=5, FoliageQuality=42, ShadowDistance=110, TextureQuality=1)
        for presets, error in (([], "graphics presets"), ([tier, tier], "graphics presets"),
                               ([dict(tier, SystemMemoryGB=0)], "memory"),
                               ([tier], "foliage")):
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                fixture._quality_presets(dict(_presets=presets), {})
        for key, value in (("ShadowDistance", float("nan")), ("TextureQuality", -1)):
            settings = dict(_presets=[dict(tier, **{key: value})], _foliageA=dict(DetailDistance=1))
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "texture or shadow"):
                fixture._quality_presets(settings, {42: "_foliageA"})


@unittest.skipUnless((DATA / "globalgamemanagers").exists(), "Requires local Unity assets")
class LocalCameraTests(unittest.TestCase):
    def test_preserves_other_registrations_and_resolves_postprocessing(self):
        LAB.mkdir(parents=True, exist_ok=True)
        file = UnityPy.load(str(DATA / "globalgamemanagers")).file
        manager = object_of_type(file, "ResourceManager")
        original = manager.read_typetree()
        # Simulate previous in-memory mesh registration without a separate app build.
        original["m_Container"].append(("tests/previous", original["m_Container"][0][1]))
        manager.save_typetree(original)
        with tempfile.TemporaryDirectory(dir=LAB) as tmp:
            data = Path(tmp)
            ptr = fixture.register_camera(file, DATA, data)
            profile = json.loads((data / "StreamingAssets/camera.json").read_text())
        edited = UnityPy.load(file.save()).file
        actual = object_of_type(edited, "ResourceManager").read_typetree()
        original["m_Container"].append((profile["resourcesKey"], ptr))
        original["m_Container"].sort(key=lambda entry: entry[0])
        self.assertEqual(original, actual)
        name = edited.externals[ptr["m_FileID"] - 1].name
        resources = UnityPy.load(str(DATA / name)).file.objects[ptr["m_PathID"]]
        self.assertEqual(fixture.script_type(resources, {})[1], fixture.POST + "PostProcessResources")
        self.assertEqual(profile["resourceName"], resources.parse_monobehaviour_head().m_Name)
        self.assertGreater(profile["farClipPlane"], profile["nearClipPlane"])
        self.assertNotEqual(profile["volumeLayer"], 0)
        self.assertIn("directionalLightColor", profile["daylight"])
        normal, reduced = profile["qualityPresets"]
        self.assertFalse(normal["lowMemory"])
        self.assertTrue(reduced["lowMemory"])
        self.assertGreater(reduced["mipLimit"], normal["mipLimit"])
        self.assertLess(reduced["shadowDistance"], normal["shadowDistance"])
        self.assertLess(reduced["detailDistanceScale"], normal["detailDistanceScale"])
        self.assertTrue(normal["detailShadows"])
        self.assertFalse(reduced["detailShadows"])
        with self.assertRaisesRegex(ValueError, "already in use"):
            fixture.register_resource(edited, profile["resourcesKey"].upper(), ptr)

    def test_zeroes_only_global_volumes_owned_by_stripped_scripts(self):
        index = min(ISLANDS, key=lambda i: (DATA / f"level{i}").stat().st_size)
        file = UnityPy.load(str(DATA / f"level{index}")).file
        generator = generator_for(DATA, file.unity_version)
        cache, removed, volumes = {}, set(), {}
        for obj in file.objects.values():
            if obj.type.name != "MonoBehaviour":
                continue
            assembly, name = fixture.script_type(obj, cache)
            if assembly not in EFFECTS:
                removed.add(obj.path_id)
            elif name == fixture.POST + "PostProcessVolume":
                node = managed_node(obj, generator, assembly, name)
                volumes[obj.path_id] = (node, obj.read_typetree(node))
        changed = neutralize_controlled_volumes(file, removed, cache, generator)
        self.assertTrue(changed)
        self.assertTrue(any(v["isGlobal"] and v["weight"] for pid, (_, v) in volumes.items()
                            if pid not in changed))
        readback = UnityPy.load(file.save()).file
        for pid, (node, original) in volumes.items():
            if pid in changed:
                self.assertTrue(original["isGlobal"])
                original["weight"] = 0.0
            self.assertEqual(readback.objects[pid].read_typetree(node), original)


if __name__ == "__main__":
    unittest.main()
