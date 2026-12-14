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


def reader(kind=3, mask=15, offset=0, stride=16):
    """Fetch a masked element from structured t1 using the bits of cb0.x."""
    data = {b"ISGN": signature([]), b"OSGN": signature([(b"SV_Target", 0, kind, mask, 0)])}
    target = 0x00102002 | (mask << 4)
    return storage.compiler_input(data, 0x50, [
        FLAGS, (0x04000059, 0x00208e46, 0, 1),
        (0x040000a2, 0x00107000, 1, stride),
        (0x03000065, target, 0),
        (0x0a0000a7, target, 0, 0x0020800a, 0, 0, 0x4001, offset, 0x00107e46, 1), RET])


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

    @unittest.skipUnless(H2M.is_file(), "Build the Metal compiler first")
    def test_typed_zero_for_scalar_and_masked_reads(self):
        for kind, mask, offset, result in [(2, 1, 16, "int"), (1, 3, 8, "uint2"), (3, 5, 4, "float2")]:
            with self.subTest(result=result):
                source = compile_program(reader(kind, mask, offset, 32)).source.decode()
                write, = (line for line in source.splitlines() if "output.SV_Target0" in line)
                guard, read = write.split(" ? ")
                self.assertIn("uint(", guard)
                self.assertIn(" < 0x08000000u", guard)
                self.assertNotIn("buf1[", guard)
                self.assertTrue(read.endswith(f" : {result}(0);"))
                for lane in range(4):
                    self.assertEqual(f".value[({offset:#x} >> 2) + {lane}]" in read, bool(mask & (1 << lane)))

    @unittest.skipUnless(os.environ.get("RUN_METAL_TESTS") == "1", "Optional Metal draw")
    def test_structured_reads_and_writes_with_and_without_depth_pass(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            exe = root / "storage_readback"
            subprocess.run(["clang++", "-std=c++17", "-fobjc-arc", "-framework", "Metal",
                            "-framework", "Foundation", HERE / "storage_readback.mm", "-o", exe],
                           check=True)
            paths = [root / "vertex.metal", root / "fragment.metal"]
            vertex, writer = storage.lower_pair(*synthetic())
            paths[0].write_bytes(compile_program(vertex).source)
            from compatibility.metal_log import ENVIRONMENT, Validation
            env = dict(os.environ, **ENVIRONMENT)
            for mode, code, words in (("read", reader(), 0), ("write", writer, 64)):
                paths[1].write_bytes(compile_program(code).source)
                run = subprocess.run([exe, *paths, mode], capture_output=True, timeout=60, env=env)
                self.assertEqual(run.returncode, 0, run.stderr)
                validation = Validation()
                for line in run.stderr.decode(errors="replace").splitlines():
                    validation.receive(line)
                self.assertTrue(validation.active(), run.stderr)
                self.assertFalse(validation.counts, run.stderr)
                self.assertEqual(json.loads(run.stdout),
                                 dict(cases=40, passed=40, words=words, guards=5440 - words))
