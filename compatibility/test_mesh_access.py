"""Mesh policy tests plus a read-only audit of a locally supplied Unity player."""
import copy
import math
from pathlib import Path
import tempfile
import unittest

import UnityPy

from . import mesh_access as a
from . import meshes
from .mesh_access import Access
from paths import DATA_NAME, get_game

ROOT = Path(__file__).resolve().parents[1]
DATA = get_game() / DATA_NAME


def fixture(streamed=True):
    return dict(m_IsReadable=False, m_KeepVertices=False, m_KeepIndices=False,
                m_MeshCompression=0, m_StreamData=dict(path="vertices.resS", size=12, offset=3)
                if streamed else dict(path="", size=0, offset=0),
                m_VertexData=dict(m_VertexCount=1, m_DataSize=b"" if streamed else bytes(12)),
                m_IndexBuffer=b"index", m_Shapes=dict(untouched=True))


class ConsumerTests(unittest.TestCase):
    def test_requirements_join_by_file_and_path_not_name_or_order(self):
        source = a.Mesh("sha", False, False, False, 32, 256, False)
        for order in ((Access.DRAW, Access.RETAIN, Access.READ), (Access.READ, Access.RETAIN, Access.DRAW)):
            graph = a.Graph(["one", "two"], {("one", 414): source, ("two", 414): source})
            for requirement in order:
                graph.record(("two", 414), requirement.name, requirement)
            graph.record(("one", 414), "MeshFilter")
            changes = graph.changes()
            self.assertEqual(list(changes), ["two"])
            self.assertEqual(changes["two"][414][1].access, Access.READ)
            self.assertEqual(graph.report()["inline_bytes"], 256)
            self.assertEqual(graph.report()["changed"], 1)

    def test_resolve_local_external_null_and_missing(self):
        refs = {0: "level", 4: "assets"}
        self.assertEqual(a.resolve(refs, dict(m_FileID=0, m_PathID=17)), ("level", 17))
        self.assertEqual(a.resolve(refs, dict(m_FileID=4, m_PathID=17)), ("assets", 17))
        self.assertIsNone(a.resolve(refs, dict(m_FileID=0, m_PathID=0)))
        with self.assertRaises(ValueError):
            a.resolve(refs, dict(m_FileID=5, m_PathID=18))
        graph = a.Graph(["assets"])
        graph.record(("assets", 18), "new kind")
        with self.assertRaises(ValueError):
            graph.changes()

    def test_scalar_and_array_paths(self):
        tree = {"records": [{"input": "a"}, {"input": "b"}]}
        self.assertEqual(list(a.pointers(tree, ("records", "Array", "data", "input"))), ["a", "b"])

    def test_particle_render_modes_and_shape(self):
        for mode, instancing, expected in ((4, False, Access.RETAIN), (4, True, Access.DRAW),
                                           (0, False, Access.DRAW)):
            _, access = a.direct_access("ParticleSystemRenderer",
                                        dict(m_RenderMode=mode, m_EnableGPUInstancing=instancing), ("m_Mesh2",))
            self.assertEqual(access, expected)
        for enabled, kind, expected in ((True, 6, Access.RETAIN), (False, 6, Access.DRAW),
                                        (True, 0, Access.DRAW)):
            _, access = a.direct_access("ParticleSystem", {"ShapeModule": dict(enabled=enabled, type=kind)},
                                        ("ShapeModule", "m_Mesh"))
            self.assertEqual(access, expected)

    def test_hierarchy_and_cooking_rules(self):
        obj = dict(m_Convex=False, m_CookingOptions=a.DEFAULT_COOKING)
        q = dict(x=0, y=0, z=0, w=1)
        rotated = a.basis(dict(q, z=math.sin(.2), w=math.cos(.2)), (1, 1, 1))
        self.assertAlmostEqual(a.shear(rotated), 0)
        self.assertEqual(list(a.collider_requirements(obj, True, 0)), [])
        self.assertEqual(list(a.collider_requirements(dict(obj, m_Convex=True), True, 0)),
                         ["MeshCollider.mirrored_convex"])
        self.assertEqual(list(a.collider_requirements(dict(obj, m_CookingOptions=0), False, 0)),
                         ["MeshCollider.custom_cooking"])
        skew = a.shear(a.compose(a.basis(q, (1, 2, 1)), rotated))
        self.assertGreater(skew, .1)
        self.assertEqual(list(a.collider_requirements(obj, False, skew)), ["MeshCollider.shear"])
        self.assertIsNone(a.shear(a.basis(q, (1, 0, 1))))

    def test_flags_alone_do_not_satisfy_streamed_access(self):
        streamed = a.Mesh("sha", True, True, True, 300, 2048, False)
        self.assertTrue(streamed.satisfies(Access.DRAW))
        for access in (Access.RETAIN, Access.READ):
            self.assertFalse(streamed.satisfies(access))
        kept = a.Mesh("sha", False, True, True, 300, 0, False)
        self.assertTrue(kept.satisfies(Access.RETAIN))
        self.assertFalse(kept.satisfies(Access.READ))

    def test_converting_each_role_is_idempotent(self):
        for access in Access:
            mesh = fixture()
            before = copy.deepcopy(mesh)
            first = meshes.prepare(mesh, access, lambda _: b"123456789012")
            again = copy.deepcopy(mesh)
            self.assertFalse(meshes.prepare(mesh, access, lambda _: self.fail("read stream twice")))
            self.assertEqual(again, mesh)
            if access == Access.DRAW:
                self.assertEqual(mesh, before)
            else:
                self.assertEqual(first["inline_bytes"], 12)
                self.assertEqual(mesh["m_VertexData"]["m_DataSize"], b"123456789012")
                self.assertEqual(mesh["m_IsReadable"], access == Access.READ)
                self.assertEqual(mesh["m_KeepVertices"], access == Access.RETAIN)
                self.assertEqual(mesh["m_KeepIndices"], access == Access.RETAIN)
                self.assertEqual(mesh["m_IndexBuffer"], before["m_IndexBuffer"])
                self.assertEqual(mesh["m_Shapes"], before["m_Shapes"])

    def test_corrupt_mixed_storage_and_truncation_fail(self):
        tree = fixture()
        with self.assertRaises(ValueError):
            meshes.prepare(tree, Access.RETAIN, lambda _: bytes(11))
        tree["m_VertexData"]["m_DataSize"] = bytes(12)
        with self.assertRaises(ValueError):
            meshes.prepare(tree, Access.READ, lambda _: self.fail("unexpected read"))

    def test_bounded_stream_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            (data / "vertices.resS").write_bytes(b"pad" + bytes(range(12)) + b"extra")
            link = fixture()["m_StreamData"]
            self.assertEqual(meshes.stream_bytes(data, "example.assets", link), bytes(range(12)))
            for invalid in [dict(offset=-1), dict(size=0), dict(size=1 << 60), dict(path="../vertices.resS"),
                            dict(path="file.dll"), dict(path=str(data / "vertices.resS"))]:
                with self.assertRaises(ValueError):
                    meshes.stream_bytes(data, "example.assets", dict(link, **invalid))


@unittest.skipUnless((DATA / "globalgamemanagers").exists(), "Requires local player data")
class PlayerInventory(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.graph = a.analyze(DATA)

    def test_audit_covers_every_loose_file_and_known_native_consumer(self):
        import json
        inventory = json.loads((ROOT / "build-inventory.json").read_text())["files"]
        report = self.graph.report()
        self.assertCountEqual(report["files"], inventory.keys())
        self.assertEqual(report["meshes"], sum(f["objects"].get("Mesh", 0) for f in inventory.values()))
        for kind in ("MeshRenderer", "MeshFilter", "MeshCollider", "SkinnedMeshRenderer",
                     "ParticleSystem", "ParticleSystemRenderer", "Cloth"):
            self.assertEqual(report["components"][kind], sum(f["objects"].get(kind, 0) for f in inventory.values()))
        self.assertEqual(report["null_slots"]["MeshCollider.m_Mesh"]
                         + report["references"]["MeshCollider.m_Mesh"], report["components"]["MeshCollider"])
        self.assertLess(report["inline_bytes"], report["streamed_bytes"])
        self.assertGreater(report["managed"]["meshes"], 0)
        self.assertEqual(set(report["access"]), {v.name for v in Access})

    def test_roundtrip_all_selected_files_and_original_geometry(self):
        for relative, edits in self.graph.changes().items():
            with self.subTest(relative=relative), tempfile.TemporaryDirectory() as td:
                source, target = DATA / relative, Path(td) / Path(relative).name
                meshes.convert(source, DATA, relative, target, edits)
                with self.assertRaises(FileExistsError):
                    meshes.convert(source, DATA, relative, target, edits)
                before, after = [UnityPy.load(str(p)).file for p in (source, target)]
                for pid, (mesh, use) in edits.items():
                    old = before.objects[pid].read_typetree()
                    new = after.objects[pid].read_typetree()
                    self.assertFalse(mesh.satisfies(use.access))
                    self.assertTrue(a.Mesh.from_object(after.objects[pid]).satisfies(use.access))
                    if mesh.streamed:
                        self.assertEqual(new["m_VertexData"]["m_DataSize"],
                                         meshes.stream_bytes(DATA, relative, old["m_StreamData"]))
                        new["m_VertexData"]["m_DataSize"] = old["m_VertexData"]["m_DataSize"]
                        new["m_StreamData"] = old["m_StreamData"]
                    for field in (("m_IsReadable",) if use.access == Access.READ
                                  else ("m_KeepVertices", "m_KeepIndices")):
                        new[field] = old[field]
                    self.assertEqual(new, old)


if __name__ == "__main__":
    unittest.main()
