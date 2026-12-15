"""Synthetic graphics publication with no game, shader compiler or GPU."""
from contextlib import redirect_stdout
from hashlib import sha256
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from .cache_guard import asset_name, check_cache, matches, run_report, temporary_output
from .publish import publish


class GraphicsCacheTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="Graphics test ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.work = self.root / ".build/graphics"
        self.data = self.root / "Game Data"
        self.data.mkdir()
        self.source = self.data / "example.assets"
        self.source.write_bytes(b"windows")

    def fixture(self):
        for folder in ("staged", "overlay", "msl"):
            (self.work / folder).mkdir(parents=True)
        (self.work / "staged/example.assets").write_bytes(b"converted")
        key = sha256(b"shader").hexdigest()
        metadata = dict(original_sha256=sha256(b"windows").hexdigest(), sha256=sha256(b"converted").hexdigest(),
                        stats={"count": 1}, programs={"0": [key]})
        (self.work / "staging.json").write_text(json.dumps({self.source.name: metadata}))
        (self.work / "msl/sources.json").write_text(json.dumps({key: "vertex"}))
        (self.work / "validation.ndjson").write_text(json.dumps(dict(sha256=key, error="")) + "\n")

    def test_require_exact_contents_for_small_sources_and_large_staged_files(self):
        path = self.root / "generated"
        for size in (0, 7, 1024 * 1024, 1024 * 1024 + 1):
            with self.subTest(size=size):
                data = bytearray(b"m" * size)
                key = sha256(data).hexdigest()
                self.assertFalse(matches(path, data, key))
                path.write_bytes(data)
                self.assertTrue(matches(path, data, key))
                path.write_bytes(data + b"x")
                self.assertFalse(matches(path, data, key))
                if size:
                    path.write_bytes(b"x" + data[1:])
                    self.assertFalse(matches(path, data, key))
                path.unlink()
        for link in (path.symlink_to, path.hardlink_to):
            link(self.source)
            with self.assertRaises(ValueError):
                matches(path, b"windows", sha256(b"windows").hexdigest())
            path.unlink()

    def test_strict_asset_names(self):
        for name in ("Resources/unity_builtin_extra", "resources.assets", "a file.assets"):
            self.assertEqual(asset_name(name), name)
        for name in ("/game.assets", "./a.assets", "../a.assets", "Resources/../a.assets",
                     "foo\\bar.assets", "Resources/other", "x.assets/../y", "x\0.assets", ""):
            with self.subTest(name=name), self.assertRaises(ValueError):
                asset_name(name)

    def test_bad_manifest_path_is_rejected_before_validation(self):
        self.fixture()
        manifest = self.work / "staging.json"
        files = json.loads(manifest.read_bytes())
        files["../bad.assets"] = files.pop(self.source.name)
        manifest.write_text(json.dumps(files))
        with patch("subprocess.run") as compiler, self.assertRaises(ValueError):
            publish(self.work, self.data, validate=True)
        compiler.assert_not_called()
        self.assertEqual(list((self.work / "overlay").iterdir()), [])

    def test_reject_linked_cache_tree_and_nested_parents(self):
        for relative in (".build", ".build/graphics", ".build/graphics/staged",
                         ".build/graphics/overlay", ".build/graphics/overlay/Resources",
                         ".build/graphics/staged/Resources", ".build/graphics/cache/graphics/05"):
            path = self.root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(self.data)
            with self.subTest(relative=relative), self.assertRaises(ValueError):
                check_cache(self.work, ("staged", "overlay", "cache"))
            path.unlink()
        self.assertEqual(self.source.read_bytes(), b"windows")

    def test_dangling_output_parent_or_leaf_is_never_followed(self):
        self.fixture()
        for name in ("overlay/Resources", "overlay/Resources/unity_builtin_extra"):
            path = self.work / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(self.data / "missing")
            with self.subTest(name=name), self.assertRaises(ValueError):
                with temporary_output(self.work / "overlay/Resources/unity_builtin_extra"):
                    self.fail("Opened linked destination")
            path.unlink()
        self.assertFalse((self.data / "missing").exists())

    def test_linked_inputs_reports_and_destinations_block_publication(self):
        self.fixture()
        for name in ("overlay/example.assets", "overlay/example.pending", "staged/example.assets",
                     "coverage.json", "validation.ndjson", "msl/sources.json", "link-report.ndjson"):
            path = self.work / name
            before = path.read_bytes() if path.exists() else None
            path.unlink(missing_ok=True)
            for link in (path.symlink_to, path.hardlink_to):
                link(self.source)
                with self.subTest(name=name), self.assertRaises(ValueError):
                    publish(self.work, self.data)
                path.unlink()
            if before is not None:
                path.write_bytes(before)
        self.assertEqual(self.source.read_bytes(), b"windows")

    def test_fresh_copy_destination_and_unchanged_coverage(self):
        self.fixture()
        stale = self.work / "overlay/example.pending"
        stale.write_bytes(b"keep")
        with patch("subprocess.run", return_value=subprocess.CompletedProcess([], 1)) as clone, \
                redirect_stdout(io.StringIO()):
            publish(self.work, self.data)
        temp = Path(clone.call_args.args[0][-1])
        self.assertNotEqual(temp, stale)
        self.assertFalse(temp.exists())
        self.assertEqual(stale.read_bytes(), b"keep")
        self.assertEqual(self.source.read_bytes(), b"windows")
        self.assertEqual((self.work / "overlay/example.assets").read_bytes(), b"converted")
        coverage = json.loads((self.work / "coverage.json").read_bytes())
        self.assertEqual(coverage["unique_msl"], {"vertex": 1})
        self.assertEqual(coverage["files"][self.source.name]["sha256"], sha256(b"converted").hexdigest())

    def test_abort_preserves_old_output_and_rejects_replaced_leaf(self):
        self.fixture()
        dest = self.work / "coverage.json"
        dest.write_text("before")
        with self.assertRaises(RuntimeError):
            with temporary_output(dest) as tmp:
                tmp.write_text("partial")
                raise RuntimeError("interrupted")
        self.assertEqual(dest.read_text(), "before")
        self.assertFalse(tmp.parent.exists())
        with self.assertRaises(ValueError):
            with temporary_output(dest) as tmp:
                tmp.write_text("replacement")
                dest.unlink()
                dest.symlink_to(self.source)
        self.assertTrue(dest.is_symlink())
        self.assertEqual(self.source.read_bytes(), b"windows")

    def test_compiler_failures_keep_current_error_report(self):
        self.fixture()
        report = self.work / "validation.ndjson"

        def fail(command, *, cwd, stdout):
            stdout.write(b"compiler error")
            return subprocess.CompletedProcess(command, 1)

        with patch("subprocess.run", side_effect=fail), self.assertRaises(subprocess.CalledProcessError):
            run_report(self.work / "example", self.work, report)
        self.assertEqual(report.read_bytes(), b"compiler error")

    def test_only_explicit_compiler_success_can_publish(self):
        self.fixture()
        report = self.work / "validation.ndjson"
        row = json.loads(report.read_bytes())
        for error in (None, False, 0, [], "compile failed"):
            report.write_text(json.dumps(dict(row, error=error)) + "\n")
            with self.subTest(error=error), self.assertRaises(RuntimeError):
                publish(self.work, self.data)
            self.assertFalse((self.work / "coverage.json").exists())
