"""Synthetic SM5 random write programs. No game data required."""
from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
import inject
import point_storage as storage
from compute_shader.unityblob import VERSION, parse_params, parse_program, write_program
from dxbc_rdef import chunks
from test_layout import fixture, group, params, stage
from test_metal_points import signature
from xlate_all import compile_program, H2M

FLAGS = (0x0100086a,)
RET = (0x0100003e,)
ONE = 0x3f800000


def synthetic(slot=3, *, counter=False, extra=(), position=(0, 0, 0, ONE)):
    """Write all 16 bytes from cb0 into the record indexed by its first word."""
    data = {b"ISGN": signature([]), b"OSGN": signature([(b"SV_Position", 1, 3, 15, 0)])}
    vertex = storage.compiler_input(data, 0x10050, [
        FLAGS, (0x04000059, 0x00208e46, 0, 1),
        (0x0400009e | (0x800000 if counter else 0), 0x0011e000, slot, 16),
        (0x04000067, 0x001020f2, 0, 1),
        *extra,
        (0x0b0000a8, 0x0011e0f2, slot, 0x0020800a, 0, 0, 0x4001, 0, 0x00208e46, 0, 0),
        (0x08000036, 0x001020f2, 0, 0x4002, *position), RET])
    data[b"OSGN"] = signature([(b"SV_Target", 0, 3, 15, 0)])
    fragment = storage.compiler_input(data, 0x50, [
        FLAGS, (0x03000065, 0x001020f2, 0),
        (0x08000036, 0x001020f2, 0, 0x4002, ONE, 0, 0, ONE), RET])
    return vertex, fragment


def container(program, kind):
    return write_program(dict(version=VERSION, type=kind, stats=[0] * 4, keywords=[],
                              code=program, sourceMap=0, channels=[], tail=b""))


def shader():
    v, f = synthetic()
    blobs = [container(v, 16), container(f, 18),
             params((None, group("", size=0)), (None, group("Upload", size=16))),
             params((None, group("", size=0)))]
    vs = stage(16, (0, 2))
    ps = stage(18, (1, 3))
    shared = vs["m_CommonParameters"]
    shared["m_ConstantBufferBindings"].append(dict(m_NameIndex=0, m_Index=0, m_ArraySize=1))
    vector = dict(m_NameIndex=1, m_Index=0, m_Dim=4, m_ArraySize=0, m_Type=1)
    shared["m_ConstantBuffers"].append(dict(m_NameIndex=0, m_Size=16, m_IsPartialCB=True,
        m_MatrixParams=[], m_VectorParams=[vector], m_StructParams=[]))
    tree = fixture(blobs, vs, ps, ("Upload", "Counters"))
    tree["stageCounts"] = [1]
    tree["m_ParsedForm"]["m_SubShaders"][0]["m_Passes"][0]["m_ProgramMask"] = 6
    return tree, blobs, ps


class StorageTests(unittest.TestCase):
    def test_move_only_the_store_and_its_inputs(self):
        vs, fs = synthetic()
        v, f = storage.lower_pair(vs, fs)
        self.assertTrue(storage.has_vertex_storage(vs))
        self.assertFalse(storage.has_vertex_storage(v))
        self.assertEqual(dict(chunks(v))[b"OSGN"], dict(chunks(vs))[b"OSGN"])
        self.assertEqual(dict(chunks(f))[b"OSGN"], dict(chunks(fs))[b"OSGN"])
        for program, model, stores in [(v, 0x10050, 0), (f, 0x50, 1)]:
            ops = storage.instructions(dict(chunks(program))[b"SHEX"], model)
            self.assertEqual(sum(storage.opcode(op) == storage.STORE_STRUCTURED for op in ops), stores)

    def test_reject_ambiguous_or_nonrepeatable_operations(self):
        for args in [dict(counter=True), dict(slot=8), dict(position=(0, 0, 0, 0)),
                     dict(position=(0, ONE, 0, ONE)), dict(extra=[(0x0100003e,)]),
                     dict(extra=[(0x010000b2,)]), dict(extra=[(0x0100005f,)])]:
            with self.subTest(args=args), self.assertRaises(ValueError):
                storage.lower_pair(*synthetic(**args))
        tree, blobs, ps = shader()
        ps["m_PlayerSubPrograms"][0][0]["m_KeywordIndices"] = [17]
        with self.assertRaisesRegex(ValueError, "pairing"):
            storage.plan(tree, blobs, {}, set())

    @unittest.skipUnless(H2M.is_file(), "Build the Metal compiler first")
    def test_variant_and_shared_constants_move_without_changing_d3d(self):
        tree, original, ps = shader()
        stats, checked = Counter(), []
        inject.patch_shader(tree, stats, validate=checked.extend)
        d3d, _ = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
        metal, _ = inject.read_subs(tree, 1, bytes(tree["compressedBlob"]))
        self.assertEqual(original, d3d)
        self.assertEqual(stats["point_storage_fragments"], 1)
        self.assertNotIn(b"buffer(", parse_program(metal[0])["code"])
        self.assertIn(b"uav3 [[ buffer(3) ]]", parse_program(metal[1])["code"])
        before, after = ps["m_ParameterBlobIndices"][0]
        self.assertEqual(parse_params(d3d[before])["bindings"], [])
        table = parse_params(metal[after])
        self.assertEqual(table["bindings"], [dict(name="Upload", kind=1, index=0, extra=1)])
        self.assertEqual(table["groups"][1]["params"][0]["name"], "Counters")
        self.assertEqual(table["groups"][1]["params"][0]["type"], 1)

    @unittest.skipUnless(os.environ.get("RUN_METAL_TESTS") == "1", "Optional Metal draw")
    def test_fragment_stores_with_and_without_depth_pass(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            exe = root / "storage_readback"
            subprocess.run(["clang++", "-std=c++17", "-fobjc-arc", "-framework", "Metal",
                            "-framework", "Foundation", HERE / "storage_readback.mm", "-o", exe],
                           check=True)
            paths = [root / "vertex.metal", root / "fragment.metal"]
            for path, code in zip(paths, storage.lower_pair(*synthetic()), strict=True):
                path.write_bytes(compile_program(code).source)
            env = dict(os.environ, MTL_DEBUG_LAYER="1", MTL_SHADER_VALIDATION="1",
                       MTL_SHADER_VALIDATION_REPORT_TO_STDERR="1")
            run = subprocess.run([exe, *paths], capture_output=True, timeout=60, env=env)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertNotIn(b"Invalid Metal usage", run.stderr)
            self.assertEqual(json.loads(run.stdout), dict(cases=16, passed=16, words=64, guards=2112))
