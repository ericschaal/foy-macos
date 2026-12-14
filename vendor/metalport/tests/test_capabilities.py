"""Pass selection depends on compiled interfaces, independent of asset identity."""
from collections import Counter
from copy import deepcopy
from pathlib import Path
import struct
import sys
import unittest

import lz4.block
import UnityPy

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from paths import DATA_NAME, get_game

BUILTIN = get_game() / DATA_NAME / "Resources/unity_builtin_extra"
sys.path.insert(0, str(ROOT / "vendor/metalport/tools"))
import capabilities
import inject
from xlate_all import H2M


def signature(fields):
    strings = bytearray()
    result = bytearray(struct.pack("<2I", len(fields), 8))
    for i, (name, system, width) in enumerate(fields):
        offset = 8 + len(fields) * 24 + len(strings)
        strings.extend(name + b"\0")
        kind = 1 if system == 4 else 3
        result.extend(struct.pack("<6I", offset, 0, system, kind, i, (1 << width) - 1))
    result.extend(strings)
    return result + bytes(-len(result) % 4)


def blob(kind, inputs, outputs):
    # Signature-only fixtures exercise selection without invoking a compiler.
    before, after = signature(inputs), signature(outputs)
    sections = (b"ISGN" + struct.pack("<I", len(before)) + before
                + b"OSGN" + struct.pack("<I", len(after)) + after)
    header = struct.pack("<5I", 1, 40 + len(sections), 2, 40, 48 + len(before))
    return struct.pack("<II", 202012090, kind) + b"DXBC" + bytes(16) + header + sections


def stage(kind, index):
    entry = dict(m_GpuProgramType=kind, m_BlobIndex=index, m_KeywordIndices=[])
    return dict(m_PlayerSubPrograms=[[entry]] if kind else [])


def fixture():
    position = [(b"POSITION", 0, 3)]
    raster = [(b"SV_Position", 1, 4), (b"TEXCOORD", 0, 2)]
    layered = raster + [(b"SV_RenderTargetArrayIndex", 4, 1)]
    color = [(b"SV_Target", 0, 4)]
    # Noncontiguous blob indices. Both passes share the same pixel program.
    blobs = [blob(19, raster, layered), blob(17, layered, color),
             blob(15, position, raster), blob(16, position, layered)]
    base = dict(m_State={}, m_Tags={}, m_Name="copy", m_UseName="", m_TextureName="", m_Type=0)
    fallback = dict(base, m_ProgramMask=14, progVertex=stage(15, 2),
                    progGeometry=stage(19, 0), progFragment=stage(17, 1))
    direct = dict(base, m_ProgramMask=6, progVertex=stage(16, 3),
                  progGeometry=stage(None, None), progFragment=stage(17, 1))
    subs = [dict(m_Tags={}, m_LOD=0, m_Passes=[p]) for p in (fallback, direct)]
    return dict(m_ParsedForm=dict(m_Name="Renamed", m_SubShaders=subs)), blobs


class CapabilityTests(unittest.TestCase):
    def test_equivalent_layer_route_keeps_shared_fragment(self):
        tree, blobs = fixture()
        selected = capabilities.select(tree, blobs)
        self.assertEqual(selected.skipped_programs, {0, 2})
        self.assertEqual(selected.layer_programs, {3})
        self.assertEqual(selected.alternatives, [{"geometry": [0, 0], "vertex_layer": [1, 0]}])

    def test_missing_layer_or_unrelated_pass_cannot_replace_geometry(self):
        for reason in ("output", "state", "keyword", "tier", "missing", "multipass", "hull"):
            tree, blobs = fixture()
            subs = tree["m_ParsedForm"]["m_SubShaders"]
            direct = subs[1]["m_Passes"][0]
            if reason == "output":
                direct["progVertex"] = stage(15, 2)
            elif reason == "state":
                direct["m_State"] = {"ZWrite": 1}
            elif reason == "keyword":
                direct["progFragment"]["m_PlayerSubPrograms"][0][0]["m_KeywordIndices"] = [3]
            elif reason == "tier":
                direct["progVertex"]["m_PlayerSubPrograms"].insert(0, [])
            elif reason == "missing":
                subs.pop()
            elif reason == "multipass":
                subs[0]["m_Passes"].append(deepcopy(subs[0]["m_Passes"][0]))
            else:
                subs[0]["m_Passes"][0]["m_ProgramMask"] |= 16
            with self.subTest(reason=reason), self.assertRaises(ValueError):
                capabilities.select(tree, blobs)

    @unittest.skipUnless(BUILTIN.is_file() and H2M.is_file(), "Local data and compiler required")
    def test_renamed_real_shader_preserves_fallback_and_converts_unrelated_pass(self):
        path = BUILTIN
        trees = (obj.read_typetree() for obj in UnityPy.load(str(path)).file.objects.values()
                 if obj.type.name == "Shader")
        tree = next(t for t in trees if capabilities.select(t).alternatives)
        tree["m_ParsedForm"]["m_Name"] = "Example/Unknown"
        subs = tree["m_ParsedForm"]["m_SubShaders"]
        subs.reverse()
        match, = capabilities.select(tree).alternatives
        si, pi = match["geometry"]
        alt, other = match["vertex_layer"]
        unrelated = deepcopy(subs[alt]["m_Passes"][other])
        unrelated["m_Name"] = "Additional pass"
        subs[si]["m_Passes"].append(unrelated)
        # Reverse the actual program table and all references, including the
        # geometry pass. Metal must build its own compact table from these IDs.
        original, _ = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
        last = len(original) - 1
        for s in subs:
            for p in s["m_Passes"]:
                for kind in ("progVertex", "progFragment", "progGeometry"):
                    for entries, indices in zip(p[kind]["m_PlayerSubPrograms"], p[kind]["m_ParameterBlobIndices"],
                                                strict=True):
                        for item in entries:
                            item["m_BlobIndex"] = last - item["m_BlobIndex"]
                        indices[:] = [last - i for i in indices]
        raw, = inject.pack_chunks(original[::-1], False)
        data = lz4.block.compress(raw, store_size=False)
        tree.update(compressedBlob=data, offsets=[[0]], compressedLengths=[[len(data)]],
                    decompressedLengths=[[len(raw)]])
        fallback = deepcopy(subs[si]["m_Passes"][pi])
        stats, checked = Counter(), []
        inject.patch_shader(tree, stats, validate=checked.extend)
        self.assertEqual(stats["entries_added"], 4)
        self.assertEqual(len(checked), 2)
        self.assertEqual(subs[si]["m_Passes"][pi], fallback)
        self.assertEqual(inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))[0], original[::-1])
        metal, _ = inject.read_subs(tree, 1, bytes(tree["compressedBlob"]))
        self.assertTrue(all(b"DXBC" not in p for p in metal))
        for p in (subs[alt]["m_Passes"][other], unrelated):
            for stage_name, tag in (("progVertex", 23), ("progFragment", 24)):
                entry, = (e for g in p[stage_name]["m_PlayerSubPrograms"] for e in g if e["m_GpuProgramType"] == tag)
                self.assertEqual(struct.unpack_from("<I", metal[entry["m_BlobIndex"]], 4)[0], tag)


if __name__ == "__main__":
    unittest.main()
