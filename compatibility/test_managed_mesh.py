"""Synthetic CIL and Unity references plus an offline test with the supplied player."""
from collections import Counter, defaultdict
import json
from pathlib import Path
import struct
from types import SimpleNamespace
import unittest

from dncil.cil.body.reader import read_method_body_from_bytes
import UnityPy

from . import managed_mesh as managed


# Local tokens for synthetic CIL. No dependency on a particular managed DLL.
FIELD, START, RESTORE, SAMPLE = 0x04000001, 0x06000001, 0x06000002, 0x06000003
COMPONENT, ASSIGN, SHARED = 0x2B000001, 0x0A000001, 0x0A000002
COPY, TRIANGLES, GUARD, BAKE = 0x2B000002, 0x0A000003, 0x0A000004, 0x0A000005
CALLS = {
    RESTORE: ("Example", "ResetState", 0),
    SAMPLE: ("Example", "Sample", 0),
    COMPONENT: ("Component", "GetComponent", 0),
    ASSIGN: ("SkinnedMeshRenderer", "set_sharedMesh", 1),
    SHARED: ("SkinnedMeshRenderer", "get_sharedMesh", 0),
    COPY: ("Object", "Instantiate", 1),
    TRIANGLES: ("Mesh", "GetTriangles", 1),
    GUARD: ("Mesh", "get_isReadable", 0),
    BAKE: ("SkinnedMeshRenderer", "BakeMesh", 1),
}


def call(token):
    return struct.pack("<BI", 0x28, token)


def trace(methods, field="source"):
    def instructions(token):
        code = methods[token][1] + b"\x2a"  # ret
        header = bytes([(len(code) << 2) | 2])  # tiny CIL method body
        return read_method_body_from_bytes(header + code).instructions

    names = {token: name for token, (name, _) in methods.items()}
    return managed.startup_reads(names, {FIELD: field}, CALLS, instructions)


THIS = b"\x02"
LOAD = THIS + b"\x7b" + struct.pack("<I", FIELD)
SIBLING = THIS + call(COMPONENT)
READ = b"\x16" + call(TRIANGLES) + b"\x26"  # ldc.i4.0, GetTriangles, pop


class StartupCalls(unittest.TestCase):
    def test_assignment_to_sibling_then_cloned_local(self):
        methods = {
            START: ("OnEnable", THIS + call(RESTORE) + THIS + call(SAMPLE)),
            RESTORE: ("ResetState", SIBLING + LOAD + call(ASSIGN)),
            SAMPLE: ("Sample", SIBLING + call(SHARED) + call(COPY) + b"\x0b\x07" + READ),
        }
        for field in ("source", "renamed"):
            reads, review = trace(methods, field)
            self.assertEqual(reads, {managed.Source(field, "SkinnedMeshRenderer"): ("Sample", "GetTriangles")})
            self.assertFalse(review)

    def test_direct_mesh_field_and_provider(self):
        reads, _ = trace({START: ("Start", LOAD + READ + SIBLING + call(SHARED) + READ)})
        self.assertEqual(set(reads), {managed.Source("source"), managed.Source(provider="SkinnedMeshRenderer")})

    def test_no_read_from_bake_or_uncalled_method(self):
        reads, _ = trace({START: ("Awake", SIBLING + LOAD + call(BAKE)), SAMPLE: ("Unused", LOAD + READ)})
        self.assertFalse(reads)

    def test_helper_on_another_component_does_not_read_our_mesh(self):
        reads, _ = trace({START: ("Start", SIBLING + call(SAMPLE)), SAMPLE: ("Sample", LOAD + READ)})
        self.assertFalse(reads)

    def test_guarded_and_unknown_reads_are_not_selected(self):
        for code in (LOAD + call(GUARD) + b"\x26" + LOAD + READ, b"\x14" + READ):
            with self.subTest(code=code):
                reads, review = trace({START: ("Start", code)})
                self.assertFalse(reads)
                self.assertTrue(review)


def pointer(pid, file=0):
    return {"m_FileID": file, "m_PathID": pid}


class References(unittest.TestCase):
    def fixture(self, target, external):
        self.stats = dict(references=Counter(), uncertain=Counter(), inactive=0)
        self.roles = defaultdict(set)
        self.files = {0: "owner", 1: "scripts", 2: "geometry"}
        self.tree = dict(m_Script=pointer(8, 1), m_Enabled=1, m_GameObject=pointer(9),
                         shape=pointer(target, external), unrelated=pointer(13))
        self.components = [dict(component=pointer(10))]
        owner = dict(m_IsActive=True, m_Component=self.components)
        header = SimpleNamespace(m_Enabled=1, m_GameObject=SimpleNamespace(m_PathID=9),
                                 m_Script=SimpleNamespace(m_FileID=1, m_PathID=8))
        objects = {
            9: SimpleNamespace(read_typetree=lambda: owner),
            10: SimpleNamespace(type=SimpleNamespace(name="SkinnedMeshRenderer"),
                                read_typetree=lambda: {"m_Mesh": pointer(19)}),
        }
        self.obj = SimpleNamespace(parse_monobehaviour_head=lambda: header,
                                   read_typetree=lambda node: self.tree,
                                   assets_file=SimpleNamespace(objects=objects))
        self.node = SimpleNamespace(m_Children=[SimpleNamespace(m_Type="PPtr<$Mesh>", m_Name="shape")])

    def resolve(self):
        uses = {managed.Source("shape", "SkinnedMeshRenderer"): "script"}
        managed.resolve_uses(self.obj, self.node, uses, self.files, self.roles, self.stats)

    def test_resolves_field_over_current_renderer_without_item_names(self):
        for target, external in ((7, 0), (93, 2)):
            self.fixture(target, external)
            self.resolve()
            self.assertEqual(self.roles, {(self.files[external], target): {"script"}})

    def test_require_provider_and_serialized_mesh_type(self):
        self.fixture(76, 2)
        self.node.m_Children[0].m_Type = "PPtr<Texture2D>"
        self.resolve()
        self.assertFalse(self.roles)
        self.assertTrue(self.stats["uncertain"])
        self.fixture(76, 2)
        self.components.clear()
        self.resolve()
        self.assertFalse(self.roles)

    def test_reject_misaligned_generated_script_pointer(self):
        self.fixture(7, 0)
        self.tree["m_Script"] = pointer(8, 2)
        with self.assertRaises(ValueError):
            self.resolve()


DATA = Path(__file__).resolve().parents[1] / "game/Survival Fountain of Youth_Data"


@unittest.skipUnless((DATA / "Managed").is_dir(), "Needs the supplied Windows player")
class Player(unittest.TestCase):
    def test_startup_reads_are_resolved_across_asset_files(self):
        roles, stats = managed.analyze(DATA)
        json.dumps(stats, allow_nan=False)
        self.assertGreater(sum(stats["references"].values()), len(roles))
        self.assertTrue(any("Mesh.GetTriangles" in key for key in stats["references"]))
        self.assertTrue(stats["uncertain"])
        readable = set()
        for name in {name for name, _ in roles}:
            objects = UnityPy.load(str(DATA / name)).file.objects
            for source, pid in roles:
                if source == name:
                    self.assertEqual(objects[pid].type.name, "Mesh")
                    readable.add(objects[pid].read_typetree()["m_IsReadable"])
        self.assertEqual(readable, {True, False})


if __name__ == "__main__":
    unittest.main()
