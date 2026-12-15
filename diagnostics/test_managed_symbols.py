"""Use synthetic metadata and tiny files to test the offline managed resolver."""
import hashlib
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace as Record
import unittest
from unittest.mock import patch

from diagnostics import managed_symbols as symbols
from paths import APP_NAME, DATA_NAME


GUID = "0abc0000-1111-2222-3333-444444444444"
OTHER = "01234567-aaaa-bbbb-cccc-123451234512"


def tables(mvid=GUID, name="Sample.Game"):
    def owner(label, start):
        return Record(TypeName=label, struct=Record(MethodList_Index=start))

    return Record(Module=[Record(Mvid=mvid.upper())], Assembly=[Record(Name=name)], tables={},
                  TypeDef=[owner("Empty", 1), owner("Player", 1), owner("Network", 3)],
                  MethodDef=[Record(Name=s) for s in ("Walk", "Move", "Update")])


class ManagedSymbolsTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        root = Path(work.name).resolve()
        self.source = root / "game" / DATA_NAME / "Managed"
        self.installed = root / "out" / APP_NAME / "Contents/Resources/Data/Managed"
        self.source.mkdir(parents=True)
        self.installed.mkdir(parents=True)
        self.entries = {}
        self.enterContext(patch.object(symbols, "get_game", return_value=root / "game"))
        self.enterContext(patch.object(symbols, "ROOT", root))
        self.enterContext(patch.object(symbols, "inventory", return_value=self.entries))
        self.parser = self.enterContext(patch.object(symbols, "_tables", return_value=tables()))

    def add(self, name="Sample.Game.dll", data=b"verified"):
        self.entries[f"{DATA_NAME}/Managed/{name}"] = len(data), hashlib.sha256(data).hexdigest()
        path = self.source / name
        path.write_bytes(data)
        return path

    def test_selects_correct_owners_and_one_based_bounds(self):
        self.add()
        result = symbols.resolve({(GUID, 1), (GUID, 3), (GUID, 4), (OTHER, 1)})
        self.assertEqual(result, {(GUID, 1): "Sample.Game!Player.Walk",
                                  (GUID, 3): "Sample.Game!Network.Update"})

    def test_explicit_generic_interface_and_unsupported_pointer_table(self):
        self.add()
        image = self.parser.return_value
        image.MethodDef[0].Name = "IMap<Key,Value>.Remove"
        self.assertEqual(symbols.resolve({(GUID, 1)}),
                         {(GUID, 1): "Sample.Game!Player.IMap<Key,Value>.Remove"})
        image.tables[5] = object()
        self.assertEqual(symbols.resolve({(GUID, 1)}), {})

    def test_digest_checked_before_parsing_and_backup_checked_independently(self):
        original = self.add()
        converted = self.installed / original.name
        original.write_bytes(b"modified")
        for data in (b"modified", b"truncated or extended"):
            converted.write_bytes(data)
            self.assertEqual(symbols.resolve({(GUID, 1)}), {})
        self.parser.assert_not_called()
        converted.write_bytes(b"verified")
        self.assertEqual(symbols.resolve({(GUID, 2)}), {(GUID, 2): "Sample.Game!Player.Move"})
        self.parser.assert_called_once_with(b"verified")

    def test_linked_files_and_unlisted_diagnostics_are_ignored(self):
        original = self.add()
        diagnostic = original.with_name("FoyDiagnostics.dll")
        original.rename(diagnostic)
        original.symlink_to(diagnostic)
        self.assertEqual(symbols.resolve({(GUID, 1)}), {})
        self.parser.assert_not_called()

    def test_duplicate_mvid_prevents_attribution(self):
        self.add()
        self.add("Another.dll", b"second")
        self.add("Other.dll", b"third")
        self.parser.side_effect = [tables(), tables(name="Another"), tables(OTHER, "Other")]
        self.assertEqual(symbols.resolve({(GUID, 1), (OTHER, 1)}), {(OTHER, 1): "Other!Player.Walk"})

    def test_signed_runtime_inputs_cover_local_mac_classes_without_a_windows_match(self):
        root = self.installed.parents[5]
        library = Path("monolibs/unityjit-macos/mscorlib.dll")
        runtime = root / ".build/runtime" / library
        runtime.parent.mkdir(parents=True)
        lock = root / "checksums/unity-runtime.json"
        lock.parent.mkdir()
        digest = hashlib.sha256(b"mac").hexdigest()
        lock.write_text(json.dumps({"files": {library.as_posix(): digest, "../outside.dll": digest}}))
        (self.installed / "outside.dll").write_bytes(b"mac")
        runtime.write_bytes(b"bad")
        self.assertEqual(symbols.resolve({(GUID, 2)}), {})
        self.parser.assert_not_called()
        runtime.write_bytes(b"mac")
        self.assertEqual(symbols.resolve({(GUID, 2)}), {(GUID, 2): "Sample.Game!Player.Move"})
        (self.installed / library.name).write_bytes(b"mac")
        runtime.unlink()
        self.assertEqual(symbols.resolve({(GUID, 2)}), {(GUID, 2): "Sample.Game!Player.Move"})

    def test_only_canonical_guids_and_valid_rows_trigger_io(self):
        self.add()
        for invalid in [(GUID, 0), (GUID, -1), (GUID, True), (GUID, 0x1000000), (GUID, "1"),
                        (GUID.upper(), 1), ("00000000-0000-0000-0000-000000000000", 1),
                        ("../PrivateLabel", 1), (None, 1), (GUID,), None]:
            with self.subTest(key=invalid):
                self.assertEqual(symbols.resolve({invalid}), {})
        self.assertEqual(symbols.resolve(set()), {})
        self.parser.assert_not_called()

    def test_unknown_or_unsafe_names_are_omitted(self):
        self.add()
        for name in ("../../PrivateLabel", "0x1234", "Foo\nExample", "Data!Class", "x" * 300):
            with self.subTest(name=name):
                self.parser.return_value = tables(name=name)
                self.assertEqual(symbols.resolve({(GUID, 1)}), {})
                self.parser.return_value = tables()
                self.parser.return_value.MethodDef[0].Name = name
                self.assertEqual(symbols.resolve({(GUID, 1)}), {})

    def test_missing_tool_or_inventory_yields_no_names(self):
        self.add()
        with patch.object(symbols, "inventory", side_effect=FileNotFoundError("PrivateLabel")):
            self.assertEqual(symbols.resolve({(GUID, 1)}), {})
        self.parser.side_effect = ImportError("PrivateLabel")
        self.assertEqual(symbols.resolve({(GUID, 1)}), {})


class LocalImportTests(unittest.TestCase):
    def test_missing_converter_packages_restore_search_path(self):
        with tempfile.TemporaryDirectory() as work, patch.dict(sys.modules, {"dnfile": None}):
            root = Path(work).resolve()
            (root / ".build/venv/lib/python3.13/site-packages").mkdir(parents=True)
            before = list(sys.path)
            with patch.object(symbols, "ROOT", root), self.assertRaises(ImportError):
                symbols._tables(b"untouched")
            self.assertEqual(sys.path, before)


if __name__ == "__main__":
    unittest.main()
