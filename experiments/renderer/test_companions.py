"""Verify viewer preload ordering and serialized references without launching Unity."""
from itertools import permutations
import json
import os
from pathlib import Path
import shutil
import tempfile
from types import SimpleNamespace
import unittest

import UnityPy

from experiments.renderer.companions import Companions
from experiments.renderer.scene import NAME, ROOT


SCRATCH = ROOT / ".build/camera-review"
DATA = Path(os.environ.get("FOY_CANDIDATE_DIR", ROOT / "out")) / f"{NAME}.app/Contents/Resources/Data"


class Fixture(unittest.TestCase):
    def setUp(self):
        SCRATCH.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=SCRATCH)
        self.addCleanup(tmp.cleanup)
        self.source = Path(tmp.name)
        self.dest = self.source / "dest"
        self.dest.mkdir()


class PermutationTests(Fixture):
    def setUp(self):
        super().setUp()
        self.names = [f"sharedassets{i}.assets" for i in range(5)]
        for name in self.names:
            (self.source / name).touch()

    def test_partial_overlaps_cycles_and_identity(self):
        for indices in permutations(range(len(self.names)), 3):
            with self.subTest(indices=indices):
                plan = Companions(self.source, iter(indices))
                refs = [SimpleNamespace(path=name) for name in self.names]
                count = plan.retarget(SimpleNamespace(externals=refs))
                result = [ref.path for ref in refs]
                self.assertCountEqual(result, self.names)
                self.assertEqual([result[i] for i in indices], self.names[:len(indices)])
                self.assertEqual(count, sum(a != b for a, b in zip(self.names, result)))

    def test_only_exact_external_paths_change(self):
        plan = Companions(self.source, [4])
        unchanged = ["Resources/unity_builtin_extra", "resources.assets", "sharedassets4.assets.resS",
                     "archive:/other/sharedassets4.assets", "sharedassets40.assets"]
        refs = [SimpleNamespace(path=p) for p in [self.names[0], *unchanged, self.names[4].upper()]]
        self.assertEqual(plan.retarget(SimpleNamespace(externals=refs)), 2)
        self.assertEqual([ref.path for ref in refs], [self.names[4], *unchanged, self.names[0]])

    def test_invalid_or_incomplete_input(self):
        for indices in ([], [1, 1], [-1], [True], ["2"]):
            with self.subTest(indices=indices), self.assertRaises(ValueError):
                Companions(self.source, indices)
        with self.assertRaises(FileNotFoundError):
            Companions(self.source, [7])

    def test_streams_keep_explicit_payload_names(self):
        plan = Companions(self.source, [4])
        for name in ("sharedassets4.assets.resS", "sharedassets0.assets.resource", "level4.resS"):
            path = self.source / name
            path.write_bytes(b"untouched stream")
            self.assertEqual(plan.copy(path, self.dest, shutil.copyfile), 0)
            self.assertEqual((self.dest / name).read_bytes(), path.read_bytes())
            with self.assertRaises(FileExistsError):
                plan.copy(path, self.dest, shutil.copyfile)
            with self.assertRaises(ValueError):
                plan.copy(path, self.dest, shutil.copyfile, "level0")


@unittest.skipUnless((DATA / "globalgamemanagers").is_file(), "Requires a local player build")
class LocalFileTests(Fixture):
    def setUp(self):
        super().setUp()
        # Use a small scene and companion. No island name or fixed object ID is needed.
        index = min((int(path.name[5:]) for path in DATA.glob("level*")
                     if path.name[5:].isdigit() and int(path.name[5:]) > 0),
                    key=lambda i: (DATA / f"level{i}").stat().st_size
                    + (DATA / f"sharedassets{i}.assets").stat().st_size)
        self.scene = DATA / f"level{index}"
        self.assets = DATA / f"sharedassets{index}.assets"
        self.plan = Companions(DATA, [index])

    def test_pair_moves_and_every_object_stays_identical(self):
        other = "sharedassets0.assets"
        expected = {self.assets.name: other, other: self.assets.name}
        for path, dest_name in ((self.scene, "level0"), (self.assets, None)):
            before = UnityPy.load(str(path)).file
            changes = self.plan.copy(path, self.dest, shutil.copyfile, dest_name)
            after = UnityPy.load(str(self.dest / (dest_name or other))).file
            self.assertGreater(changes, 0)
            self.assertEqual([expected.get(e.path, e.path) for e in before.externals],
                             [e.path for e in after.externals])
            self.assertEqual(before.objects.keys(), after.objects.keys())
            for pid, obj in before.objects.items():
                saved = after.objects[pid]
                self.assertEqual((obj.class_id, obj.type_id), (saved.class_id, saved.type_id))
                self.assertEqual(obj.get_raw_data(), saved.get_raw_data())
        # The displaced file still resolves through the ordinary copy callback.
        calls = []
        self.assertEqual(self.plan.copy(DATA / other, self.dest, lambda *args: calls.append(args)), 0)
        self.assertEqual(calls, [(DATA / other, self.dest / self.assets.name)])

    def test_rejects_mismatched_extracted_scene(self):
        level = self.source / "level0"
        shutil.copyfile(self.scene, level)
        manifest = self.source / "scene.json"
        manifest.write_text(json.dumps({"source": "level0"}))
        with self.assertRaisesRegex(ValueError, "Unexpected scene"):
            self.plan.copy(level, self.dest, shutil.copyfile, "level0")
        manifest.write_text(json.dumps({"source": self.scene.name}))
        with self.assertRaisesRegex(ValueError, "Unexpected scene"):
            self.plan.copy(level, self.dest, shutil.copyfile, "level1")
        self.assertGreater(self.plan.copy(level, self.dest, shutil.copyfile), 0)
        self.assertTrue((self.dest / "level0").is_file())

    def test_verifier_accepts_registered_settings_and_detects_changes(self):
        source = UnityPy.load(str(DATA / "globalgamemanagers")).file
        settings, = (o for o in source.objects.values() if o.type.name == "PlayerSettings")
        tree = settings.read_typetree()
        tree["productName"] = "Preload fixture"
        settings.save_typetree(tree)
        self.plan.retarget(source)
        path = self.dest / "globalgamemanagers"
        path.write_bytes(source.save())
        self.plan.verify(source, path)
        source.externals.reverse()
        with self.assertRaisesRegex(ValueError, "external table"):
            self.plan.verify(source, path)
        source.externals.reverse()
        settings.set_raw_data(b"wrong")
        with self.assertRaisesRegex(ValueError, "serialized object"):
            self.plan.verify(source, path)
        del source.objects[settings.path_id]
        with self.assertRaisesRegex(ValueError, "object IDs"):
            self.plan.verify(source, path)


if __name__ == "__main__":
    unittest.main()
