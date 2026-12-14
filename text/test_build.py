"""Read-only integration tests against the local game and verified TextMesh Pro build."""
import json
import unittest

import dnfile
import UnityPy

from text import build, verify


class TextBuildTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.original = build.MANAGED / build.DLL
        cls.output = build.BUILD / build.DLL
        cls.report = json.loads((build.BUILD / "verification.json").read_text())

    def test_artifacts_match_report(self):
        for path, key in (
            (self.original, "original_sha256"), (self.output, "sha256"),
            (build.BUILD / "LICENSE.md", "license_sha256"), (build.BUILD / build.ARCHIVE, "archive_sha256"),
            (build.HERE / "active-quads.patch", "patch_sha256"), (build.HERE / "ActiveQuadIndices.cs", "helper_sha256"),
        ):
            with self.subTest(path=path):
                self.assertEqual(build.runtime.digest(path), self.report[key])
        self.assertEqual(self.report["geometry_cases"], 9873)
        self.assertEqual(self.report["exact_baseline_bodies"], 1607)

    def test_candidate_cannot_be_substituted_for_a_clean_build(self):
        comparison = verify.Comparison(dnfile.dnPE(data=self.original.read_bytes()), build.MANAGED)
        with self.assertRaises(ValueError):
            comparison.baseline(self.output)
        self.assertEqual(comparison.candidate(self.output)["changed_methods"], self.report["changed_methods"])

    def test_referenced_scripts_in_loose_assets_and_scenes(self):
        data = build.MANAGED.parent
        assets = sorted(data.glob("*.assets"))
        scene_files = sorted(p for p in data.glob("level*") if not p.suffix)
        scripts = {}
        for path in assets:
            file = UnityPy.load(str(path)).file
            for obj in file.objects.values():
                if obj.type.name != "MonoScript":
                    continue
                script = obj.read_typetree()
                if script["m_AssemblyName"].removesuffix(".dll") == self.original.stem:
                    scripts[path.name.lower(), obj.path_id] = (script["m_Namespace"], script["m_ClassName"])

        used = set()
        count = 0
        for path in assets + scene_files:
            file = UnityPy.load(str(path)).file
            for obj in file.objects.values():
                if obj.type.name != "MonoBehaviour":
                    continue
                ref = obj.read(check_read=False).m_Script
                name = file.externals[ref.m_FileID - 1].path if ref.m_FileID else path.name
                target = scripts.get((name.split("/")[-1].lower(), ref.m_PathID))
                if target:
                    used.add(target)
                    count += 1

        # Two editor-only scripts have metadata records but no player instances.
        self.assertEqual((len(used), count), (8, 2433))
        for assembly in (self.original, self.output):
            pe = dnfile.dnPE(data=assembly.read_bytes())
            types = {(str(t.TypeNamespace), str(t.TypeName)) for t in pe.net.mdtables.TypeDef.rows}
            self.assertEqual(used - types, set())


if __name__ == "__main__":
    unittest.main()
