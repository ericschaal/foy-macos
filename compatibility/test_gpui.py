"""Verify the GPU Instancer override against local assets without starting Unity."""
from hashlib import sha256
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest

import UnityPy

from compatibility import gpui


SOURCE = gpui.ROOT / "game/Survival Fountain of Youth_Data/resources.assets"
OVERLAY = gpui.ROOT / ".build/graphics/overlay/resources.assets"


class GPUInstancerTest(unittest.TestCase):
    def private_copy(self):
        work = gpui.ROOT / ".build/compatibility"
        work.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=work)
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "resources.assets"
        if subprocess.run(["cp", "-c", OVERLAY, path], stderr=subprocess.DEVNULL).returncode:
            shutil.copyfile(OVERLAY, path)
        return path

    def test_patch_preserves_all_other_bytes(self):
        source = UnityPy.load(str(SOURCE)).file
        h = sha256()
        for pid in gpui.GPUI_IDS:
            raw = source.objects[pid].get_raw_data()
            h.update(struct.pack("<II", pid, len(raw)))
            h.update(raw)
        self.assertEqual(h.hexdigest(), gpui.SHADERS)
        self.assertEqual(gpui.settings(source)["metal_threads"], 256)
        self.assertEqual(gpui.digest(SOURCE.parent / "Managed/GPUInstancer.dll"), gpui.ASSEMBLY)
        path = self.private_copy()
        obj = UnityPy.load(str(path)).file.objects[gpui.SETTINGS]
        start = obj.byte_start + gpui.OFFSET
        report = gpui.patch(path)
        self.assertEqual(report["groups"], {"512x1x1": 21, "16x16x1": 4, "16x1x16": 1, "1x1x1": 1})
        self.assertEqual(report["stock_metal_mismatches"], 21)
        self.assertEqual(report["metal_threads"], 512)
        self.assertEqual(report["matrix_mode"], 0)
        self.assertEqual(report["platform"], 2)
        self.assertTrue(report["custom"])
        self.assertEqual(report["sha256"], gpui.digest(path))
        with OVERLAY.open("rb") as a, path.open("rb") as b:
            for offset in range(0, OVERLAY.stat().st_size, 1 << 20):
                block = bytearray(a.read(1 << 20))
                lo, hi = max(start, offset), min(start + 16, offset + len(block))
                if lo < hi:
                    block[lo-offset:hi-offset] = gpui.OVERRIDE[lo-start:hi-start]
                self.assertEqual(block, b.read(len(block)))
            self.assertEqual(b.read(1), b"")
        with self.assertRaisesRegex(ValueError, "already patched"):
            gpui.patch(path)

    def test_rejects_bad_object_and_shader_hashes(self):
        path = self.private_copy()
        file = UnityPy.load(str(path)).file
        settings = file.objects[gpui.SETTINGS]
        shader = file.objects[8847]
        code = shader.get_raw_data().index(b"DXBC")
        for offset, error in [(settings.byte_start + 52, "settings object hash"),
                              (shader.byte_start + code + 4, "shader hash")]:
            with self.subTest(error=error), path.open("r+b") as stream:
                stream.seek(offset)
                old = stream.read(1)
                stream.seek(offset)
                stream.write(bytes([old[0] ^ 1]))
                stream.flush()
                before = gpui.digest(path)
                with self.assertRaisesRegex(ValueError, error):
                    gpui.patch(path)
                self.assertEqual(before, gpui.digest(path))
                stream.seek(offset)
                stream.write(old)

    def test_rejects_changed_metal_group(self):
        path = self.private_copy()
        obj = UnityPy.load(str(path)).file.objects[8816]
        offset = obj.byte_start + obj.get_raw_data().index(struct.pack("<3I", 0xDEADCAFE, 1, 20))
        with path.open("r+b") as stream:
            stream.seek(offset + 12)
            stream.write(struct.pack("<H", 8))
        with self.assertRaisesRegex(ValueError, "wrong group size"):
            gpui.patch(path)

    def test_rejects_shared_files(self):
        copy = self.private_copy()
        alias = copy.with_suffix(".alias")
        alias.symlink_to(copy)
        with self.assertRaisesRegex(ValueError, "private"):
            gpui.patch(alias)
        copy.with_suffix(".linked").hardlink_to(copy)
        with self.assertRaisesRegex(ValueError, "private"):
            gpui.patch(copy)


if __name__ == "__main__":
    unittest.main()
