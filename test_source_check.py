import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from paths import DATA_NAME, STEAM_BUILD, STEAM_ID, WINDOWS_EXE, get_game
from source_check import inventory, verify


class SourceChecks(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name).resolve() / "Steam library with spaces"
        self.data = self.root / DATA_NAME
        self.data.mkdir(parents=True)
        self.lock = self.root.parent / "checksums.json"
        files = {}
        for path in (self.root / WINDOWS_EXE, self.data / "globalgamemanagers", self.data / "resources.assets"):
            path.write_bytes(b"fixture")
            files[path.relative_to(self.root).as_posix()] = [7, hashlib.sha256(path.read_bytes()).hexdigest()]
        self.lock.write_text(json.dumps(dict(files=files, steam_build=STEAM_BUILD)))

    def test_select_directory_executable_or_data(self):
        for path in (self.root, self.root / WINDOWS_EXE, self.data):
            self.assertEqual(get_game(path), self.root)
            self.assertEqual(verify(path, lock=self.lock)["files"], 3)

    def test_wrong_version_short_file_same_size_change_and_missing_file(self):
        file = self.data / "resources.assets"
        file.write_bytes(b"changed")
        self.assertFalse(verify(self.root, full=False, lock=self.lock)["hashes"])
        with self.assertRaisesRegex(ValueError, "Checksum"):
            verify(self.root, lock=self.lock)
        file.write_bytes(b"short")
        with self.assertRaisesRegex(ValueError, "size"):
            verify(self.root, lock=self.lock)
        file.unlink()
        with self.assertRaisesRegex(ValueError, "Missing"):
            verify(self.root, lock=self.lock)

    def test_refuse_external_link_and_extra_files(self):
        unknown = self.data / "extra"
        unknown.write_text("not part of the player")
        with self.assertRaisesRegex(ValueError, "unrecognized"):
            verify(self.root, lock=self.lock)
        unknown.unlink()
        unknown.symlink_to(self.root.parent)
        with self.assertRaisesRegex(ValueError, "Linked"):
            verify(self.root, lock=self.lock)
        self.assertTrue(self.lock.is_file())

    def test_optional_private_steam_fields_do_not_enter_the_report(self):
        path = self.root / "steamapps" / f"appmanifest_{STEAM_ID}.acf"
        path.parent.mkdir()
        path.write_text(f'"LastOwner" "private"\n"appid" "{STEAM_ID}"\n"buildid" "{STEAM_BUILD}"')
        self.assertNotIn("private", json.dumps(verify(self.root, lock=self.lock)))
        path.write_text(path.read_text().replace(STEAM_BUILD, "1234"))
        with self.assertRaisesRegex(ValueError, "Steam build"):
            verify(self.root, lock=self.lock)

    def test_windows_lock_covers_all_supported_assemblies(self):
        files = inventory()
        self.assertEqual(len(files), 228)
        self.assertEqual(sum(name.startswith(DATA_NAME + "/Managed/") for name in files), 148)
