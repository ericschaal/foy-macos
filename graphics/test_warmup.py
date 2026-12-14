"""Synthetic Unity materials and player tables, with no game, compiler or GPU."""
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from . import warmup as w


def mesh(*channels, compression=0):
    attrs = [dict(format=f, dimension=d, offset=o, stream=s) for f, d, o, s in channels]
    return dict(m_MeshCompression=compression, m_SubMeshes=[dict(topology=0)],
                m_VertexData=dict(m_Channels=attrs))


def compressed_mesh(uv=1, count=7, quality=2):
    def packed(n, bits=8):
        return dict(m_NumItems=n, m_BitSize=bits, m_Data=[0] * ((n * bits + 7) // 8))

    shape = mesh(*[(0, 0, 0, 0)] * 14, compression=quality)
    shape["m_SubMeshes"][0]["indexCount"] = 6
    shape["m_VertexData"].update(m_VertexCount=0, m_DataSize=[])
    shape.update(m_IndexBuffer=[], m_StreamData=dict(path="", size=0, offset=0),
                 m_Shapes=dict(channels=[], vertices=[]), m_BindPose=[], m_BonesAABB=[],
                 m_VariableBoneCountWeights=dict(m_Data=[]), m_BoneNameHashes=[], m_RootBoneNameHash=0)
    shape["m_CompressedMesh"] = dict(
        m_Vertices=packed(3 * count, 16), m_Normals=packed(2 * count), m_NormalSigns=packed(count, 1),
        m_Tangents=packed(2 * count), m_TangentSigns=packed(2 * count, 1),
        m_UV=packed(2 * count * uv, 10), m_UVInfo=0x5 if uv == 1 else 0x55,
        m_Weights=packed(0, 0), m_BoneIndices=packed(0, 0), m_FloatColors=packed(0, 0),
        m_Triangles=packed(6, 3))
    return shape


def shader(name, tag, vertex, fragment, *, metal=True, channels=((0, 13),)):
    names = sorted({key for stage in (vertex, fragment) for tier in stage for keys in tier for key in keys})

    def program(stage, kind):
        return dict(m_PlayerSubPrograms=[
            [dict(m_BlobIndex=0, m_GpuProgramType=kind, m_KeywordIndices=[names.index(k) for k in keys])
             for keys in tier] for tier in stage])

    state = dict(m_Tags=dict(tags=[("LIGHTMODE", tag)]))
    row = dict(m_Type=0, m_State=state, progVertex=program(vertex, 23 if metal else 15),
               progFragment=program(fragment, 24 if metal else 17))
    tree = dict(m_Name=name, m_KeywordNames=names, m_SubShaders=[dict(m_Passes=[row])])
    blob = w.unityblob.write_program(dict(version=w.unityblob.VERSION, type=23, stats=[0]*4, keywords=[],
                                         code=b"shader", sourceMap=0, channels=channels, tail=b""))
    chunk = w.unityblob.pack_entries([blob])
    compressed = w.lz4.block.compress(chunk, store_size=False)
    return dict(platforms=[4, 14] if metal else [4], m_ParsedForm=tree,
                compressedBlob=list(compressed), offsets=[[], [0]], compressedLengths=[[], [len(compressed)]],
                decompressedLengths=[[], [len(chunk)]])


def candidates(tree, keys=(), *, cast=1, receive=1, lights=(), disabled=()):
    material = dict(m_ValidKeywords=keys, m_EnableInstancingVariants=False, disabledShaderPasses=disabled)
    return set(w.variants(w.passes(tree["m_ParsedForm"]), material, cast, receive, 0, lights))


class LayoutTests(unittest.TestCase):
    def test_packed_channels_preserve_precision_and_skip_unused_attributes(self):
        shape = mesh((0, 3, 0, 0), (1, 0x34, 12, 0), (1, 4, 20, 0), (0, 0, 0, 0), (0, 2, 28, 0))
        self.assertEqual(w.layout(shape), "00000300010104000201040004000200")

    def test_reject_partial_or_unrepresentable_streams(self):
        for shape in (mesh(), mesh((0, 3, 0, 0), compression=1), mesh((0, 3, 4, 0)),
                      mesh((0, 3, 0, 4)), mesh((0, 3, 0, 0), (0, 2, 0, 1)), mesh((1, 3, 0, 0)), mesh((13, 1, 0, 0)),
                      mesh((0, 0, 0, 0), (0, 3, 0, 0))):
            self.assertIsNone(w.layout(shape))

    def test_compressed_static_mesh_uses_unpacked_floats_and_skips_color(self):
        first = "00000300010003000200040004000200"
        for quality in (1, 2, 3):
            self.assertEqual(w.layout(compressed_mesh(quality=quality)), first)
            self.assertEqual(w.layout(compressed_mesh(2, 19, quality)), first + "05000200")

    def test_invalid_compressed_vectors_and_unknown_uv_dimensions_are_excluded(self):
        for field in ("m_Vertices", "m_Normals", "m_Tangents", "m_NormalSigns", "m_TangentSigns",
                      "m_UV", "m_Triangles", "m_FloatColors", "m_Weights", "m_BoneIndices"):
            with self.subTest(field=field):
                shape = compressed_mesh()
                shape["m_CompressedMesh"][field]["m_NumItems"] += 1
                self.assertIsNone(w.layout(shape))
        for info in (0, 4, 6, 0x50, 0x555, 0x55, 0xD):
            shape = compressed_mesh()
            shape["m_CompressedMesh"]["m_UVInfo"] = info
            self.assertIsNone(w.layout(shape))
        for bits in (0, 33):
            shape = compressed_mesh()
            shape["m_CompressedMesh"]["m_NormalSigns"]["m_BitSize"] = bits
            self.assertIsNone(w.layout(shape))
        shape = compressed_mesh()
        shape["m_CompressedMesh"]["m_UV"]["m_Data"].pop()
        self.assertIsNone(w.layout(shape))
        self.assertIsNone(w.layout(compressed_mesh(count=0)))
        self.assertIsNone(w.layout(compressed_mesh(quality=4)))

    def test_compressed_skin_blend_shapes_and_conflicting_streams_are_excluded(self):
        for key, value in (("m_BindPose", [1]), ("m_BoneNameHashes", [1]), ("m_BonesAABB", [1]),
                           ("m_RootBoneNameHash", 1), ("m_SubMeshes", [dict(topology=0, indexCount=3)]),
                           ("m_VariableBoneCountWeights", dict(m_Data=[1])), ("m_IndexBuffer", [1]),
                           ("m_StreamData", dict(size=1)), ("m_Shapes", dict(channels=[1])),
                           ("m_SubMeshes", [dict(topology=1)]), ("m_SubMeshes", [])):
            with self.subTest(field=key):
                shape = compressed_mesh()
                shape[key] = value
                self.assertIsNone(w.layout(shape))
        for key, value in (("m_DataSize", [1]), ("m_VertexCount", 1), ("m_Channels", [dict(dimension=3)])):
            shape = compressed_mesh()
            shape["m_VertexData"][key] = value
            self.assertIsNone(w.layout(shape))
        shape = compressed_mesh()
        shape["m_VertexData"]["m_Channels"][4]["stream"] = 1
        self.assertIsNone(w.layout(shape))


class VariantTests(unittest.TestCase):
    def test_exact_stage_intersection_and_material_features(self):
        vs = [[["DIRECTIONAL"], ["DIRECTIONAL", "SHADOWS_SCREEN"]]]
        fs = [[["DIRECTIONAL", "DETAIL"], ["DIRECTIONAL", "SHADOWS_SCREEN", "DETAIL"],
               ["DIRECTIONAL", "ALTERNATE"]]]
        tree = shader("A", "ForwardBase", vs, fs)
        self.assertEqual(candidates(tree, ["DETAIL"]), {
            (4, ("DETAIL", "DIRECTIONAL")), (4, ("DETAIL", "DIRECTIONAL", "SHADOWS_SCREEN"))})
        self.assertFalse(candidates(tree, ["DETAIL", "ALTERNATE"]))
        self.assertFalse(candidates(tree, ["DETAIL"], cast=3))
        self.assertFalse(candidates(tree, ["DETAIL"], disabled=["ForwardBase"]))
        self.assertEqual(candidates(tree, ["DETAIL"], receive=0), {(4, ("DETAIL", "DIRECTIONAL"))})

    def test_reject_cross_tier_matches_stripped_and_wrong_platform(self):
        self.assertFalse(candidates(shader("A", "", [[[]], []], [[], [[]]])))
        self.assertFalse(candidates(shader("A", "", [[[]]], [[[]]], metal=False)))
        self.assertFalse(candidates(shader("A", "Deferred", [[[]]], [[[]]])))

    def test_invariant_legacy_mode_and_required_lod_per_stage(self):
        tree = shader("A", "ShadowCaster", [[["SHADOWS_DEPTH", "LOD_FADE_PERCENTAGE"],
                                            ["SHADOWS_DEPTH", "LOD_FADE_CROSSFADE"]]],
                      [[["SHADOWS_DEPTH", "FIXED"]]])
        self.assertEqual(candidates(tree), {(8, ("FIXED", "LOD_FADE_PERCENTAGE", "SHADOWS_DEPTH"))})
        self.assertFalse(candidates(tree, cast=0))

    def test_forward_add_uses_scene_lights_and_skips_unsupported_instancing(self):
        stage = [[["POINT"], ["SPOT"], ["POINT", "PROCEDURAL_INSTANCING_ON"]]]
        tree = shader("A", "FORWARDADD", stage, stage)
        self.assertFalse(candidates(tree))
        self.assertEqual(candidates(tree, lights=["SPOT"]), {(5, ("SPOT",))})
        self.assertFalse(candidates(tree, ["PROCEDURAL_INSTANCING_ON"], lights=["POINT"]))

    def test_lower_subshader_does_not_strip_material_features(self):
        tree = shader("A", "", [[[], ["DETAIL"]]], [[[]]])
        lower = shader("A", "", [[[]]], [[[]]])
        tree["m_ParsedForm"]["m_SubShaders"].extend(lower["m_ParsedForm"]["m_SubShaders"])
        self.assertEqual(candidates(tree, ["DETAIL"]), {(0, ("DETAIL",))})


def obj(kind, tree):
    return SimpleNamespace(type=SimpleNamespace(name=kind), read_typetree=lambda: tree,
                           get_raw_data=lambda: json.dumps(tree, sort_keys=True).encode())


def ref(pid, file=0):
    return dict(m_FileID=file, m_PathID=pid)


class BuilderTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="Warm plan ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.data = self.root / "Data"
        self.data.mkdir()
        (self.data / "example.assets").touch()
        self.target = self.root / "output" / "plan.tsv"
        self.settings = {1: obj("BuildSettings", dict(scenes=["First", "Empty", "Third"]))}
        self.assets = {1: obj("Mesh", mesh((0, 3, 0, 0)))}
        for idx, name in [(2, "Z surface"), (3, "A")]:
            self.assets[idx] = obj("Material", dict(m_Shader=ref(idx+10), m_ValidKeywords=[],
                                                  m_EnableInstancingVariants=False, disabledShaderPasses=[]))
            self.assets[idx+10] = obj("Shader", shader(name, "", [[[]]], [[[]]]))
        self.assets[42] = self.assets[12]

    def load(self, path):
        name = Path(path).name
        objects = {"example.assets": self.assets, "globalgamemanagers": self.settings}.get(name, {})
        if name in ("level0", "level2"):
            materials = [ref(2, 1)] if name == "level2" else [ref(2, 1), ref(3, 1), ref(0)]
            mesh_id = 4 if name == "level2" and 4 in self.assets else 1
            objects = {1: obj("MeshFilter", dict(m_GameObject=ref(4), m_Mesh=ref(mesh_id, 1))),
                       2: obj("MeshRenderer", dict(m_GameObject=ref(4), m_Enabled=True,
                          m_Materials=materials, m_StaticBatchInfo=dict(subMeshCount=0),
                          m_AdditionalVertexStreams=ref(0), m_LightmapIndex=65535,
                          m_CastShadows=1, m_ReceiveShadows=1, m_LightProbeUsage=0))}
        file = SimpleNamespace(name=name, objects=objects, externals=[SimpleNamespace(path="example.assets")])
        return SimpleNamespace(file=file)

    def plan(self):
        with patch.object(w.UnityPy, "load", side_effect=self.load):
            return w.build(self.data, self.target)

    def test_stable_ranking_identical_duplicates_union_scene_mask_and_empty_keywords(self):
        report = self.plan()
        payload = b"5\t0\tZ surface\t00000300\t\n1\t0\tA\t00000300\t\n"
        self.assertEqual(self.target.read_bytes(), payload)
        self.assertEqual(report["sha256"], sha256(payload).hexdigest())
        self.assertEqual(report["references"], 4)
        self.assertEqual(report["covered_references"], 3)
        self.assertEqual(report["material_combinations"], 2)
        self.assertEqual(report["shader_names"], 2)
        self.assertEqual(report["shader_resources"], [ref(12, 1), ref(13, 1), ref(42, 1)])
        self.assertEqual(report["skipped"], {"unassigned": 1})
        self.assertEqual(report["scene_rows"], [2, 0, 1])
        self.assertEqual(self.plan(), report)

    def test_shader_catalog_uses_verified_file_indices_and_skips_unselected_shaders(self):
        manager = SimpleNamespace(externals=[SimpleNamespace(path="a.assets"), SimpleNamespace(path="B.assets")])
        shaders = {("b.assets", 99): ("Wanted", []), ("a.assets", 1): ("Other", [])}
        self.assertEqual(w._resources(manager, shaders, {"Wanted"}), [ref(99, 2)])
        manager.externals.append(SimpleNamespace(path="b.assets"))
        with self.assertRaisesRegex(ValueError, "unique reference"):
            w._resources(manager, shaders, {"Wanted"})
        manager.externals.clear()
        with self.assertRaisesRegex(ValueError, "unique reference"):
            w._resources(manager, shaders, {"Wanted"})

    def test_shader_catalog_preserves_existing_keys_and_rejects_case_collisions(self):
        tree = {"m_Container": [("alpha", ref(2)), ("z", ref(4)), ("z", ref(3))]}
        manager = obj("ResourceManager", tree)
        manager.save_typetree = lambda t: manager.get_raw_data()
        file = SimpleNamespace(objects={1: manager})
        w.register(file, [ref(7, 2)])
        self.assertEqual(tree["m_Container"], [("alpha", ref(2)), ("foyshaderwarmup/0000", ref(7, 2)),
                                               ("z", ref(4)), ("z", ref(3))])
        tree["m_Container"][1] = ("FOYShaderWarmup/already", ref(99))
        with self.assertRaisesRegex(ValueError, "already exists"):
            w.register(file, [ref(5)])

    def test_conflicting_names_skip_all_references(self):
        self.assets[42] = obj("Shader", shader("Z surface", "", [[["DIFFERENT"]]], [[[]]]))
        report = self.plan()
        self.assertEqual(report["skipped"]["ambiguous_shader"], 2)
        self.assertEqual(self.target.read_text(), "1\t0\tA\t00000300\t\n")

    def test_compressed_inference_and_skips_are_counted_separately(self):
        self.assets[1] = obj("Mesh", compressed_mesh())
        self.assets[4] = obj("Mesh", compressed_mesh(quality=4))
        report = self.plan()
        self.assertEqual(report["compressed_meshes"], 1)
        self.assertEqual(report["compressed_references"], 2)
        self.assertEqual(report["covered_references"], 2)
        self.assertEqual(report["skipped"]["compressed_mesh"], 1)
        self.assertEqual(self.target.read_text().count("00000300010003000200040004000200"), 2)

    def test_parallel_path_supports_instance_probes_and_skips_procedural_draws(self):
        for flags, safe in ((["INSTANCING_ON", "LIGHTPROBE_SH"], True),
                            (["PROCEDURAL_INSTANCING_ON", "LIGHTPROBE_SH"], False),
                            (["DOTS_INSTANCING_ON"], False), (["LIGHTPROBE_SH"], True)):
            with self.subTest(flags=flags):
                vertex = [[["DIRECTIONAL", *flags]]]
                self.assets[13] = obj("Shader", shader("Any surface", "ForwardBase", vertex, [[[]]]))
                report = self.plan()
                self.assertEqual(report["backend"], "metal-async")
                self.assertEqual(report["rows"], 2 if safe else 1)
                self.assertEqual("Any surface" in self.target.read_text(), safe)
                self.assertEqual(report["skipped"].get("no_variant", 0), int(not safe))

    def test_same_name_intersects_actual_keywords_and_vertex_channels(self):
        self.assets[42] = obj("Shader", shader("Z surface", "", [[[], ["DETAIL"]]], [[[]]]))
        report = self.plan()
        self.assertEqual(report["shared_name_rows"], 1)
        self.assertEqual(report["covered_references"], 3)
        self.assets[42] = obj("Shader", shader("Z surface", "", [[[]]], [[[]]], channels=((1, 13),)))
        self.assertEqual(self.plan()["skipped"]["ambiguous_shader"], 2)

    def test_duplicate_without_metal_is_not_safe_even_with_same_pass(self):
        self.assets[42] = obj("Shader", shader("Z surface", "", [[[]]], [[[]]], metal=False))
        self.assertEqual(self.plan()["skipped"]["ambiguous_shader"], 2)

    def test_failure_does_not_replace_old_plan_or_follow_a_link(self):
        self.plan()
        before = self.target.read_bytes()
        self.assets[13] = obj("Shader", shader("A\tB", "", [[[]]], [[[]]]))
        with self.assertRaises(ValueError):
            self.plan()
        self.assertEqual(self.target.read_bytes(), before)
        self.assets[13] = obj("Shader", shader("A", "", [[[]]], [[[]]]))
        alias = self.root / "alias"
        alias.symlink_to(self.target)
        self.target = alias
        with self.assertRaises(ValueError):
            self.plan()
        self.assertEqual(alias.read_bytes(), before)

    def test_empty_or_malformed_plan_is_rejected(self):
        for key in (None, (0, "A", "00000300", ("bad keyword",)), (0, "A\n", "00000300", ())):
            counts = Counter() if key is None else Counter({key: 1})
            with self.assertRaises(ValueError):
                w._serialize(counts, counts)

    def test_runtime_limits_are_inclusive_and_count_utf8_bytes_separately(self):
        def encode(n, name=lambda i: str(i)):
            rows = {(4, name(i), "00000300", ()): 1 for i in range(n)}
            return w._serialize(rows, rows)

        self.assertEqual(encode(8192).count(b"\n"), 8192)
        with self.assertRaisesRegex(ValueError, "row count"):
            encode(8193)
        overhead = len(encode(1)) - 2  # Exclude name and newline.
        self.assertEqual(len(encode(1, lambda i: "a" * (1024 - overhead))), 1025)
        with self.assertRaisesRegex(ValueError, "line"):
            encode(1, lambda i: "a" * (1025 - overhead))
        # Nine-byte unique prefix and two-byte letters make 1024 bytes including LF.
        def padded(i):
            return f"{i:09d}" + "é" * ((1024 - overhead - 10) // 2)

        self.assertEqual(len(encode(1024, padded)), 1024 * 1024)
        with self.assertRaisesRegex(ValueError, "byte"):
            encode(1025, padded)
