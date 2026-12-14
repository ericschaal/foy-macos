"""Verify runtime pinning with small synthetic files, without installing Unity."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import runtime


class RuntimeChecks(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="Unity cache test ")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.managed = self.root / "Game Data/Managed"
        self.managed.mkdir(parents=True)
        for name in ("System.dll", "UnityEngine.CoreModule.dll", "Original.dll"):
            (self.managed / name).write_bytes(b"Windows")
        self.manifest = self.root / "expected.json"
        self.engine = runtime.MODULE_ROOT / "Variations/mono/Managed"
        self.mono = runtime.MODULE_ROOT / "MonoBleedingEdge"
        self.template = runtime.MODULE_ROOT / "Source/Player/MacPlayer/MacPlayerEntryPoint"
        self.frameworks = runtime.PLAYER_ROOT / "Frameworks"
        self.files = [
            runtime.PLAYER_ROOT / "MacOS/UnityPlayer",
            runtime.PLAYER_ROOT / "Resources/unity default resources",
            self.frameworks / "UnityPlayer.dylib",
            self.frameworks / "libmono-native.dylib",
            self.mono / "etc/mono/config",
            self.template / "Info.plist",
            self.template / "Resources/MainMenu.nib/designable.nib",
            self.engine / "UnityEngine.CoreModule.dll",
            Path("monolibs/unityjit-win32/System.dll"),
            Path("monolibs/unityjit-macos/System.dll"),
        ]
        digests = {p.as_posix(): self.create(p) for p in self.files}
        self.manifest.write_text(json.dumps(dict(files=digests, module_sha256=runtime.MODULE_SHA,
                                                 editor_sha256=runtime.EDITOR_SHA)))
        self.extra = [Path("roslyn/csc.dll"), runtime.REFERENCE.relative_to(runtime.RUNTIME),
                      runtime.PATCHED.relative_to(runtime.RUNTIME)]
        compiler, reference, player = map(self.create, self.extra)
        self.enterContext(patch.multiple(runtime, COMPILER_FILES={"csc.dll": compiler},
                                         REFERENCE_SHA=reference, PATCH_SHA=player))

    def create(self, relative, root=None):
        path = (root or self.root) / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        content = str(relative).encode()
        path.write_bytes(content)
        return hashlib.sha256(content).hexdigest()

    def verify(self):
        runtime.check_runtime(self.root, self.managed, self.manifest)

    def test_only_used_files_are_pinned(self):
        self.create(self.engine / "Unused.dll")
        self.create("monolibs/unityjit-macos/Unused.dll")
        self.create(runtime.MODULE_ROOT / "Variations/other_architecture/UnityPlayer")
        self.verify()
        runtime.check_runtime(self.root, self.root / "Absent Game", self.manifest)

    def test_component_changes_are_rejected(self):
        for relative in self.files + self.extra:
            with self.subTest(relative=relative):
                (self.root / relative).write_bytes(b"changed")
                with self.assertRaises(ValueError):
                    self.verify()
                self.create(relative)
        (self.root / self.files[-1]).unlink()
        with self.assertRaisesRegex(ValueError, "Incomplete Mac Mono"):
            self.verify()

    def test_extra_shipped_files_and_competing_assemblies_are_rejected(self):
        for relative in (self.frameworks / "Unexpected.dylib", self.mono / "extra.config",
                         self.engine / "Original.dll", self.engine / "other/UnityEngine.CoreModule.dll"):
            with self.subTest(relative=relative):
                self.create(relative)
                with self.assertRaises(ValueError):
                    self.verify()
                (self.root / relative).unlink()

    def test_linked_folder_rejected_even_with_matching_bytes(self):
        directory = self.root / self.frameworks
        target = self.root / "elsewhere"
        directory.rename(target)
        directory.symlink_to(target, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "linked"):
            self.verify()

    def test_regeneration_rejects_bad_archive_before_extraction(self):
        self.create("module.pkg")
        with patch.object(runtime.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "Wrong Unity archive"):
                runtime.write_checksums(self.root / "unused.json", self.root, self.managed)
            run.assert_not_called()

    def test_regeneration_reads_fresh_extraction_instead_of_modified_cache(self):
        module = self.create("module.pkg")
        editor = self.create("editor.pkg")
        (self.root / self.files[0]).write_bytes(b"changed cache")

        def expand(command, *, check):
            self.assertTrue(check)
            self.assertEqual(command[:3], ["pkgutil", "--expand-full", self.root / "module.pkg"])
            clean = command[-1].parent
            self.assertNotEqual(clean, self.root)
            for path in self.files:
                if path.is_relative_to(runtime.MODULE_ROOT):
                    self.create(path, clean)

        def extract(archive, clean):
            self.assertEqual(archive, self.root / "editor.pkg")
            for path in self.files:
                if path.is_relative_to("monolibs"):
                    self.create(path, clean)

        output = self.root / "review copy.json"
        with (patch.multiple(runtime, MODULE_SHA=module, EDITOR_SHA=editor),
              patch.object(runtime.subprocess, "run", side_effect=expand),
              patch.object(runtime, "extract_editor_components", side_effect=extract)):
            runtime.write_checksums(output, self.root, self.managed)
        self.assertEqual(json.loads(output.read_text())["files"], json.loads(self.manifest.read_text())["files"])
        self.assertEqual((self.root / self.files[0]).read_bytes(), b"changed cache")


if __name__ == "__main__":
    unittest.main()
