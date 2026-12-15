"""Translation cache integrity without original game files."""
from hashlib import sha256
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
import compute_support
import translation_cache
import xlate_all


class CacheRecords(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_digest_binds_payload_and_input(self):
        first = self.root / sha256(b"first").hexdigest()
        second = self.root / sha256(b"second").hexdigest()
        data = b"reflection\nsource"
        self.assertIsNone(translation_cache.read(first))
        translation_cache.write(first, data)
        self.assertEqual(translation_cache.read(first), data)
        record = first.read_bytes()
        second.write_bytes(record)
        self.assertIsNone(translation_cache.read(second))
        for bad in (record[:17], record[:-1], record + b"x", sha256(data).digest() + data):
            first.write_bytes(bad)
            self.assertIsNone(translation_cache.read(first))


class CacheRecovery(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.cache = Path(temp.name)

    @unittest.skipUnless(xlate_all.H2M.is_file(), "Build the graphics compiler first")
    def test_wrong_sampler_translation_is_rebuilt(self):
        from test_inline_samplers import pixel_shader
        shader = pixel_shader()
        with patch.object(xlate_all, "CACHE", self.cache):
            options = ((0, 85), (3, 85))
            first = xlate_all.compile_program(shader, inline_samplers=options)
            path, = self.cache.glob("*/*")
            second = xlate_all.compile_program(shader, inline_samplers=((0, 1), (3, 84)))
            self.assertNotEqual(first, second)
            other, = set(self.cache.glob("*/*")) - {path}
            valid = path.read_bytes()
            path.write_bytes(other.read_bytes())
            self.assertEqual(xlate_all.compile_program(shader, inline_samplers=options), first)
            self.assertEqual(path.read_bytes(), valid)

    @unittest.skipUnless((compute_support.BUILD / "bin/dxbc2msl").is_file(), "Build the compute compiler first")
    def test_repair_kernel_and_metadata_together(self):
        from test_counter_reflection import inst, program, structured, unity
        dx = unity(program(structured(1), inst(0x9B, 8, 1, 1), inst(0x3E)), 1)
        with patch.object(compute_support, "CACHE", self.cache):
            expected = compute_support.translate(dx)
            self.assertIn("computeMain", expected[0])
            self.assertTrue(expected[1])
            path, = (p for p in self.cache.rglob("*") if p.is_file())
            valid = path.read_bytes()
            for bad in (valid.replace(b"computeMain", b"computeFake"), valid[:-1]):
                self.assertNotEqual(valid, bad)
                path.write_bytes(bad)
                self.assertEqual(compute_support.translate(dx), expected)
                self.assertEqual(path.read_bytes(), valid)
