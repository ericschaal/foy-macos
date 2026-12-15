"""Synthetic Windows and Mac layouts. No game installation or services required."""
import json
import os
from pathlib import Path
import plistlib
import struct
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
               2: obj("ResourceManager", {"m_Container": [("build_name", pointer)]}),
               3: obj("PlayerSettings", {"companyName": "fixture", "productName": doc["product"]})}
    return SimpleNamespace(file=SimpleNamespace(objects=objects, unity_version=doc["unity"],
                                                externals=[SimpleNamespace(name="resources.assets")]))


def library_bytes(payload=b"code", signature=b"seal"):
    """Minimal thin Mach-O fixture with a resizable signature."""
    header = struct.pack("<8I", 0xFEEDFACF, 0x0100000C, 0, 6, 2, 88, 0, 0)
    span = len(payload) + len(signature)
    segment = struct.pack("<II16sQQQQIIII", 0x19, 72, b"__LINKEDIT", 120, span, 120, span, 1, 1, 0, 0)
    sign = struct.pack("<4I", 0x1D, 16, 120 + len(payload), len(signature))
    return header + segment + sign + payload + signature


class CrossplayTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.source = self.root / "game" / audit.DATA_NAME
        app = self.root / audit.APP.relative_to(audit.ROOT)
        self.out = app.parent
        self.contents = app / "Contents"
        self.data = self.contents / "Resources/Data"
        self.acf = self.root / "game/steamapps/appmanifest_123.acf"
        self.acf.parent.mkdir(parents=True)
        self.acf.write_text('"appid" "123"\n"buildid" "5678"\n"ignored" "private"')
        scenes = ["first", "second"]
        unity = "2022.3.7f1"
        self.settings = dict(unity=unity, scenes=scenes, resource=4, product="fixture")
        for folder in (self.source, self.data):
            (folder / "Managed").mkdir(parents=True)
            for name in (*audit.ASSEMBLIES, *audit.PACKAGES.values()):
                (folder / "Managed" / name).write_bytes(name.encode())
            for name in (*audit.STARTUP, "app.info", "level0", "level1", "level1.resS"):
                (folder / name).write_bytes(name.encode())
            (folder / "globalgamemanagers").write_text(json.dumps(self.settings))
            (folder / "resources.assets").write_text(json.dumps({"version": "Coop_42\n"}))
        windows_library = self.source / "Plugins/x86_64/steam_api64.dll"
        windows_library.parent.mkdir(parents=True)
        windows_library.write_bytes(b"fixture")
        (self.source / "Managed" / audit.STEAM_WRAPPER).write_bytes(b"win")
        (self.data / "Managed" / audit.STEAM_WRAPPER).write_bytes(b"mac")
        managed = {p.name: {"sha256": audit.digest(p)} for p in (self.source / "Managed").glob("*.dll")}
        managed.pop("Newtonsoft.Json.dll")
        symbols = dict(wrapper_imports=5, windows_matches=4, mac_matches=4,
                       mac_sha256=audit.NATIVE_SHA, missing_on_mac=[])
        inventory = dict(steam=dict(appid="123", buildid="5678", symbols=symbols), build_name="Coop_42",
                         scenes=scenes, managed=managed, files={"globalgamemanagers": {"unity": unity}})
        (self.root / "build-inventory.json").write_text(json.dumps(inventory))
        self.plist = dict(CFBundleIdentifier="local.foy.prototype", CFBundleName=audit.NAME,
                          CFBundleExecutable=audit.EXE, CFBundleVersion="5678", UnityBuildNumber=unity)
        (self.contents / "Info.plist").write_bytes(plistlib.dumps(self.plist))
        (self.contents / "MacOS").mkdir()
        (self.contents / "MacOS" / audit.EXE).write_bytes(b"fixture")
        (self.contents / "MacOS" / audit.EXE).chmod(0o755)
        library = self.contents / audit.STEAM_LIBRARY
        library.parent.mkdir(parents=True)
        library.write_bytes(library_bytes())
        resources = {}
        for name in audit.STEAM_FILES:
            path = self.contents / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"fixture")
            resources[name] = audit.digest(path)
        (self.out / "steam_appid.txt").write_text("123\n")
        records = {p.name: dict(sha256=audit.digest(p), source="original")
                   for p in (self.data / "Managed").glob("*.dll")}
        records[audit.STEAM_WRAPPER]["source"] = "Steamworks.NET macOS"
        wrapper = records[audit.STEAM_WRAPPER]["sha256"]
        self.manifest = dict(game=audit.NAME, diagnostic=False, bundle_identifier="local.foy.prototype",
                             managed=records, steam_build="5678", photon_version="Coop_42", player=unity, arch="arm64",
                             final_asset_sha256={f: audit.digest(self.data / f) for f in audit.UNITY_FILES},
                             steam=dict(managed_sha256=wrapper, revision=audit.REV,
                                        macos_library_sha256_before_thinning=audit.NATIVE_SHA,
                                        matched_windows_exports=4, matched_arm64_exports=4, steam_api_imports=5))
        for key in ("text", "input"):
            self.manifest[key] = dict(sha256=records[audit.PACKAGES[key]]["sha256"])
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        stock = {p.relative_to(self.source.parent).as_posix(): [p.stat().st_size, audit.digest(p)]
                 for p in self.source.rglob("*") if p.is_file()}
        (self.root / "checksums").mkdir()
        (self.root / "checksums/windows-5678.json").write_text(json.dumps(dict(steam_build="5678", files=stock)))
        self.enterContext(patch.object(audit, "MANAGED_SHA", wrapper))
        self.enterContext(patch.object(audit, "STEAM_FILES", resources))
        self.enterContext(patch.object(audit, "STEAM_ARM64", audit._steam_payload(library)))
        self.enterContext(patch.object(audit, "_signed", return_value=True))
        self.enterContext(patch.object(audit, "_wrapper_matches", return_value=True))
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

    def test_candidate_and_arbitrary_game_directory_are_independent(self):
        source = self.root / "supplied Windows game"
        candidate = self.root / "release candidate"
        with patch.dict(os.environ, FOY_GAME_DIR=str(source)):
            self.assertTrue(audit.check(self.root)["ok"])
            self.source.parent.rename(source)
            self.out.rename(candidate)
            self.assertFalse(audit.check(self.root)["ok"])
            self.assertTrue(audit.check(self.root, game=source, candidate=candidate)["ok"])
            (candidate / "steam_appid.txt").unlink()
            self.assertFalse(audit.check(self.root, game=source, candidate=candidate)["ok"])

    def test_resized_native_signature_is_separate_from_payload_integrity(self):
        library = self.contents / audit.STEAM_LIBRARY
        library.write_bytes(library_bytes(signature=b"longer seal"))
        self.assertTrue(audit.check(self.root)["ok"])
        audit._signed.return_value = False
        self.reject("bundle_signature")
        audit._signed.return_value = True
        for data in (library_bytes(payload=b"edit"), library_bytes() + b"extra", library_bytes()[:8],
                     b"private", library_bytes().replace(b"__LINKEDIT", b"__OTHERSEG")):
            library.write_bytes(data)
            self.reject("libsteam_api.dylib")

    def test_pre_alert_steam_build_requires_the_exact_legacy_digest(self):
        previous = self.manifest["steam"]["managed_sha256"]
        with patch.object(audit, "MANAGED_SHA", "new"), patch.object(audit, "LEGACY_MANAGED_SHA", previous):
            self.assertTrue(audit.check(self.root)["ok"])
            audit._wrapper_matches.return_value = False
            self.reject(audit.STEAM_WRAPPER)
        audit._wrapper_matches.return_value = True
        with patch.object(audit, "MANAGED_SHA", "new"):
            self.reject(audit.STEAM_WRAPPER)

    def test_steam_evidence_and_wrapper_are_checked_independently(self):
        audit._wrapper_matches.return_value = False
        self.reject(audit.STEAM_WRAPPER)
        audit._wrapper_matches.return_value = True
        wrapper = self.data / "Managed" / audit.STEAM_WRAPPER
        wrapper.write_bytes(b"private")
        self.manifest["steam"]["managed_sha256"] = audit.digest(wrapper)
        self.manifest["managed"][audit.STEAM_WRAPPER]["sha256"] = audit.digest(wrapper)
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        self.reject(audit.STEAM_WRAPPER)
        self.manifest["steam"]["matched_arm64_exports"] = 0
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        self.reject("steam_verification")
        (self.contents / next(iter(audit.STEAM_FILES))).unlink()
        self.reject("steam_bundle")

    def test_postprocessing_build_requires_corresponding_manifest_evidence(self):
        plugin = self.data / "Managed" / audit.PACKAGES["postprocessing"]
        plugin.write_bytes(b"rebuilt")
        self.manifest["managed"][plugin.name].update(source="rebuilt", sha256=audit.digest(plugin))
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        self.reject("managed_packages")
        self.manifest["postprocessing"] = dict(sha256=audit.digest(plugin))
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        self.assertTrue(audit.check(self.root)["ok"])
        self.manifest["postprocessing"]["sha256"] = "private"
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        self.reject("managed_packages")

    def test_stock_checks_reject_identical_edits_and_missing_stream_on_both_sides(self):
        for name in ("app.info", "level0", "Managed/Newtonsoft.Json.dll"):
            paths = [folder / name for folder in (self.source, self.data)]
            original = paths[0].read_bytes()
            for path in paths:
                path.write_bytes(b"x" * len(original))
            self.reject("stock_files")
            for path in paths:
                path.write_bytes(original)
        for folder in (self.source, self.data):
            (folder / "level1.resS").unlink()
        self.reject("scene_files")

    def test_candidate_cannot_redirect_its_files(self):
        for name in ("steam_appid.txt", "manifest.json"):
            path = self.out / name
            target = self.root / name
            path.rename(target)
            path.symlink_to(target)
            self.reject(name)
            path.unlink()
            target.rename(path)
        (self.contents / "alternate").symlink_to(self.source)
        self.reject("candidate")

    def test_diagnostic_profile_and_unexpected_libraries_fail(self):
        config = self.data / "globalgamemanagers"
        config.write_text(json.dumps(dict(self.settings, product="private")))
        self.manifest["final_asset_sha256"][config.name] = audit.digest(config)
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))
        self.reject("player_identity")
        (self.contents / "private.DLL").touch()
        self.reject("managed_inventory")
        (self.contents / "MacOS" / audit.EXE).chmod(0o644)
        self.reject("Info.plist")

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
