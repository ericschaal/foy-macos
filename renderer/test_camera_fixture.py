"""Verify camera discovery and viewer serialization without running Unity."""
import json
from pathlib import Path
import tempfile
import unittest

import UnityPy

from compatibility.managed import generator_for, managed_node
from renderer import camera_fixture as fixture
from renderer.scene import DATA, EFFECTS, ISLANDS, LAB, neutralize_controlled_volumes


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
        profile = fixture._profile(camera, layer, {"AntiAliasing": 3})
        self.assertEqual(profile["antialiasingMode"], 3)
        self.assertEqual(profile["volumeLayer"], 4)
        self.assertEqual(profile["cullingMask"], -(1 << 31))
        self.assertIs(profile["allowHDR"], False)
        self.assertIs(profile["fxaaFastMode"], True)
        camera["near clip plane"] = 901
        with self.assertRaisesRegex(ValueError, "frustum"):
            fixture._profile(camera, layer, {"AntiAliasing": 3})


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
        with self.assertRaisesRegex(ValueError, "already in use"):
            fixture._register_resource(edited, profile["resourcesKey"].upper(), ptr)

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
