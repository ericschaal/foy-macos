from hashlib import sha256
from pathlib import Path
import tempfile
import unittest

from . import metal_targets as lab


class MetalTargetTests(unittest.TestCase):
    def test_share_only_equal_pipelines(self):
        both = [["float4", 0], ["float4", 1]]
        jobs = [[name, "v", "f", [], outputs, points] for name, outputs, points in (
            ("First", both, False), ("Second", both, False),
            ("First", both[:1], False), ("First", both[:1], True))]
        stages = {"v": "vertex", "f": "fragment", "c": "compute", "extra": "fragment"}
        renders, kernels, unused = lab.plan(jobs, stages)
        self.assertEqual(renders, [jobs[i][1:] for i in (0, 2, 3)])
        self.assertEqual(kernels, ["c"])
        self.assertEqual(unused, ["extra"])
        for bad in (dict(stages, v="fragment"), dict(stages, c="kernel")):
            with self.assertRaises(ValueError):
                lab.plan(jobs, bad)

    def test_preserve_layout_and_formats(self):
        entries = {"a": "v1", "b": "f1"}
        attrs = [["float3", 0], ["float", 1]]
        colors = [["float4", 0], ["float2", 1]]
        p = lab.descriptor(("a", "b", attrs, colors, False), entries)
        self.assertEqual(p["color_attachments"], [{"pixel_format": "RGBA16Float"}, {"pixel_format": "RG16Float"}])
        self.assertEqual(p["depth_attachment_pixel_format"], "Depth32Float")
        self.assertEqual(p["input_primitive_topology"], "Triangle")
        self.assertEqual(p["vertex_function"], "alias:stage#v1")
        self.assertEqual(p["fragment_function"], "alias:stage#f1")
        d = p["vertex_descriptor"]
        self.assertEqual(d["layouts"][30]["stride"], 32)
        self.assertEqual(d["attributes"][1], {"buffer_index": 30, "format": "Float", "offset": 16})
        p = lab.descriptor(("a", "b", [], [], True), entries)
        self.assertNotIn("vertex_descriptor", p)
        self.assertEqual(p["input_primitive_topology"], "Point")
        self.assertEqual(p["color_attachments"], [])
        for slot in (["float4", 1], ["float4", False], ["unknown", 0]):
            with self.assertRaises(ValueError):
                lab.descriptor(("a", "b", [], [slot], False), entries)

    def test_read_every_architecture_and_reject_partial_results(self):
        def table(arch):
            return (f"archive.metallib (architecture {arch}):\nPipeline table:\n"
                    "     type   object object\n[0]  render   2   1   \n[1]  render   0   3   \n")

        full = "".join(map(table, lab.ARCHS))
        lab.check_tables(full, "render", 2)
        for text in ("", full.replace(lab.ARCHS[0], "other"), full + table(lab.ARCHS[0]),
                     full.replace("[1]", "[0]", 1), full.replace("0   3", "0", 1),
                     full.replace("[0]  render", "[0] compute", 1), full.rsplit("[1]", 1)[0]):
            with self.subTest(text=text), self.assertRaises(ValueError):
                lab.check_tables(text, "render", 2)
        compute = "".join(f"a (architecture {arch}):\n[0] compute 0\n" for arch in lab.ARCHS)
        lab.check_tables(compute, "compute", 1)
        with self.assertRaises(ValueError):
            lab.check_tables(compute, "render", 1)

    def test_verify_serialized_bytes_before_stripping_unity_terminator(self):
        with tempfile.TemporaryDirectory() as folder:
            source, dest = Path(folder) / "kernel", Path(folder) / "input"
            raw = b"fixture\n\0"
            key = sha256(raw).hexdigest()
            source.write_bytes(raw)
            lab.stage_source(key, source, dest)
            self.assertEqual(dest.read_bytes(), b"fixture\n")
            source.write_bytes(b"fixture\n")
            with self.assertRaises(ValueError):
                lab.stage_source(key, source, dest)
