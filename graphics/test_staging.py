"""Integration checks against the local game and its staged shader files."""
import json
import math
import re
import unittest
from collections import Counter

from translate import BUILD, DATA, VR_BLIT
import UnityPy
import bindings
import compute_support
import inject
from compute_shader.rdef import params_from_common, merge
from compute_shader.unityblob import parse_params, parse_program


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

    def test_crest_constants(self):
        moved = Counter()
        targets = {"globalgamemanagers.assets": (6, 11), "resources.assets": (8648,),
                   "sharedassets5.assets": (637,)}
        for path, ids in targets.items():
            assets = objects(BUILD / "staged", path)
            for pid in ids:
                tree = assets[pid].read_typetree()
                old, new = programs(tree, 4), programs(tree, 14)
                for render_pass, stage in bindings.pass_stages(tree):
                    names = {i: n for n, i in render_pass["m_NameIndices"]}
                    common = params_from_common(stage["m_CommonParameters"], names)
                    entries = list(bindings.entries(stage))
                    windows = [(e, t[i]) for e, t, i in entries if e["m_GpuProgramType"] in (15, 16, 17, 18)]
                    metal = [(e, t[i]) for e, t, i in entries if e["m_GpuProgramType"] in (23, 24)]
                    for (src, a), (dst, b) in zip(windows, metal, strict=True):
                        self.assertEqual(src["m_BlobIndex"], dst["m_BlobIndex"])
                        before = merge(common, parse_params(old[a]))
                        after = merge(common, parse_params(new[b]))
                        code = parse_program(new[dst["m_BlobIndex"]])["code"]
                        for orig, group in zip(before["groups"], after["groups"], strict=True):
                            name = group["name"]
                            if name.startswith("Unity"):
                                self.assertEqual(orig, group)
                            if name not in bindings.CREST_BUFFERS:
                                continue
                            self.assertFalse(bindings.shared_collisions(group, {}))
                            for p, q in zip(orig["params"], group["params"], strict=True):
                                if p == q:
                                    continue
                                self.assertEqual(dict(p, index=q["index"]), q)
                                self.assertEqual(q["index"] % 16, 0)
                                self.assertLess(q["index"], group["size"])
                                slot, = (r["index"] for r in after["bindings"]
                                         if r["kind"] == 1 and r["name"] == name)
                                read = f"cb{slot}.cb{slot}_data[{q['index'] // 16}].x".encode()
                                self.assertIn(read, code)
                                moved[q["name"]] += 1
        self.assertEqual(moved, {"_CrestTime": 13, "_SubSurfaceBase": 13, "_Specular": 6,
                                 "_RefractionStrength": 6, "_SimDeltaTime": 2})


if __name__ == "__main__":
    unittest.main()
