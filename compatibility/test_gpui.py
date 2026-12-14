"""Check dispatch planning and typed asset conversion without running Unity."""
from copy import deepcopy
from hashlib import file_digest
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest

import UnityPy

from compatibility import gpui
from paths import APP_NAME, DATA_NAME, get_game


SOURCE = get_game() / DATA_NAME
OVERLAY = gpui.ROOT / ".build/graphics/overlay"


class DispatchPlanning(unittest.TestCase):
    def test_only_a_private_build_can_write_under_the_output_folder(self):
        out = gpui.ROOT / "out"
        data = Path(APP_NAME) / "Contents/Resources/Data"
        gpui.require_private(out / ".foy-stage-example/tmp123" / data)
        gpui.require_private(out / "Custom output/.foy-stage-example/tmp123" / data)
        for root in (out, out / ".foy-backup-example", out / ".foy-stage-example", SOURCE, OVERLAY,
                     out / APP_NAME / ".foy-stage-example/tmp123"):
            with self.subTest(root=root), self.assertRaisesRegex(ValueError, "private assembly"):
                gpui.require_private(root / data)

    def setUp(self):
        # Synthetic enum values deliberately differ from the installed package.
        self.api = gpui.Contract("presets/default", frozenset({"effects/compute"}),
                                 dict(platform=9, matrixHandlingType=4, computeThreadCount=12),
                                 {5: (128, 8), 12: (256, 16), 15: (512, 16)})
        self.settings = dict(hasCustomRenderingSettings=False, renderingSettingPresets=[],
                             customRenderingSettings=dict(platform=0, matrixHandlingType=0,
                                                          computeThreadCount=5))

    def test_selects_compatible_divisors_across_all_axes(self):
        for size, side, choice in [(128, 8, 5), (512, 16, 15)]:
            with self.subTest(width=size):
                groups = [(size, 1, 1), (side, side, 1), (side, 1, side), (1, 1, 1)]
                result = gpui.plan(self.settings, self.api, groups)
                self.assertTrue(result["hasCustomRenderingSettings"])
                self.assertEqual(result["customRenderingSettings"],
                                 dict(platform=9, matrixHandlingType=4, computeThreadCount=choice))
                self.assertEqual(gpui.plan(result, self.api, groups), result)
        self.assertFalse(self.settings["hasCustomRenderingSettings"])

    def test_preserves_compatible_settings_and_custom_matrix_mode(self):
        self.assertEqual(gpui.plan(self.settings, self.api, [(16, 1, 16)]), self.settings)
        self.settings["hasCustomRenderingSettings"] = True
        self.settings["customRenderingSettings"]["matrixHandlingType"] = 8
        result = gpui.plan(self.settings, self.api, [(512, 1, 1)])
        self.assertEqual(result["customRenderingSettings"]["matrixHandlingType"], 8)
        self.assertEqual(result["customRenderingSettings"]["computeThreadCount"], 15)

    def test_inconsistent_unknown_and_ambiguous_dispatches_are_rejected(self):
        for groups in ([], [(128, 1, 1), (16, 16, 1)], [(8, 4, 1)], [(2, 2, 2)]):
            with self.subTest(groups=groups), self.assertRaises(ValueError):
                gpui.plan(self.settings, self.api, groups)
        self.settings["hasCustomRenderingSettings"] = True
        with self.assertRaises(ValueError):
            gpui.plan(self.settings, self.api, [(16, 16, 1)])

    def test_header_must_match_declared_group(self):
        code = struct.pack("<3I4H", 0xDEADCAFE, 1, 20, 16, 1, 16, 1) + b"test"
        shader = {"variants": [{"targetRenderer": renderer,
                               "kernels": [{"name": "unknown", "uniqueVariants": [
                                   {"code": code, "threadGroupSize": [16, 1, 16]}]}]}
                              for renderer in (gpui.D3D11, gpui.METAL)]}
        self.assertEqual(list(gpui.group_sizes(shader, True)), [(16, 1, 16)])
        shader["variants"][1]["kernels"][0]["uniqueVariants"][0]["code"] = code[:15]
        with self.assertRaisesRegex(ValueError, "Metal thread group"):
            list(gpui.group_sizes(shader, True))


class ConvertedAssets(unittest.TestCase):
    def private_copy(self):
        work = gpui.ROOT / ".build/compatibility"
        work.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=work)
        self.addCleanup(tmp.cleanup)
        data = Path(tmp.name)
        api = gpui.contract(SOURCE / "Managed/GPUInstancer.dll")
        registered = gpui.resource_objects(SOURCE, api.compute_paths | {api.settings_path})
        files = {name for name, _ in registered.values()}
        for name in files | {"globalgamemanagers", "globalgamemanagers.assets", "Managed"}:
            src = OVERLAY / name if (OVERLAY / name).is_file() else SOURCE / name
            dst = data / name
            if subprocess.run(["cp", "-cR", src, dst], stderr=subprocess.DEVNULL).returncode:
                if src.is_dir():
                    shutil.copytree(src, dst, dirs_exist_ok=True)
                else:
                    shutil.copyfile(src, dst)
        return data

    def test_converts_real_assets_and_preserves_every_other_object(self):
        data = self.private_copy()
        initial = gpui.inspect(SOURCE, native=False)
        before, obj, node, original, _ = gpui._inspect(data, True)
        self.assertEqual(before["groups"], initial["groups"])
        self.assertFalse(before["compatible"])
        self.assertFalse(original["hasCustomRenderingSettings"])
        report = gpui.patch(data)
        self.assertTrue(report["changed"] and report["compatible"])
        self.assertEqual(report["groups"], before["groups"])
        path = data / report["file"]
        with path.open("rb") as stream:
            self.assertEqual(file_digest(stream, "sha256").hexdigest(), report["sha256"])
        new = UnityPy.load(str(path)).file
        self.assertEqual(obj.assets_file.objects.keys(), new.objects.keys())
        for pid, item in obj.assets_file.objects.items():
            if pid != obj.path_id:
                self.assertTrue(item.get_raw_data() == new.objects[pid].get_raw_data(), pid)
        updated = new.objects[obj.path_id].read_typetree(node)
        self.assertEqual(updated["m_Script"], obj.read_typetree(check_read=False)["m_Script"])
        self.assertEqual(updated["renderingSettingPresets"], original["renderingSettingPresets"])
        self.assertEqual(gpui.patch(data), {**report, "changed": False})

    def test_settings_and_shaders_can_move_and_change_names(self):
        data = self.private_copy()
        api = gpui.contract(data / "Managed/GPUInstancer.dll")
        keys = api.compute_paths | {api.settings_path}
        before, settings, node, raw, _ = gpui._inspect(data, True)
        manager = UnityPy.load(str(data / "globalgamemanagers")).file
        registry, = (o for o in manager.objects.values() if o.type.name == "ResourceManager")
        refs = registry.read_typetree()
        file = settings.assets_file
        remaining = max(file.objects)
        # A small regenerated fixture uses new path IDs and a variable-length
        # settings name. Only the resource paths used by the assembly stay fixed.
        moved = {}
        for key, ref in refs["m_Container"]:
            if key.casefold() not in keys:
                continue
            obj = file.objects[ref["m_PathID"]]
            pid = remaining + len(moved) + 1
            ref["m_PathID"] = obj.path_id = pid
            moved[pid] = obj
            if obj.type.name == "MonoBehaviour":
                edited = deepcopy(raw)
                edited["m_Name"] = "Longer instance name for a relocated resource"
                obj.save_typetree(edited, node)
            else:
                shader = obj.read_typetree()
                shader["m_Name"] = f"Effect {pid}"
                for v in shader["variants"]:
                    for i, kernel in enumerate(v["kernels"]):
                        kernel["name"] = f"Kernel {i}"
                obj.save_typetree(shader)
        self.assertEqual(len(moved), len(keys))
        file.objects = moved
        (data / before["file"]).write_bytes(file.save())
        registry.save_typetree(refs)
        (data / "globalgamemanagers").write_bytes(manager.save())
        after = gpui.patch(data)
        self.assertTrue(after["changed"] and after["compatible"])
        self.assertGreater(after["settings_id"], remaining)
        self.assertEqual(after["groups"], before["groups"])
        self.assertEqual(after["settings_id"], settings.path_id)

    def test_rejects_shared_output(self):
        data = self.private_copy()
        target = data / gpui.inspect(data)["file"]
        target.with_suffix(".linked").hardlink_to(target)
        with self.assertRaisesRegex(ValueError, "private"):
            gpui.patch(data)


if __name__ == "__main__":
    unittest.main()
