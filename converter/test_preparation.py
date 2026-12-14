"""Shader preparation identity and release integrity without a game or GPU."""
from copy import deepcopy
from hashlib import sha256
from pathlib import Path
import plistlib
import tempfile
import unittest

from . import preparation


def sample():
    return dict(steam_build="12", player="2022.3", memory="game",
                postprocessing={"sha256": "a" * 64}, default_resources="b" * 64,
                warmup=dict(sha256="c" * 64, shader_resources=[{"m_FileID": 3, "m_PathID": 5}], format=2),
                graphics={"files": {"b": {"sha256": "d" * 64}, "a": {"sha256": "e" * 64}}},
                entry={"progress_helper_sha256": sha256(b"helper").hexdigest()},
                fixes={"controls": ["aa", "prewarm", "prepare-shaders", preparation.CAPABILITY]})


class Preparation(unittest.TestCase):
    def setUp(self):
        self.model = sample()
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.contents = self.root / "Test.app/Contents"
        self.helper = self.contents / preparation.HELPER
        self.helper.parent.mkdir(parents=True)
        self.helper.write_bytes(b"helper")
        self.helper.chmod(0o755)
        self.plist = self.contents / "Info.plist"
        self.key = preparation.build_key(self.model)
        self.write_info(self.key, 2)

    def write_info(self, key, count):
        self.plist.write_bytes(plistlib.dumps(dict(FOYShaderWarmupKey=key, FOYShaderWarmupRows=count)))

    def test_change_only_on_rendering_inputs(self):
        other = deepcopy(self.model)
        other.update(memory="compact", path="moved", settings={"aa": "taa", "prewarm": True})
        files = other["graphics"]["files"]
        other["graphics"]["files"] = dict(reversed(list(files.items())))
        self.assertEqual(preparation.build_key(other), self.key)
        for path in (("steam_build",), ("player",), ("default_resources",), ("postprocessing", "sha256"),
                     ("graphics", "files", "b", "sha256"), ("warmup", "sha256"),
                     ("warmup", "shader_resources", 0, "m_PathID")):
            item = deepcopy(other)
            node = item
            for key in path[:-1]:
                node = node[key]
            node[path[-1]] = 42 if path[-1] == "m_PathID" else "0" * 64
            self.assertNotEqual(preparation.build_key(item), self.key, path)

    def test_check_key_and_row_count(self):
        preparation.verify(self.contents, self.model, 2)
        for key, count in (("x" * 64, 2), (self.key, 3), (self.key, 2.0), (self.key, True)):
            self.write_info(key, count)
            with self.assertRaisesRegex(ValueError, "metadata"):
                preparation.verify(self.contents, self.model, 2)

    def test_reject_modified_helper_and_inconsistent_capabilities(self):
        self.helper.write_bytes(b"substitution")
        with self.assertRaisesRegex(ValueError, "helper"):
            preparation.verify(self.contents, self.model, 2)
        self.helper.write_bytes(b"helper")
        self.helper.chmod(0o644)
        with self.assertRaisesRegex(ValueError, "helper"):
            preparation.verify(self.contents, self.model, 2)
        self.helper.chmod(0o755)
        self.helper.rename(self.root / "other")
        self.helper.symlink_to(self.root / "other")
        with self.assertRaisesRegex(ValueError, "helper"):
            preparation.verify(self.contents, self.model, 2)
        self.model["fixes"]["controls"].remove(preparation.CAPABILITY)
        with self.assertRaisesRegex(ValueError, "Unexpected"):
            preparation.verify(self.contents, self.model, 2)
        self.helper.unlink()
        del self.model["entry"]["progress_helper_sha256"]
        preparation.verify(self.contents, self.model, 2)
