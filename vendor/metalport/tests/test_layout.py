"""Synthetic layout tests and an optional read-only check of the local game."""
from collections import Counter
from copy import deepcopy
from pathlib import Path
import sys
import unittest

import lz4.block
import UnityPy

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT.parents[1]))
from paths import DATA_NAME, get_game

DATA = get_game() / DATA_NAME
sys.path.insert(0, str(ROOT / "tools"))
import inject
import layout
from compute_shader.rdef import params_from_common, merge
from compute_shader.unityblob import VERSION, parse_params, write_params


def field(name, offset, width, count=0):
    return dict(name=name, index=offset, type=0, rows=1, cols=width, isMatrix=0, arraySize=count)


def group(name, *fields, size=64):
    return dict(name=name, params=list(fields), size=size, structs=[])


def params(*buffers):
    return write_params(dict(version=VERSION, groups=[g for _, g in buffers],
                             bindings=[dict(name=g["name"], kind=1, index=i, extra=1)
                                       for i, g in buffers if i is not None], tail=b""))


def stage(kind, *entries):
    common = {key: [] for key in ("m_VectorParams", "m_MatrixParams", "m_ConstantBuffers",
              "m_ConstantBufferBindings", "m_BufferParams", "m_TextureParams", "m_UAVParams", "m_Samplers")}
    return dict(m_CommonParameters=common,
                m_PlayerSubPrograms=[[dict(m_BlobIndex=j, m_GpuProgramType=kind) for j, _ in entries]],
                m_ParameterBlobIndices=[[q for _, q in entries]])


def fixture(blobs, vertex, fragment=None, names=()):
    render_pass = dict(progVertex=vertex, progFragment=fragment or stage(17),
                       m_NameIndices=[(n, i) for i, n in enumerate(names)])
    chunk, = inject.pack_chunks(blobs, False)
    packed = lz4.block.compress(chunk, store_size=False)
    return dict(platforms=[4], offsets=[[0]], compressedLengths=[[len(packed)]],
                decompressedLengths=[[len(chunk)]], compressedBlob=packed,
                m_ParsedForm=dict(m_SubShaders=[dict(m_Passes=[render_pass])]))


def programs(tree):
    return inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))[0]


class LayoutTests(unittest.TestCase):
    def test_native_buffers_keep_their_layout(self):
        fields = [field("v", 0, 3), field("s", 12, 1)]
        raw = params((0, group("UnityPerCamera", *fields)), (1, group("UnityLighting", *fields)))
        tree = fixture([b"vertex", raw], stage(15, (0, 1)))
        before = deepcopy(tree)
        self.assertEqual(layout.prepare(tree, {}), ({}, {}))
        self.assertEqual(tree, before)

    def test_separate_slots_and_full_vector_write_footprint(self):
        # A float3 at 20 touches the start of register 2 as well. A second
        # stage reserves registers 3 and 4 for an array.
        original = params((1, group("$Globals", field("v", 0, 3), field("s", 12, 1))),
                          (6, group("Water", field("x", 0, 3), field("t", 12, 1), field("y", 20, 3))))
        companion = params((2, group("Water", field("waves", 48, 4, 2), size=80)))
        tree = fixture([b"vertex", original, b"pixel", companion], stage(15, (0, 1)), stage(17, (2, 3)))
        updates, reads = layout.prepare(tree, {})
        self.assertEqual(reads, {0: [(1, 0, 3, 1), (6, 0, 3, 5)]})
        self.assertEqual(programs(tree)[1], original)
        water = parse_params(updates[1])["groups"][1]
        self.assertEqual(water["params"][1]["index"], 80)
        self.assertEqual(water["size"], 96)

    def test_shared_fields_move_to_variant_tables_before_allocation(self):
        vertex = stage(16, (0, 1), (2, 1))
        cp = vertex["m_CommonParameters"]
        cp["m_ConstantBufferBindings"] = [dict(m_NameIndex=0, m_Index=4)]
        vector = dict(m_NameIndex=1, m_Index=0, m_ArraySize=0, m_Type=0, m_Dim=3)
        cp["m_ConstantBuffers"] = [dict(m_NameIndex=0, m_VectorParams=[vector], m_MatrixParams=[],
                                       m_StructParams=[], m_IsPartialCB=True, m_Size=32)]
        cp["m_BufferParams"] = [dict(m_NameIndex=2, m_Index=0)]
        cp["m_TextureParams"] = [dict(m_NameIndex=3, m_Index=1, m_SamplerIndex=2, m_Dim=2, m_MultiSampled=0)]
        raw = params((None, group("$Globals", field("gain", 12, 1), size=32)))
        tree = fixture([b"vertex a", raw, b"vertex b"], vertex, names=("$Globals", "tint", "positions", "image"))
        stats = Counter()
        updates, reads = layout.prepare(tree, stats)
        self.assertEqual(reads, {0: [(4, 0, 3, 1)], 2: [(4, 0, 3, 1)]})
        self.assertEqual(vertex["m_ParameterBlobIndices"], [[3, 3]])
        self.assertFalse(cp["m_BufferParams"] or cp["m_TextureParams"])
        self.assertEqual(stats["shared_resource_entries"], 2)
        self.assertEqual(stats["cbfix_scalars_moved"], 1)
        d3d = parse_params(programs(tree)[3])
        self.assertEqual([p["index"] for p in d3d["groups"][0]["params"]], [0, 12])
        self.assertEqual({(b["name"], b["index"]) for b in d3d["bindings"]}, {("positions", 0), ("image", 1)})
        self.assertEqual([p["index"] for p in parse_params(updates[3])["groups"][0]["params"]], [0, 16])

    def test_incompatible_program_reuse_is_rejected_without_mutating_the_tree(self):
        raw = params((0, group("Water", field("v", 0, 3), field("s", 12, 1))))
        vertex = stage(15, (0, 1), (0, 2))
        vertex["m_CommonParameters"]["m_BufferParams"] = [dict(m_NameIndex=0, m_Index=2)]
        tree = fixture([b"vertex", raw, params()], vertex, names=("positions",))
        before = deepcopy(tree)
        with self.assertRaisesRegex(ValueError, "Incompatible constant mappings"):
            layout.prepare(tree, {})
        self.assertEqual(tree, before)

    def test_duplicate_slot_is_rejected(self):
        raw = params((0, group("Water", field("v", 0, 3), field("s", 12, 1))),
                     (0, group("UnityPerCamera")))
        with self.assertRaisesRegex(ValueError, "ambiguous D3D slot"):
            layout.prepare(fixture([b"vertex", raw], stage(15, (0, 1))), {})

    @unittest.skipUnless(DATA.is_dir(), "Local Windows data is absent")
    def test_local_layouts(self):
        counts, stats = Counter(), Counter()
        for path in [*sorted(DATA.glob("*.assets")), DATA / "Resources/unity_builtin_extra"]:
            for obj in UnityPy.load(str(path)).file.objects.values():
                if obj.type.name != "Shader":
                    continue
                tree = obj.read_typetree()
                updates, reads = layout.prepare(tree, stats)
                counts["objects"] += 1
                if not updates:
                    self.assertFalse(reads)
                    continue
                d3d = programs(tree)
                for sub in tree["m_ParsedForm"]["m_SubShaders"]:
                    for render_pass in sub["m_Passes"]:
                        names = {i: n for n, i in render_pass["m_NameIndices"]}
                        for kind in ("progVertex", "progFragment"):
                            s = render_pass[kind]
                            common = params_from_common(s["m_CommonParameters"], names)
                            for shader, _, _, q in layout._entries(s):
                                before = merge(common, parse_params(d3d[q]))
                                after = merge(common, parse_params(updates.get(q, d3d[q])))
                                expected = []
                                for a, b in zip(before["groups"], after["groups"], strict=True):
                                    name = a["name"]
                                    if name.startswith("Unity"):
                                        self.assertEqual(a, b)
                                    self.assertFalse(layout._scalars(b["params"]))
                                    for old, new in zip(a["params"], b["params"], strict=True):
                                        if old == new:
                                            continue
                                        self.assertEqual(dict(old, index=new["index"]), new)
                                        self.assertEqual(new["index"] % 16, 0)
                                        slot, = (r["index"] for r in before["bindings"]
                                                 if r["kind"] == 1 and r["name"] == name)
                                        reg, lane = divmod(old["index"] // 4, 4)
                                        expected.append((slot, reg, lane, new["index"] // 16))
                                        counts[name] += 1
                                self.assertEqual(reads.get(shader, []), sorted(expected))
        self.assertEqual(counts, {"objects": 344, "$Globals": 1621, "CrestPerOceanInput": 2,
                                  "CrestInputsPerMaterial": 25, "CrestPerFrame": 13})
        self.assertEqual(stats["shared_resource_entries"], 55)


if __name__ == "__main__":
    unittest.main()
