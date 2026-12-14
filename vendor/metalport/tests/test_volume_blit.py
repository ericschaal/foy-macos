"""Synthetic masked volume composites and a read-only local game audit."""
from collections import Counter
from copy import deepcopy
import os
from pathlib import Path
import sys
import unittest

import UnityPy

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
import inject
from compute_shader.unityblob import parse_program
from dxbc_rdef import chunks
from metal_check import require_valid
from point_storage import compiler_input, instructions, opcode
from test_layout import DATA, fixture, params, programs, stage
from test_metal_points import signature
from test_point_storage import container
import volume_blit
from xlate_all import compile_program, H2M


UV = (b"TEXCOORD", 0, 3, 3, 3)
POSITION = (b"SV_Position", 1, 3, 15, 0)
TARGET = (b"SV_Target", 0, 3, 15, 0)
RET = (0x0100003e,)
DISCARD = (0x0304000d, 0x0010001a, 3)  # discard_nz r3.y


def state():
    def fixed(**items):
        return {key: dict(val=v, name="<noninit>") for key, v in items.items()}
    keep = fixed(**{"pass": 0, "fail": 0, "zFail": 0, "comp": 8})
    return dict(m_Tags={"tags": []}, rtSeparateBlend=False, lighting=False,
                stencilOp=keep, stencilOpFront=deepcopy(keep), stencilOpBack=deepcopy(keep),
                rtBlend0=fixed(srcBlend=1, destBlend=0, srcBlendAlpha=1, destBlendAlpha=0,
                               blendOp=0, blendOpAlpha=0, colMask=15),
                **fixed(zWrite=0, zTest=8, culling=0, alphaToMask=0))


def synthetic(*, condition=DISCARD, extra=(), uv=0x00101046, source=5, model=0x40,
              pixel_uv=0x00101046, volume_uv=0x00101046, alpha=0x3f800000, factor=0x00100ff6):
    """A two-dimensional cutout mask, a volume texture, and an RGBA image."""
    def code(ins, outs, rows, vertex=False):
        tag = b"SHDR" if model == 0x40 else b"SHEX"
        return compiler_input({b"ISGN": signature(ins), b"OSGN": signature(outs), tag: b""},
                              (0x10000 if vertex else 0) | model, rows)

    vertex = code([(b"POSITION", 0, 3, 15, 3), UV], [POSITION, (*UV[:-1], 12)], [
        (0x0300005f, 0x00101032, 0), (0x0300005f, 0x00101032, 1),
        (0x04000067, 0x001020f2, 0, 1), (0x03000065, 0x00102032, 1),
        (0x02000068, 1),
        (0x05000036, 0x00100032, 0, 0x00101046, 0),
        (0x08000036, 0x001000c2, 0, 0x4002, 0, 0, 0, 0x3f800000),
        (0x05000036, 0x001020f2, 0, 0x00100e46, 0),
        (0x05000036, 0x00102032, 1, uv, 1), RET], True)
    bindings = [("mask", 1, 6, 2), ("volume", 7, 2, 3), ("_MainTex", source, 4, 2)]
    fragment = code([POSITION, UV], [TARGET], [
        *((0x0300005a, 0x00106000, s) for _, _, s, _ in bindings),
        *((0x04001858 if d == 2 else 0x04002858, 0x00107000, t, 0x5555) for _, t, _, d in bindings),
        (0x03001062, 0x00101032, 1), (0x03000065, 0x001020f2, 0), (0x02000068, 4),
        (0x09000045, 0x001000f2, 3, 0x00101046, 1, 0x00107e46, 1, 0x00106000, 6),
        (0x07000031, 0x00100022, 3, 0x0010000a, 3, 0x4001, 0x3f000000),  # lt r3.y
        condition, *extra,
        # Reuse the predicate register. Its original y must have been saved.
        (0x05000036, 0x00100042, 3, 0x4001, 0x3f000000),
        (0x05000036, 0x00100032, 3, volume_uv, 1),
        (0x09000045, 0x001000f2, 0, 0x00100246, 3, 0x00107e46, 7, 0x00106000, 2),
        (0x09000045, 0x001000f2, 2, pixel_uv, 1, 0x00107e46, source, 0x00106000, 4),
        (0x09000032, 0x00102072, 0, 0x00100246, 2, factor, 0, 0x00100246, 0),
        (0x05000036, 0x00102082, 0, 0x4001, alpha), RET])
    vs = stage(15 if model == 0x40 else 16, (0, 2))
    ps = stage(17 if model == 0x40 else 18, (1, 3))
    ps["m_CommonParameters"]["m_TextureParams"] = [
        dict(m_NameIndex=i, m_Index=t, m_SamplerIndex=s, m_Dim=d, m_MultiSampled=False)
        for i, (_, t, s, d) in enumerate(bindings)]
    blobs = [container(vertex, vs["m_PlayerSubPrograms"][0][0]["m_GpuProgramType"]),
             container(fragment, ps["m_PlayerSubPrograms"][0][0]["m_GpuProgramType"]), params(), params()]
    tree = fixture(blobs, vs, ps, [name for name, *_ in bindings])
    tree["stageCounts"] = [1]
    form = tree["m_ParsedForm"]
    form.update(m_Name="Arbitrary fixture", m_PropInfo={"m_Props": [
        dict(m_Name="_MainTex", m_Type=4, m_DefTexture={"m_TexDim": 2})]})
    sub = form["m_SubShaders"][0]
    sub["m_Tags"] = {"tags": []}
    p = sub["m_Passes"][0]
    p.update(m_State=state(), m_Type=0, m_ProgramMask=6, m_HasInstancingVariant=False,
             m_HasProceduralInstancingVariant=False, m_UseName="", m_TextureName="", m_Tags={"tags": []})
    return tree


def proof(tree):
    return volume_blit.plan(tree, programs(tree))


def rows(dx, model):
    section = dict(chunks(dx))[b"SHDR" if model == 0x40 else b"SHEX"]
    return list(instructions(section, model))


class VolumeBlitTests(unittest.TestCase):
    def test_selects_entire_source_when_rejected_and_keeps_derivatives(self):
        for model in (0x40, 0x50):
            for nz in (True, False):
                condition = (0x0304000d if nz else 0x0300000d, *DISCARD[1:])
                tree = synthetic(condition=condition, source=11, model=model)
                before = deepcopy(tree)
                lowered = proof(tree)
                self.assertEqual(tree, before)
                self.assertEqual(set(lowered), {1})
                orig = rows(parse_program(programs(tree)[1])["code"], model)
                out = rows(lowered[1], model)
                self.assertEqual([r for r in out if opcode(r) == 69], [r for r in orig if opcode(r) == 69])
                self.assertEqual(out[orig.index(condition)], (0x05000036, 0x00100012, 4, *condition[1:]))
                self.assertFalse(any(opcode(r) in (13, 31) for r in out))  # no discard or branch
                self.assertEqual(out[-4][3:], orig[-3][3:])  # original RGB operations
                self.assertEqual(out[-3][3:], orig[-2][3:])  # original alpha
                self.assertEqual(out[-4][1:3], (0x00100072, 5))
                self.assertEqual(out[-3][1:3], (0x00100082, 5))
                self.assertEqual(out[-2], (0x09000037, 0x001020f2, 0, 0x00100006, 4,
                                           0x00100e46, 2 if nz else 5, 0x00100e46, 5 if nz else 2))

    def test_excludes_layered_tagged_and_partial_writes(self):
        cases = [
            lambda f, s, p: s["m_Passes"].append(deepcopy(p)),
            lambda f, s, p: f["m_PropInfo"]["m_Props"].append({"m_Name": "other"}),
            lambda f, s, p: s["m_Tags"]["tags"].append(("QUEUE", "Geometry")),
            lambda f, s, p: p.update(m_HasInstancingVariant=True),
            lambda f, s, p: p["m_State"]["zWrite"].update(val=1),
            lambda f, s, p: p["m_State"]["zTest"].update(name="dynamic"),
            lambda f, s, p: p["m_State"]["rtBlend0"]["destBlend"].update(val=1),
            lambda f, s, p: p["m_State"]["rtBlend0"]["colMask"].update(val=7),
            lambda f, s, p: p["m_State"]["stencilOpFront"]["pass"].update(val=2),
            lambda f, s, p: p["progFragment"]["m_PlayerSubPrograms"][0].append({"m_GpuProgramType": 15}),
            lambda f, s, p: p["progFragment"]["m_PlayerSubPrograms"][0][0].update(m_KeywordIndices=[0]),
            lambda f, s, p: p["progFragment"]["m_CommonParameters"]["m_TextureParams"][2].update(m_SamplerIndex=3),
            lambda f, s, p: p["progFragment"]["m_CommonParameters"]["m_TextureParams"][1].update(m_Dim=2),
        ]
        for n, change in enumerate(cases):
            with self.subTest(n=n):
                tree = synthetic()
                form = tree["m_ParsedForm"]
                sub = form["m_SubShaders"][0]
                change(form, sub, sub["m_Passes"][0])
                self.assertEqual(proof(tree), {})

    def test_excludes_modified_uv_alpha_and_control_flow(self):
        for opts in (dict(uv=0x00101016), dict(pixel_uv=0x00101016), dict(volume_uv=0x00101016), dict(source=1),
                     dict(alpha=0), dict(factor=0x00100006), dict(condition=(0x0304000d, 0x0010000a, 3)),
                     dict(extra=[DISCARD]), dict(extra=[RET]), dict(extra=[(0x0304001f, 0x0010001a, 3)]),
                     dict(extra=[(0x05000036, 0x00102012, 0, 0x4001, 0)])):
            with self.subTest(**opts):
                self.assertEqual(proof(synthetic(**opts)), {})


@unittest.skipUnless(H2M.is_file(), "Build the Metal compiler first")
class TranslationTests(unittest.TestCase):
    def check_translation(self, tree):
        original = programs(tree)
        ((index, lowered),) = proof(tree).items()
        before = compile_program(original[index])
        after = compile_program(lowered)
        stats, checked = Counter(), []
        inject.patch_shader(tree, stats, validate=checked.extend)
        self.assertEqual(stats["preserved_blit_fragments"], 1)
        self.assertEqual(programs(tree), original)
        metal, _ = inject.read_subs(tree, 1, bytes(tree["compressedBlob"]))
        source = parse_program(metal[index])["code"][60:-1]
        self.assertIn(source, checked)
        self.assertEqual(source, after.source)
        self.assertEqual(before.bindings, after.bindings)
        for i, sub in enumerate(original):
            if i != index:
                # The only other program is a vertex. Parameter tables have
                # to survive the lowering with the same reflected bindings.
                if b"DXBC" in sub:
                    self.assertEqual(parse_program(metal[i])["code"][60:-1], compile_program(sub).source)
                else:
                    self.assertEqual(metal[i], sub)
        self.assertIn(b"discard_fragment()", before.source)
        self.assertNotIn(b"discard_fragment()", source)
        self.assertEqual(before.source.count(b".sample("), source.count(b".sample("))
        self.assertIn(b"output.SV_Target0 = ", source)
        self.assertIn(b" ? ", source.split(b"output.SV_Target0 = ")[1])
        if os.environ.get("RUN_METAL_TESTS") == "1":
            require_valid(checked)

    def test_synthetic_blit(self):
        for model in (0x40, 0x50):
            for test in (0x0304000d, 0x0300000d):
                with self.subTest(model=model, test=test):
                    self.check_translation(synthetic(model=model, condition=(test, *DISCARD[1:])))

    def test_noncomposite_keeps_original_discard(self):
        tree = synthetic(alpha=0)
        before = compile_program(programs(tree)[1])
        stats, checked = Counter(), []
        inject.patch_shader(tree, stats, validate=checked.extend)
        self.assertEqual(stats["preserved_blit_fragments"], 0)
        self.assertIn(before.source, checked)
        self.assertIn(b"discard_fragment()", before.source)

    @unittest.skipUnless(DATA.is_dir(), "Local Windows data is absent")
    def test_only_one_local_image_effect_qualifies(self):
        count = 0
        for path in [*sorted(DATA.glob("*.assets")), DATA / "Resources/unity_builtin_extra"]:
            for obj in UnityPy.load(str(path)).file.objects.values():
                if obj.type.name != "Shader":
                    continue
                tree = obj.read_typetree()
                if tree["platforms"] != [4] or not (plan := proof(tree)):
                    continue
                count += len(plan)
                self.check_translation(tree)
        self.assertEqual(count, 1)


if __name__ == "__main__":
    unittest.main()
