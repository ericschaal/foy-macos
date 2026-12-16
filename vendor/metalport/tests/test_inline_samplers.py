"""Round-trip synthetic inline and texture-bound samplers through the local compiler."""
from collections import Counter
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
import inject
from compute_shader.unityblob import VERSION, parse_params, parse_program, write_params, write_program
from dxbc_rdef import add_rdef, chunks, sampler_name
from metal_check import require_valid
from test_layout import fixture, stage
from test_metal_points import vertex_shader
from xlate_all import H2M, bytecode, compile_program


def pixel_shader(samples=((1, 0), (4, 3), (6, 7)), uv=(0.5, 0.5), lod=0):
    """Build sample_l instructions with independent D3D texture and sampler slots."""
    signature = struct.pack("<7I2B2x", 1, 8, 32, 0, 0, 3, 0, 15, 0) + b"SV_Target\0\0\0"
    u, v, level = struct.unpack("<3I", struct.pack("<3f", *uv, lod))
    words = []
    for _, slot in samples:
        words.extend((0x0300005A, 0x00106000, slot))  # dcl_sampler
    for reg, _ in samples:
        words.extend((0x04001858, 0x00107000, reg, 0x5555))  # dcl_resource_texture2d
    words.extend((0x03000065, 0x001020F2, 0))  # dcl_output o0.xyzw
    for reg, slot in samples:
        words.extend((0x0E000048, 0x001020F2, 0, 0x4002, u, v, 0, 0,
                      0x00107E46, reg, 0x00106000, slot, 0x4001, level))
    words.append(0x0100003E)
    code = struct.pack(f"<{len(words)+2}I", 0x40, len(words)+2, *words)
    osgn = b"OSGN" + struct.pack("<I", len(signature)) + signature
    shdr = b"SHDR" + struct.pack("<I", len(code)) + code
    header = struct.pack("<5I", 1, 40 + len(osgn) + len(shdr), 2, 40, 40 + len(osgn))
    dx = b"DXBC" + bytes(16) + header + osgn + shdr
    return write_program(dict(version=VERSION, type=17, stats=[0] * 4, keywords=[],
                              code=dx, sourceMap=0, channels=[], tail=b""))


def parameters(state):
    records = [dict(kind=4, index=3, extra=state, name=""),
               dict(kind=0, index=1, extra=-1, tex=4, name="First"),
               dict(kind=0, index=4, extra=-1, tex=4, name="Second")]
    return write_params(dict(version=VERSION, groups=[], bindings=records, tail=b""))


class SamplerReflectionTests(unittest.TestCase):
    def test_planner_exposes_distinct_inputs_before_native_translation(self):
        blob = pixel_shader(samples=((4, 3),))
        tree = fixture([blob, parameters(85), parameters(84)], stage(15),
                       stage(17, (0, 1), (0, 2), (0, 1)), ())
        tree["m_ParsedForm"]["m_SubShaders"][0]["m_Passes"][0]["m_ProgramMask"] = 6
        tree["stageCounts"] = [1]
        plan = inject.plan_shader(tree, Counter())
        self.assertEqual(len(plan.programs), 2)
        self.assertEqual({entry.program for entry in plan.programs.values()}, {blob})
        self.assertEqual({entry.samplers for entry in plan.programs.values()},
                         {((3, 85),), ((3, 84),)})
        self.assertEqual(tree["platforms"], [4])

    def test_reflection_preserves_instructions_and_disambiguates_identical_states(self):
        dx = bytecode(pixel_shader())
        rebuilt = chunks(add_rdef(dx, inline_samplers=((0, 85), (3, 85))))
        self.assertEqual(rebuilt[1:], chunks(dx))
        reflection = rebuilt[0][1]
        for name in (b"sampler_linear_clamp_s0", b"sampler_linear_clamp_s3", b"sampler_s7"):
            self.assertIn(name + b"\0", reflection)

    def test_independent_wrap_and_filter_fields(self):
        mixed = 2 | (1 << 2) | (2 << 4)
        self.assertEqual(sampler_name(5, mixed), "sampler_trilinear_clampu_mirrorv_repeatw_s5")
        self.assertEqual(sampler_name(1, 0x155), "sampler_linear_clamp_compare_s1")

    def test_reject_ambiguous_registers_and_unsupported_modes(self):
        dx = bytecode(pixel_shader())
        for entries in (((1, 85),), ((3, 85), (3, 84)), ((0, 0x155),), ((0, 3),),
                        ((0, 12),), ((0, 512),), ((0, -1),)):
            with self.subTest(entries=entries), self.assertRaises(ValueError):
                add_rdef(dx, inline_samplers=entries)
        table = parse_params(parameters(85))
        table["bindings"][1]["extra"] = 3
        with self.assertRaisesRegex(ValueError, "overlap"):
            inject.sampler_variants([write_params(table)], {0: [1]})


@unittest.skipUnless(H2M.is_file(), "Build the local graphics compiler")
class MetalSamplerTests(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("RUN_METAL_TESTS") == "1", "Enable offscreen Metal draws")
    def test_filter_and_address_modes_without_runtime_samplers(self):
        # A two-by-two RG texture ramp and a blue mip distinguish spatial
        # interpolation, address modes and mip interpolation independently.
        clamp = (1 << 2) | (1 << 4) | (1 << 6)
        cases = [
            ("point", clamp, (.375, .625), 0, (0, 255, 0, 255)),
            ("bilinear", clamp | 1, (.375, .625), 0, (64, 191, 0, 255)),
            ("clamp", clamp | 1, (1.25, -.25), 0, (255, 0, 0, 255)),
            ("repeat", 1, (1.25, -.25), 0, (0, 255, 0, 255)),
            ("mirror", (clamp << 1) | 1, (1.75, 1.25), 0, (0, 255, 0, 255)),
            ("clamp_u_repeat_v", (1 << 2) | 1, (1.25, -.25), 0, (255, 255, 0, 255)),
            ("trilinear", clamp | 2, (.25, .25), .25, (0, 0, 64, 255)),
        ]
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            probe = root / "sampler_readback"
            subprocess.run(["clang", "-fobjc-arc", "-framework", "Foundation", "-framework", "Metal",
                            HERE / "sampler_readback.m", "-o", probe], check=True, timeout=60)
            vertex = root / "vertex.metal"
            vertex.write_bytes(compile_program(vertex_shader()).source)
            paths = []
            for name, state, uv, lod, _ in cases:
                dx = pixel_shader(((2, 3),), uv, lod)
                program = compile_program(dx, inline_samplers=((3, state),))
                self.assertEqual(program.bindings, {(0, 2): 0}, name)
                path = root / (name + ".metal")
                path.write_bytes(program.source)
                paths.append(path)
            run = subprocess.run([probe, vertex, *paths], check=True, stdout=subprocess.PIPE, timeout=60)
            self.assertEqual(len(run.stdout), 4 * len(cases))
            for case, rgba in zip(cases, struct.iter_unpack("4B", run.stdout), strict=True):
                with self.subTest(mode=case[0]):
                    for actual, expected in zip(rgba, case[-1], strict=True):
                        self.assertAlmostEqual(actual, expected, delta=1)

    def test_cache_distinguishes_state_and_preserves_dynamic_sampler(self):
        shader = pixel_shader()
        linear = compile_program(shader, inline_samplers=((0, 85), (3, 85)))
        point = compile_program(shader, inline_samplers=((0, 1), (3, 84)))
        self.assertNotEqual(linear.source, point.source)
        self.assertEqual(linear, compile_program(shader, inline_samplers=((3, 85), (0, 85))))
        for program in (linear, point):
            self.assertEqual(program.source.count(b"constexpr sampler "), 2)
            self.assertEqual({reg: slot for (kind, reg), slot in program.bindings.items()
                              if kind == 4}, {7: 0})
            self.assertIn(b"tex6.sample(sampler_s7,", program.source)
        self.assertIn(b"sampler_linear_repeat_s0(filter::linear,mip_filter::nearest,address::repeat)", point.source)
        self.assertIn(b"sampler_point_clamp_s3(filter::nearest,address::clamp_to_edge)", point.source)
        self.assertIn(b"tex4.sample(sampler_point_clamp_s3,", point.source)
        self.assertIn(b"tex1.sample(sampler_linear_clamp_s0,", linear.source)
        self.assertIn(b"tex4.sample(sampler_linear_clamp_s3,", linear.source)
        if os.environ.get("RUN_METAL_TESTS") == "1":
            require_valid([linear.source, point.source])

    def test_shared_shader_can_have_different_sampler_states_per_variant(self):
        # Reuse a single program with distinct sampler tables. Retain the
        # shared s0 descriptor and the independent texture-to-s7 association.
        fragment = stage(17, (0, 1), (0, 2), (0, 1))
        shared = fragment["m_CommonParameters"]
        shared["m_Samplers"] = [dict(m_BindPoint=0, m_Sampler=85)]
        shared["m_TextureParams"] = [dict(m_NameIndex=0, m_Index=6, m_SamplerIndex=7,
                                          m_Dim=2, m_MultiSampled=0)]
        blobs = [pixel_shader(), parameters(85), parameters(84)]
        tree = fixture(blobs, stage(15), fragment, ("Dynamic",))
        tree["m_ParsedForm"]["m_SubShaders"][0]["m_Passes"][0]["m_ProgramMask"] = 6
        tree["stageCounts"] = [1]
        checked = []
        inject.patch_shader(tree, Counter(), validate=checked.extend)
        self.assertEqual(len(checked), 2)
        original, _ = inject.read_subs(tree, 0, bytes(tree["compressedBlob"]))
        metal, _ = inject.read_subs(tree, 1, bytes(tree["compressedBlob"]))
        self.assertEqual(original[:len(blobs)], blobs)
        self.assertEqual(shared["m_Samplers"], [])
        self.assertEqual(shared["m_TextureParams"], [])
        entries, = fragment["m_PlayerSubPrograms"]
        indices, = fragment["m_ParameterBlobIndices"]
        self.assertEqual([e["m_BlobIndex"] for e in entries[:3]], [0, 0, 0])
        ids = [e["m_BlobIndex"] for e in entries[3:]]
        self.assertEqual(ids[0], ids[2])
        self.assertNotEqual(ids[0], ids[1])
        for i, state in enumerate((85, 84, 85)):
            d3d = parse_params(original[indices[i]])["bindings"]
            self.assertEqual({b["index"]: b["extra"] for b in d3d if b["kind"] == 4}, {0: 85, 3: state})
            active = parse_params(metal[indices[i + 3]])["bindings"]
            self.assertFalse(any(b["kind"] == 4 for b in active))
            self.assertEqual({b["name"]: b["extra"] for b in active}, {"First": -1, "Second": -1, "Dynamic": 0})
            code = parse_program(metal[ids[i]])["code"]
            self.assertIn(f"constexpr sampler {sampler_name(3, state)}(".encode(), code)
            self.assertIn(b"sampler_s7 [[ sampler (0) ]]", code)


if __name__ == "__main__":
    unittest.main()
