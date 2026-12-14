"""Synthetic SM5.0 reflection tests. No compiler or external disassembler required."""
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from compute_shader.compute import fixed_dxbc
from dxbc_rdef import add_rdef, chunks, parse_decls


TEMP_X = 0x00100012
UAV = 0x0011E000
SRV = 0x00107000
EXTENDED = 1 << 31


def inst(op, *words):
    return ((1 + len(words)) << 24 | op, *words)


def structured(slot, counter=False):
    return inst(0x9E | (0x800000 if counter else 0), UAV, slot, 16)


def program(*instructions, tag=b"SHEX"):
    words = [word for ins in instructions for word in ins]
    payload = struct.pack(f"<{2 + len(words)}I", 0x50050, 2 + len(words), *words)
    return (b"DXBC" + bytes(16) + struct.pack("<4I", 1, 44 + len(payload), 1, 36)
            + tag + struct.pack("<I", len(payload)) + payload)


def unity(dx, *slots):
    kv = {"code": dx, "cbVariantIndices": [], "cbs": [], "textures": [], "inBuffers": [],
          "outBuffers": [{"name": f"Output{s}", "bindPoint": s, "texDimension": -1} for s in slots],
          "builtinSamplers": []}
    return fixed_dxbc({"constantBuffers": []}, kv)


def resources(dx):
    rdef = dict(chunks(dx))[b"RDEF"]
    count, start = struct.unpack_from("<2I", rdef, 8)
    return [(kind, slot) for _, kind, _, _, _, slot, _, _ in
            struct.iter_unpack("<8I", rdef[start:start + 32*count])]


class CounterReflection(unittest.TestCase):
    def test_flag_only_and_unused_structured_uav(self):
        source = program(structured(1), structured(5, True))
        for result in (add_rdef(source), unity(source, 1, 5)):
            self.assertEqual(resources(result), [(6, 1), (11, 5)])

    def test_unflagged_alloc_consume_and_duplicate_uses(self):
        for tag in (b"SHDR", b"SHEX"):
            source = program(structured(0), structured(2), structured(5),
                             inst(0xB2, TEMP_X, 2, UAV, 5), inst(0xB3, TEMP_X, 5, UAV, 2),
                             inst(0xB2, TEMP_X, 0, UAV, 5), tag=tag)
            self.assertEqual(resources(add_rdef(source)), [(6, 0), (11, 2), (11, 5)])
            result = unity(source, 5, 0, 2)
            self.assertEqual(resources(result), [(11, 5), (6, 0), (11, 2)])
            self.assertEqual(chunks(result)[1:], chunks(source))

    def test_extensions_null_destination_and_indexable_temp(self):
        indexed = 0x00203012 | (3 << 25)  # x0[1 + r4.x]
        source = program(inst(0x9E | EXTENDED, 0, UAV | EXTENDED, 0, 3, 16),
                         structured(4), structured(5),
                         inst(0xB2 | EXTENDED, EXTENDED, 0, TEMP_X | EXTENDED, 1, 0,
                              UAV | EXTENDED, 0, 3),
                         inst(0xB3, 0xD000, UAV, 4),
                         inst(0xB2, indexed, 0, 1, TEMP_X, 4, UAV, 5))
        self.assertEqual(resources(unity(source, 3, 4, 5)), [(11, 3), (11, 4), (11, 5)])

    def test_skip_customdata_literals_and_unrelated_atomics(self):
        fake = inst(0xB2, TEMP_X, 0, UAV, 1)
        source = program(structured(1), (0x1835, 2 + len(fake), *fake),
                         inst(0x36, TEMP_X, 0, 0x4002, *fake[:4]),
                         inst(0xAD, UAV, 1, TEMP_X, 0, 0x4001, 1))
        self.assertEqual(resources(unity(source, 1)), [(6, 1)])

    def test_srv_in_same_slot_is_independent(self):
        dx = program(inst(0xA2, SRV, 2, 32), structured(2), inst(0xB2, TEMP_X, 0, UAV, 2))
        self.assertEqual(resources(add_rdef(dx)), [(5, 2), (11, 2)])

    def test_unmatched_raw_typed_and_duplicate_declarations(self):
        alloc = inst(0xB2, TEMP_X, 0, UAV, 2)
        for declaration in (structured(3), inst(0x9D, UAV, 2), inst(0x9C | 3 << 11, UAV, 2, 0x5555),
                            inst(0xA2, SRV, 2, 16)):
            with self.subTest(declaration=declaration), self.assertRaisesRegex(ValueError, "u2"):
                add_rdef(program(declaration, alloc))
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            add_rdef(program(structured(2), structured(2), alloc))

    def test_missing_and_duplicate_unity_bindings(self):
        dx = program(structured(3), inst(0xB2, TEMP_X, 0, UAV, 3))
        for slots in ((), (4,), (3, 3)):
            with self.subTest(slots=slots), self.assertRaisesRegex(ValueError, "Unity counter"):
                unity(dx, *slots)

    def test_reject_malformed_instruction_and_operand_boundaries(self):
        for broken in ((0,), (0x35,), (0x35, 1), (0x35, 12), (0x070000B2, TEMP_X, 0, UAV, 2),
                       inst(0x9E, UAV, 3), inst(0x9E, SRV, 3, 16),
                       inst(0xB2 | EXTENDED, EXTENDED), inst(0xB3, TEMP_X, 0, UAV),
                       inst(0xB2, UAV, 1, UAV, 2), inst(0xB2, TEMP_X, 0, SRV, 2),
                       inst(0xB2, TEMP_X, 0, UAV | 2 << 22, TEMP_X, 2),
                       inst(0xB2, TEMP_X, 0, UAV, 2, 0)):
            with self.subTest(broken=broken), self.assertRaises(ValueError):
                add_rdef(program(structured(2), broken))
        for stream in (b"", bytes(7), bytes(9), struct.pack("<2I", 0x50050, 9)):
            with self.subTest(stream=stream), self.assertRaises(ValueError):
                parse_decls(stream)


class RegisterMinimums(unittest.TestCase):
    def setUp(self):
        self.dx = program(inst(0x59, 0x00208E46, 1, 8), inst(0x59, 0x00208E46, 3, 4))

    def test_expand_size_variable_and_array_without_shrinking(self):
        result = add_rdef(self.dx, {1: 2, 3: 4096})
        self.assertEqual(chunks(result)[1:], chunks(self.dx))
        rd = dict(chunks(result))[b"RDEF"]
        count, start = struct.unpack_from("<2I", rd)
        self.assertEqual(count, 2)
        for i, size in enumerate((8, 4096)):
            _, _, var, cb_bytes, _, _ = struct.unpack_from("<6I", rd, start + i*24)
            var_bytes, _, desc = struct.unpack_from("<3I", rd, var + 8)
            elements, = struct.unpack_from("<H", rd, desc + 8)
            self.assertEqual((cb_bytes, var_bytes, elements), (16*size, 16*size, size))

    def test_no_remap_preserves_output_and_existing_reflection(self):
        reflected = add_rdef(self.dx)
        self.assertEqual(add_rdef(self.dx, {}), reflected)
        self.assertEqual(add_rdef(self.dx, {1: 4}), reflected)
        self.assertEqual(add_rdef(reflected, {}), reflected)
        with self.assertRaisesRegex(ValueError, "existing RDEF"):
            add_rdef(reflected, {1: 16})

    def test_invalid_minimum_or_missing_buffer(self):
        for minimum in ({2: 8}, {1: 4097}, {1: -1}, {1: 3.5}, {True: 8}, {1: True}, [3]):
            with self.subTest(minimum=minimum), self.assertRaises(ValueError):
                add_rdef(self.dx, minimum)


if __name__ == "__main__":
    unittest.main()
