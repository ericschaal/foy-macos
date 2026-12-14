"""Exercise the Metal normal guard with synthetic SM5 vertex and pixel programs."""
import os
from pathlib import Path
import subprocess
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
from dxbc_rdef import add_rdef
from point_storage import compiler_input
from test_metal_points import signature

H2M = Path(os.environ.get("H2M", HERE.parents[2] / ".build/graphics/bin/h2m"))
MOV, MUL, RSQ, DP3 = 54, 56, 68, 16
INPUT, OUTPUT, TEMP = 1, 2, 0


def dst(slot, mask=15, kind=TEMP):
    return 0x00100002 | kind << 12 | mask << 4, slot


def src(slot, swizzle="xyzx", kind=TEMP):
    lanes = sum("xyzw".index(c) << (4 + 2*i) for i, c in enumerate(swizzle))
    return 0x00100006 | kind << 12 | lanes, slot


def op(opcode, *args):
    words = sum(args, ())
    return (opcode | (len(words)+1) << 24, *words)


def shader(rows, *, pixel=False, semantic=b"NORMAL"):
    inputs = signature([(semantic, 0, 3, 15, 15), (b"NORMAL_ALT", 0, 3, 15, 15)])
    target = (b"SV_Target", 0) if pixel else (b"SV_Position", 1)
    outputs = signature([(*target, 3, 15, 0)])
    program = [(0x04000059, 0x00208E46, 0, 16), (0x04000059, 0x00208E46, 1, 16)]
    for slot in (0, 1):
        program.append((0x03001062 if pixel else 0x0300005F, *dst(slot, kind=INPUT)))
    program.append((0x03000065, *dst(0, kind=OUTPUT)) if pixel else (0x04000067, *dst(0, kind=OUTPUT), 1))
    program += [(0x02000068, 4), op(MOV, dst(0, kind=OUTPUT), src(0, "xyzw", INPUT)),
                op(MOV, dst(0), src(0, "xyzw", INPUT)), *rows, (0x0100003E,)]
    return add_rdef(compiler_input({b"ISGN": inputs, b"OSGN": outputs}, 0x50 if pixel else 0x10050, program))


def transform_row(i, *, input_slot=0, cb=1, base=4, mask=None, swizzle="xyzx"):
    return op(DP3, dst(0, mask or 1 << i), src(input_slot, swizzle, INPUT), (0x00208246, cb, base+i))


def normalization(*, width=3, a=src(0, kind=INPUT), b=None, vector=None, mask=7, lane=0, flip=False):
    # dpN r2.c, a, b / rsq r3.c, r2.c / mul o0.mask, r3.cccc, vector
    dot = op(13 + width, dst(2, 1 << lane), a, b or a)
    inv = op(RSQ, dst(3, 1 << lane), (0x0010000A | lane << 4, 2))
    args = (src(3, "xyzw"[lane]*4), vector or a)
    return [dot, inv, op(MUL, dst(0, mask, OUTPUT), *(reversed(args) if flip else args))]


@unittest.skipUnless(H2M.is_file() or "H2M" in os.environ, "Build h2m or set H2M")
class NormalizationTests(unittest.TestCase):
    def check_guard(self, rows, guard, **options):
        process = subprocess.run([H2M, "-", "0x1020081"], input=shader(rows, **options),
                                 capture_output=True, timeout=30)
        self.assertEqual(process.returncode, 0, process.stderr)
        source = process.stdout.decode()
        self.assertEqual(source.count("rsqrt("), 1)
        if guard:
            self.assertRegex(source, r"rsqrt\(([\w.()]+) == 0\.0f \? 1\.0f : \1\)")
            self.assertIn(" = dot(", source)
            self.assertIn(" * ", source)
        else:
            self.assertRegex(source, r"rsqrt\([\w.()]+\)")
            self.assertNotIn(" == 0.0f ?", source)

    def test_direct_normal_uses_exact_effective_lanes(self):
        for case in (dict(), dict(width=2, mask=3), dict(width=4, a=src(0, "xyzw", INPUT), mask=15),
                     dict(a=src(0, "yzxy", INPUT), flip=True, lane=2),
                     dict(mask=13, vector=src(0, "xwyz", INPUT))):
            with self.subTest(**case):
                self.check_guard(normalization(**case), True)

    def test_transformed_normal_can_duplicate_a_measured_lane(self):
        # The fourth result carries another copy of normalized z.
        rows = [transform_row(i) for i in range(3)]
        chain = normalization(a=src(0), mask=15, vector=src(0, "xyzz"))
        self.check_guard(rows + chain, True)
        self.check_guard(rows + chain, False, semantic=b"TANGENT")
        for change in (dict(input_slot=1), dict(cb=0), dict(base=8), dict(swizzle="xzyx"), dict(mask=4)):
            with self.subTest(**change):
                self.check_guard([rows[0], transform_row(1, **change), rows[2], *chain], False)

    def test_transform_requires_all_three_unmodified_rows(self):
        rows = [transform_row(i) for i in range(3)]
        chain = normalization(a=src(0))
        overwrite = op(MOV, dst(0, 2), src(1, "xyzw", INPUT))
        self.check_guard([*rows, overwrite, *chain], False)
        self.check_guard([*rows, chain[0], overwrite, *chain[1:]], False)
        self.check_guard([*rows, *normalization(a=src(0), vector=src(0, "zyxx"))], False)
        self.check_guard([*rows, *normalization(a=src(0), flip=True, lane=3)], True)

    def test_unrelated_vectors_and_modified_operands_are_unchanged(self):
        neg = (0x80101246, 0x41, 0)  # -v0.xyzx
        for case in (dict(b=src(1, kind=INPUT)), dict(b=src(0, "xzyx", INPUT)), dict(b=neg),
                     dict(a=src(0, "xxyx", INPUT)), dict(a=src(0)), dict(vector=src(1, kind=INPUT)),
                     dict(mask=3), dict(mask=15, vector=src(0, "xyzw", INPUT))):
            with self.subTest(**case):
                self.check_guard(normalization(**case), False)
        self.check_guard(normalization(), False, semantic=b"POSITION")
        self.check_guard(normalization(), False, pixel=True)

    def test_control_and_scalar_uses_remain_intact(self):
        dot, inv, mul = normalization()
        self.check_guard([op(RSQ, dst(3, 1), src(0, "xxxx")), mul], False)
        self.check_guard([dot, inv, mul, op(MOV, dst(0, 8, OUTPUT), src(3, "xxxx"))], False)
        self.check_guard([dot, inv, op(MOV, dst(0), src(1, "xyzw", INPUT)), mul], False)
        for flag in (1 << 13, 1 << 19):  # saturate, precise
            self.check_guard([(dot[0] | flag, *dot[1:]), inv, mul], False)


if __name__ == "__main__":
    unittest.main()
