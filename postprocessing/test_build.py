"""CPU-only checks using the local Windows package and staged source build."""
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import dnfile

from postprocessing import build, verify
from text.script_data import static_arrays


class PostProcessingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.output = build.verify_stage()
        cls.report = json.loads((build.BUILD / "verification.json").read_bytes())
        cls.original = dnfile.dnPE(data=(build.MANAGED / build.DLL).read_bytes())
        cls.port = dnfile.dnPE(data=cls.output.read_bytes())

    def work(self):
        temp = tempfile.TemporaryDirectory(dir=build.BUILD, prefix="AA test ")
        self.addCleanup(temp.cleanup)
        return Path(temp.name)

    def test_artifacts_match_report(self):
        self.assertEqual(build.runtime.digest(build.BUILD / build.ARCHIVE), build.ARCHIVE_SHA)
        self.assertEqual(self.report["scripts"], {"files": 55, "types": 97})
        self.assertEqual(list(static_arrays(self.original)), list(static_arrays(self.port)))
        self.assertEqual(self.report["changed_methods"], sorted(verify.CHANGES))
        self.assertEqual(self.report["exact_baseline_bodies"], 591)

    def test_dll_substitution_with_rewritten_hash_is_rejected(self):
        folder = self.work()
        shutil.copyfile(build.BUILD / "LICENSE.md", folder / "LICENSE.md")
        shutil.copyfile(build.MANAGED / build.DLL, folder / build.DLL)
        (folder / "verification.json").write_text(json.dumps(dict(self.report, sha256=build.ORIGINAL)))
        with self.assertRaises(ValueError):
            build.verify_stage(folder)

    def test_effective_mode_precedes_motion_vector_selection(self):
        image = verify.Image(self.port, policy=True)
        setup, = [k for k in image.methods if image.name(k) == "PostProcessLayer.SetupContext"]
        calls = [key[2] for op, key in image.body(setup)[2] if op in ("call", "callvirt") and key[0] == "method"]
        self.assertLess(calls.index("SetAntialiasing"), calls.index("SetLegacyCameraFlags"))
        self.assertEqual(image.new_fields, set.union(*verify.FIELDS.values()))
        self.assertEqual(set(image.additions), set.union(*verify.HELPERS.values(), *verify.TARGET_HELPERS.values()))
        self.assertEqual(self.report["target_methods"], sorted(verify.TARGET_METHODS))
        self.assertEqual(self.report["policy_build_sha256"], build.POLICY_SHA)

    def test_native_imports_only_use_the_exact_integer_bridge(self):
        tables = self.port.net.mdtables
        verify.check_native(self.original.net.mdtables, False)
        verify.check_native(tables, True)
        self.assertEqual({str(row.ImportName) for row in tables.ImplMap},
                         {"FOYBeginShaderPreparation", "FOYShaderPreparationProgress", "FOYEndShaderPreparation"})
        begin, = [r for r in tables.ImplMap if str(r.ImportName) == "FOYBeginShaderPreparation"]
        method = begin.MemberForwarded.row
        # Change only parsed metadata, never the staged DLL.
        for target, attr, value in ((begin.ImportScope.row, "Name", "external"),
                                    (begin, "ImportName", "FOYEndShaderPreparation"),
                                    (begin.struct, "MappingFlags", 0x200),
                                    (method.Signature, "value", bytes.fromhex("00 03 01 08 08 08")),
                                    (method.struct, "Flags", 0x2096),
                                    (method.struct, "ImplFlags", 0)):
            with self.subTest(field=attr), patch.object(target, attr, value), self.assertRaises(ValueError):
                verify.check_native(tables, True)

    def test_policy_with_camera_stand_ins(self):
        build.runtime.check_compiler()
        self.assertEqual(build.test_policy(self.work()), self.report["policy_cases"])

    def test_script_data_rejects_missing_sources(self):
        folder = self.work()
        source = build.extract(build.BUILD / build.ARCHIVE, folder)
        files = {f.relative_to(source).as_posix(): f for f in source.rglob("*.cs")}
        self.assertEqual(build.scripts(self.original, files, folder / "full.cs"), self.report["scripts"])
        del files["PostProcessLayer.cs"]
        with self.assertRaises(ValueError):
            build.scripts(self.original, files, folder / "partial.cs")


if __name__ == "__main__":
    unittest.main()
