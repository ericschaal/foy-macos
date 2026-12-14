"""Verify point output reflection and Unity's serialized Metal function flags."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "vendor/metalport/tools"))
from compute_shader.unityblob import VERSION, parse_program, write_program
from dxbc_rdef import add_rdef
from metal_check import require_valid
from metalsub import build_metal_sub, entry_name, named_source, prefix
from xlate_all import unpack

H2M = Path(os.environ.get("H2M", ROOT / ".build/graphics/bin/h2m"))


def signature(fields):
    strings = bytearray()
    result = bytearray(struct.pack("<2I", len(fields), 8))
    for slot, (semantic, system, kind, mask, used) in enumerate(fields):
        offset = 8 + 24 * len(fields) + len(strings)
        strings.extend(semantic + b"\0")
        result.extend(struct.pack("<5I2B2x", offset, 0, system, kind, slot, mask, used))
    return result + strings + bytes(-len(strings) % 4)


def vertex_shader(vertex_input=None, extra_output=None):
    """Construct independent SM5 vertex programs, including an explicit size of 3.5."""
    inputs = []
    outputs = [(b"SV_Position", 1, 3, 15, 0)]
    words = []
    if vertex_input == "mesh":
        inputs.append((b"POSITION", 0, 3, 15, 15))
        words.extend((0x0300005F, 0x001010F2, 0))  # dcl_input v0.xyzw
    elif vertex_input == "id":
        inputs.append((b"SV_VertexID", 6, 1, 1, 1))
        words.extend((0x04000060, 0x00101012, 0, 6))  # dcl_input_sgv v0.x, vertexID
    words.extend((0x04000067, 0x001020F2, 0, 1))  # dcl_output_siv o0.xyzw, position
    if extra_output:
        outputs.append((extra_output, 0, 3, 1, 14))
        words.extend((0x03000065, 0x00102012, 1))  # dcl_output o1.x
    if vertex_input == "mesh":
        words.extend((0x05000036, 0x001020F2, 0, 0x00101E46, 0))  # mov o0, v0
    else:
        words.extend((0x08000036, 0x001020F2, 0, 0x4002, 0, 0, 0, 0x3F800000))
    if extra_output:
        words.extend((0x05000036, 0x00102012, 1, 0x4001, 0x40600000))
    words.append(0x0100003E)  # ret
    code = struct.pack(f"<{len(words) + 2}I", 0x10050, len(words) + 2, *words)
    chunks = [(b"ISGN", signature(inputs)), (b"OSGN", signature(outputs)), (b"SHEX", code)]
    offsets, data = [], bytearray()
    for tag, payload in chunks:
        offsets.append(44 + len(data))
        data.extend(tag + struct.pack("<I", len(payload)) + payload)
    return b"DXBC" + bytes(16) + struct.pack("<6I", 1, 44 + len(data), 3, *offsets) + data


class PointMetadataTests(unittest.TestCase):
    def test_inverted_flag_is_independent_of_instancing(self):
        for source, original in ((b"", 37), (b"[[ instance_id ]]", 39)):
            self.assertEqual(struct.unpack_from("<I", prefix(source, point_size=False), 36)[0], original)
            self.assertEqual(struct.unpack_from("<I", prefix(source, point_size=True), 36)[0], original - 1)

    def test_old_reflection_cannot_silently_hide_point_output(self):
        with self.assertRaises(ValueError):
            unpack(b"[]\nxlatMtlMain")

    def test_graphics_symbols_identify_stage_and_exact_body(self):
        body = b"vertex float4 xlatMtlMain() { return float4(1); }"
        named = named_source(body, True)
        name = entry_name(named, True)
        self.assertRegex(name, rb"^v[0-9a-f]{10}$")
        self.assertEqual(named, named_source(body, True))
        self.assertEqual(named.partition(b"\n")[2], body)
        for data, vertex in [(named, False), (named + b"\n", True)]:
            with self.assertRaises(ValueError):
                entry_name(data, vertex)
        with self.assertRaises(ValueError):
            named_source(named, True)


@unittest.skipUnless(H2M.is_file() or "H2M" in os.environ, "Build h2m or set H2M")
class MetalPointTests(unittest.TestCase):
    def translate(self, **args):
        code = vertex_shader(**args)
        result = subprocess.run([H2M, "-", "0x1020081", "--bindings"], input=add_rdef(code),
                                capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        program = unpack(result.stdout)
        if os.environ.get("RUN_METAL_TESTS") == "1":
            require_valid([program.source])
        original = write_program(dict(version=VERSION, type=16, stats=[0] * 4, keywords=[],
                                      code=code, sourceMap=0, channels=[], tail=b""))
        packed = build_metal_sub(original, program.source, point_size=program.point_size)
        named = named_source(program.source, True)
        if os.environ.get("RUN_METAL_TESTS") == "1":
            require_valid([named])
        symbolic = build_metal_sub(original, named, point_size=program.point_size)
        data = parse_program(symbolic)["code"]
        self.assertEqual(data[48:60], entry_name(named, True) + b"\0")
        self.assertEqual(data[60:-1], named)
        body = parse_program(packed)["code"]
        self.assertEqual(program.point_size, not (struct.unpack_from("<I", body, 36)[0] & 1))
        self.assertEqual(body[60:-1], program.source)
        self.assertEqual(program.point_size, b"[[ point_size ]]" in program.source)
        return program.source

    def test_inputless_position_only_defaults_to_one_pixel(self):
        source = self.translate()
        self.assertEqual(source.count(b"[[ point_size ]]"), 1)
        self.assertIn(b"output.mtl_PointSize = 1.0;", source)

    def test_explicit_point_size_wins(self):
        source = self.translate(extra_output=b"PSIZE")
        self.assertEqual(source.count(b"[[ point_size ]]"), 1)
        self.assertIn(b"output.PSIZE0 = 3.5;", source)
        self.assertNotIn(b"mtl_PointSize", source)

    def test_ordinary_vertex_inputs_or_varyings_keep_the_original_interface(self):
        for config in (dict(vertex_input="mesh"), dict(vertex_input="id"), dict(extra_output=b"TEXCOORD")):
            with self.subTest(**config):
                self.assertNotIn(b"point_size", self.translate(**config))


if __name__ == "__main__":
    unittest.main()
