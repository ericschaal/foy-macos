"""Integration checks against the local game and its staged shader files."""
import json
import math
import re
import unittest

from translate import BUILD, DATA, VR_BLIT
import UnityPy
import compute_support
import inject


def objects(root, path):
    return UnityPy.load(str(root / path)).file.objects


def programs(tree, platform):
    return inject.read_subs(tree, tree["platforms"].index(platform), bytes(tree["compressedBlob"]))[0]


class StagingTest(unittest.TestCase):
    def test_apple7_slots(self):
        # Apple's Metal Feature Set Tables, Apple7 function argument limits.
        limits = {b"buffer": 31, b"attribute": 31, b"texture": 128, b"sampler": 16}
        slot = re.compile(rb"\[\[\s*(buffer|attribute|texture|sampler)\s*\(\s*(\d+)")
        root = BUILD / "msl"
        high = {}
        for digest in json.loads((root / "sources.json").read_text()):
            for kind, index in slot.findall((root / (digest + ".metal")).read_bytes()):
                high[kind] = max(high.get(kind, 0), int(index) + 1)
                self.assertLess(int(index), limits[kind], f"{digest} exceeds Apple7 {kind!r} limit")
        self.assertEqual(high.keys(), limits.keys())

    def test_shader_platforms(self):
        manifest = json.loads((BUILD / "staging.json").read_text())
        stripped = set()
        for path in manifest:
            for pid, obj in objects(BUILD / "staged", path).items():
                if obj.type.name == "ComputeShader":
                    with self.subTest(path=path, pid=pid):
                        tree = obj.read_typetree()
                        for *_, kernel in compute_support.descriptors(tree, compute_support.C.METAL_RENDERER):
                            self.assertLessEqual(math.prod(kernel["threadGroupSize"]), 1024)
                            for binding in kernel["outBuffers"]:
                                counter = binding["bindPoint"] >> 16
                                if counter:
                                    name = re.escape(binding["name"])
                                    self.assertRegex(bytes(kernel["code"])[20:].decode(),
                                                     rf"\b{name}_counter\s*\[\[\s*buffer\({counter - 1}\)")
                if obj.type.name != "Shader":
                    continue
                with self.subTest(path=path, pid=pid):
                    tree = obj.read_typetree()
                    self.assertEqual(tree["platforms"], [4, 14])
                    self.assertTrue(all(len(tree[field]) == 2 for field in
                                        ("stageCounts", "offsets", "compressedLengths", "decompressedLengths")))
                    if tree["stageCounts"][1] == 1:
                        stripped.add((path, pid))
                        self.assertEqual(programs(tree, 4), [])
                        self.assertEqual(programs(tree, 14), [])
                        old = objects(DATA, path)[pid].read_typetree()
                        self.assertEqual(tree["m_ParsedForm"], old["m_ParsedForm"])
        self.assertEqual(stripped, {("globalgamemanagers.assets", 21), ("resources.assets", 8605),
                                    ("Resources/unity_builtin_extra", 10782)})

    def test_array_blit(self):
        path = "Resources/unity_builtin_extra"
        original = objects(DATA, path)[15312].read_typetree()
        converted = objects(BUILD / "staged", path)[15312].read_typetree()
        self.assertEqual(converted["m_ParsedForm"]["m_Name"], VR_BLIT)
        self.assertEqual(converted["stageCounts"], [3, 3])
        self.assertEqual(programs(converted, 4), programs(original, 4))
        first, fallback = converted["m_ParsedForm"]["m_SubShaders"]
        self.assertEqual(fallback, original["m_ParsedForm"]["m_SubShaders"][1])
        direct, = first["m_Passes"]
        metal = programs(converted, 14)
        self.assertEqual(len(metal), 4)
        self.assertIn(b"render_target_array_index", metal[1])
        for stage, index, tag in (("progVertex", 1, 23), ("progFragment", 3, 24)):
            group, = (g for g in direct[stage]["m_PlayerSubPrograms"] if g)
            self.assertEqual(group[1]["m_GpuProgramType"], tag)
            self.assertEqual(group[1]["m_BlobIndex"], index)
            self.assertNotIn(b"DXBC", metal[index])

    def test_light_streaks_camera_target(self):
        tree = objects(BUILD / "staged", "resources.assets")[8668].read_typetree()
        self.assertEqual(tree["m_ParsedForm"]["m_Name"], "Hidden/SC Post Effects/Light Streaks")
        first = tree["m_ParsedForm"]["m_SubShaders"][0]["m_Passes"][0]
        fragment, = (p for g in first["progFragment"]["m_PlayerSubPrograms"]
                     for p in g if p["m_GpuProgramType"] == 24)
        code = programs(tree, 14)[fragment["m_BlobIndex"]]
        self.assertIn(b"float4 SV_Target0 [[ color(", code)
        self.assertIn(b"output.SV_Target0.w = u_xlat0.w;", code)


if __name__ == "__main__":
    unittest.main()
