"""Exercise a typed constant relocation with original synthetic pixel bytecode."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "vendor/metalport/tools"))
from dxbc_rdef import add_rdef
from metal_check import require_valid
from xlate_all import unpack

H2M = Path(os.environ.get("H2M", ROOT / ".build/graphics/bin/h2m"))


def pixel_shader():
    # Read a mixed swizzle, the registers on both sides, and the same register
    # in another constant buffer. Four outputs keep the four reads observable.
    reads = [(2, 1, "wzyw"), (2, 0, "xyzw"), (2, 2, "xyzw"), (5, 1, "wzyw")]
    signature = bytearray(struct.pack("<2I", len(reads), 8))
    name = 8 + len(reads) * 24
    words = [0x04000059, 0x00208e46, 2, 3, 0x04000059, 0x00208e46, 5, 3]  # dcl_constantbuffer
    for i in range(len(reads)):
        signature += struct.pack("<5I2B2x", name, i, 0, 3, i, 15, 0)
        words.extend((0x03000065, 0x001020f2, i))  # dcl_output oN.xyzw
    signature += b"SV_Target\0\0\0"
    for i, (slot, register, components) in enumerate(reads):
        swizzle = sum("xyzw".index(c) << (4 + 2 * n) for n, c in enumerate(components))
        words.extend((0x06000036, 0x001020f2, i, 0x00208006 | swizzle, slot, register))  # mov
    words.append(0x0100003e)  # ret
    code = struct.pack(f"<{len(words) + 2}I", 0x40, len(words) + 2, *words)
    osgn = b"OSGN" + struct.pack("<I", len(signature)) + signature
    shdr = b"SHDR" + struct.pack("<I", len(code)) + code
    header = struct.pack("<5I", 1, 40 + len(osgn) + len(shdr), 2, 40, 40 + len(osgn))
    return b"DXBC" + bytes(16) + header + osgn + shdr


@unittest.skipUnless(H2M.is_file() or "H2M" in os.environ, "Build h2m or set H2M")
class MetalLayoutTests(unittest.TestCase):
    def test_move_before_swizzle_preserves_other_registers_and_bindings(self):
        dxbc = add_rdef(pixel_shader(), {2: 5})
        result = subprocess.run([H2M, "-", "0x1020081", "--bindings", "2:1:3:4"],
                                input=dxbc, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        program = unpack(result.stdout)
        source = program.source.decode()
        self.assertIn("float4 cb2_data[5];", source)
        self.assertIn("output.SV_Target0 = float4(cb2.cb2_data[1].x, cb2.cb2_data[1].y, "
                      "cb2.cb2_data[1].z, cb2.cb2_data[4].x).wzyw;", source)
        self.assertIn("output.SV_Target1 = cb2.cb2_data[0];", source)
        self.assertIn("output.SV_Target2 = cb2.cb2_data[2];", source)
        self.assertIn("output.SV_Target3 = cb5.cb5_data[1].wzyw;", source)
        self.assertEqual(set(program.bindings), {(1, 2), (1, 5)})
        for (_, reg), slot in program.bindings.items():
            self.assertIn(f"constant cb{reg}_Type& cb{reg} [[ buffer({slot}) ]]", source)
        if os.environ.get("RUN_METAL_TESTS") == "1":
            require_valid([program.source])


if __name__ == "__main__":
    unittest.main()
