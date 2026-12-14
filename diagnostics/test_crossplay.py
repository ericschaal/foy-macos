"""Synthetic Windows and Mac layouts. No game installation or services required."""
import hashlib
import json
from pathlib import Path
import plistlib
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch

from . import crossplay as audit


def serialized_file(path):
    """Supply the small UnityPy object surface used by the report."""
    path = Path(path)
    doc = json.loads(path.read_bytes())

    def obj(kind, fields):
        return SimpleNamespace(type=SimpleNamespace(name=kind), read_typetree=lambda: fields,
                               read=lambda: SimpleNamespace(**fields))

    if path.name == "resources.assets":
        objects = {4: obj("TextAsset", {"m_Script": doc["version"]})}
        return SimpleNamespace(file=SimpleNamespace(objects=objects))
    pointer = dict(m_FileID=1, m_PathID=doc["resource"])
    objects = {1: obj("BuildSettings", {"scenes": doc["scenes"]}),
               2: obj("ResourceManager", {"m_Container": [("build_name", pointer)]})}
    return SimpleNamespace(file=SimpleNamespace(objects=objects, unity_version=doc["unity"],
                                                externals=[SimpleNamespace(name="resources.assets")]))


class CrossplayTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.source = self.root / audit.DATA.relative_to(audit.ROOT)
        app = self.root / audit.APP.relative_to(audit.ROOT)
        self.out = app.parent
        self.contents = app / "Contents"
        self.data = self.contents / "Resources/Data"
        self.acf = self.root / "game/steamapps/appmanifest_123.acf"
        self.acf.parent.mkdir(parents=True)
        self.acf.write_text('"appid" "123"\n"buildid" "5678"\n"ignored" "private"')
        scenes = ["first", "second"]
        unity = "2022.3.7f1"
        self.settings = dict(unity=unity, scenes=scenes, resource=4)
        for folder in (self.source, self.data):
            (folder / "Managed").mkdir(parents=True)
            for name in audit.ASSEMBLIES:
                (folder / "Managed" / name).write_bytes(name.encode())
            for name in (*audit.STARTUP, "app.info", "level0", "level1", "level1.resS"):
                (folder / name).write_bytes(name.encode())
            (folder / "globalgamemanagers").write_text(json.dumps(self.settings))
            (folder / "resources.assets").write_text(json.dumps({"version": "Coop_42\n"}))
        managed = {name: {"sha256": hashlib.sha256(name.encode()).hexdigest()} for name in audit.ASSEMBLIES}
        extra = {"Newtonsoft.Json.dll": managed.pop("Newtonsoft.Json.dll")}
        inventory = dict(steam=dict(appid="123", buildid="5678"), build_name="Coop_42", scenes=scenes,
                         managed=managed, files={"globalgamemanagers": {"unity": unity}})
        (self.root / "build-inventory.json").write_text(json.dumps(inventory))
        self.plist = dict(CFBundleIdentifier="local.foy.prototype", CFBundleName=audit.NAME,
                          CFBundleExecutable=audit.EXE, CFBundleVersion="5678", UnityBuildNumber=unity)
        (self.contents / "Info.plist").write_bytes(plistlib.dumps(self.plist))
        (self.contents / "MacOS").mkdir()
        (self.contents / "MacOS" / audit.EXE).write_bytes(b"fixture")
        library = self.contents / audit.STEAM_LIBRARY
        library.parent.mkdir(parents=True)
        library.write_bytes(b"fixture")
        (self.data / "Managed" / audit.STEAM_WRAPPER).write_bytes(b"mac")
        (self.out / "steam_appid.txt").write_text("123\n")
        self.manifest = dict(game=audit.NAME, diagnostic=False, bundle_identifier="local.foy.prototype", managed=extra,
                             steam_build="5678", photon_version="Coop_42", player=unity, arch="arm64",
                             steam={"managed_sha256": hashlib.sha256(b"mac").hexdigest()})
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        self.enterContext(patch.object(audit.UnityPy, "load", side_effect=serialized_file))

    def reject(self, label):
        result = audit.check(self.root)
        self.assertFalse(result["ok"])
        self.assertIn(label, result["failures"])
        self.assertNotIn("private", json.dumps(result))
        self.assertNotIn(str(self.root), json.dumps(result))

    def test_valid_read_only_comparison(self):
        def snapshot():
            return {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}
        before = snapshot()
        result = audit.check(self.root)
        self.assertTrue(result["ok"], result)
        self.assertEqual(result["matching_assemblies"], 6)
        self.assertEqual(result["matching_scenes"], 2)
        self.assertEqual(result["matching_scene_streams"], 1)
        self.assertNotIn("private", json.dumps(result))
        self.assertEqual(snapshot(), before)

    def test_tampered_files_and_injected_probe(self):
        for rel in (*audit.STARTUP, "app.info", "level0", "level1.resS",
                    *(f"Managed/{name}" for name in (*audit.ASSEMBLIES, audit.STEAM_WRAPPER))):
            with self.subTest(file=rel):
                path = self.data / rel
                original = path.read_bytes()
                path.write_bytes(b"private")
                self.reject(path.name)
                path.write_bytes(original)
        (self.data / "Managed" / audit.DLL).touch()
        self.reject(audit.DLL)

    def test_same_modified_assembly_on_both_sides_fails_inventory(self):
        for folder in (self.source, self.data):
            (folder / "Managed/PhotonClient.dll").write_bytes(b"private")
        self.reject("PhotonClient.dll")

    def test_probe_registration_fails_even_if_both_manifests_match(self):
        for folder in (self.source, self.data):
            (folder / audit.STARTUP[0]).write_text(json.dumps({"names": [audit.DLL]}))
        self.reject(audit.STARTUP[0])

    def test_missing_native_library_and_missing_source_sidecar_are_distinct(self):
        self.acf.unlink()
        result = audit.check(self.root)
        self.assertTrue(result["ok"])
        self.assertFalse(result["source_steam_manifest"])
        (self.contents / audit.STEAM_LIBRARY).unlink()
        self.reject("libsteam_api.dylib")

    def test_sensitive_parser_errors_and_unexpected_inventory_values_stay_private(self):
        with patch.object(audit.UnityPy, "load", side_effect=ValueError("private")):
            self.reject("globalgamemanagers / resources.assets")
        path = self.root / "build-inventory.json"
        inventory = json.loads(path.read_bytes())
        inventory["build_name"] = "private"
        path.write_text(json.dumps(inventory))
        self.reject("build-inventory.json")

    def test_wrong_order_missing_file_or_broken_resource(self):
        config = self.data / "globalgamemanagers"
        config.write_text(json.dumps(dict(self.settings, scenes=["second", "first"])))
        self.reject("scene_order")
        config.write_text(json.dumps(dict(self.settings, resource=0)))
        self.reject("globalgamemanagers / resources.assets")
        config.write_text(json.dumps(self.settings))
        (self.data / "level1").unlink()
        self.reject("level1")
        (self.data / "level1").write_bytes(b"level1")
        (self.data / "level2").write_bytes(b"private")
        self.reject("scene_files")

    def test_configuration_is_checked_independently_of_manifest(self):
        (self.data / "resources.assets").write_text(json.dumps({"version": "private"}))
        self.reject("photon_version")
        (self.out / "steam_appid.txt").write_text("private")
        self.reject("steam_appid.txt")
        self.acf.write_text('"appid" "123"\n"buildid" "5679"')
        self.reject("source_steam_manifest")
        (self.contents / "Info.plist").write_bytes(plistlib.dumps(dict(self.plist, CFBundleVersion="private")))
        self.reject("Info.plist")
        (self.out / "manifest.json").write_text(json.dumps(dict(self.manifest, diagnostic=True)))
        self.reject("manifest.json")


if __name__ == "__main__":
    unittest.main()
