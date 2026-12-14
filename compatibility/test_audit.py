"""Static release-check fixtures. These tests do not require a GPU or a player."""
import json
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from .audit import LIMIT, MetalSources, binary_audit, check_result


def build_version(platform="1", version="11.0"):
    return f"Load command 3\n  cmd LC_BUILD_VERSION\n  cmdsize 32\n platform {platform}\n    minos {version}\n"


class BundleTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.app = Path(work.name) / "A Local Game.app"
        self.contents = self.app / "Contents"
        self.main = self.contents / "MacOS/Local Game"
        self.lib = self.contents / "PlugIns/Test Bundle/Contents/MacOS/Native Library"
        for path in (self.main, self.lib):
            path.parent.mkdir(parents=True)
            path.write_bytes(bytes.fromhex("cffaedfe"))

    def inspect(self, lib, archs="arm64", **overrides):
        info = dict(CFBundleExecutable=self.main.name, LSMinimumSystemVersion="11.0")
        (self.contents / "Info.plist").write_bytes(plistlib.dumps(info | overrides))

        def inspect_binary(args, text):
            *command, path = args
            self.assertIn(path, (self.main, self.lib))
            if command == ["lipo", "-archs"]:
                return "arm64" if path == self.main else archs
            self.assertEqual(command, ["otool", "-arch", "arm64", "-l"])
            return build_version() if path == self.main else lib

        issues = []
        with patch("subprocess.check_output", side_effect=inspect_binary):
            report = binary_audit(self.app, issues)
        return report, issues

    def test_numeric_and_named_platforms_and_legacy_macos(self):
        for load in (build_version(), build_version("macOS", "11.0.0"),
                     "Load command 2\n cmd LC_VERSION_MIN_MACOSX\n cmdsize 16\n version 10.15.7\n"):
            report, issues = self.inspect(load, "x86_64 arm64")
            self.assertFalse(issues)
            self.assertEqual(len(report["native"]), 2)

    def test_each_bundled_slice_must_have_a_supported_target(self):
        for bad in (build_version("2"), build_version("unknown"), build_version("1", "11.0.1"),
                    build_version("1", "12"), build_version("1", "bad"), "",
                    "cmd LC_VERSION_MIN_IPHONEOS\n cmdsize 16\n version 9.0\n",
                    build_version() + build_version("1", "13.1"),
                    build_version() + "  path /Local Folder/Frameworks (offset 12)\n"):
            with self.subTest(bad=bad):
                _, issues = self.inspect(bad)
                self.assertIn(self.lib.name, issues[0])
        self.assertIn("arm64", self.inspect("", "x86_64")[1][0])

    def test_invalid_bundle_or_non_macho_main_does_not_pass_on_the_library(self):
        for override in (dict(LSMinimumSystemVersion="12.0"),
                         dict(LSMinimumSystemVersionByArchitecture={"arm64": "11.1"})):
            self.assertIn("Bundle", self.inspect(build_version(), **override)[1][0])
        self.main.write_bytes(b"not a native executable")
        self.assertIn("executable", self.inspect(build_version())[1][0])

    def test_slot_ceiling_includes_inline_samplers(self):
        for kind, count in LIMIT.items():
            issues = []
            scan = MetalSources(issues)
            source = f"[[{kind}({count-1})]]".encode()
            scan.add(source, "fragment")
            self.assertFalse(issues)
            scan.add(source + b" constexpr sampler s;" if kind == "sampler"
                     else f"[[{kind}({count})]]".encode(), "fragment")
            self.assertIn(kind, issues[0])


class ReceiptTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory(prefix="local build ")
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.report = dict(bundle={"native": []}, issues=[], engine={"metalComputePrograms": 3},
                           assets=dict(metalComputePrograms=7, packedMSL={}, gpuInstancer={"metal_threads": 512}))
        (self.root / "app.json").write_text(json.dumps(self.report))

    def test_hardware_data_is_explicit_and_requires_matching_counts(self):
        self.assertIsNone(check_result(self.root, False)["hardware"])
        gpu = dict(device="Apple M5 Pro", physicalM1=False, apple7OrLater=True, bcCompression=True,
                   msl="2.3", unifiedMemory=True, systemMemoryBytes=16384, observedMaxima={})
        for name, count in (("pipelines", 7), ("engine", 3)):
            (self.root / f"{name}.json").write_text(json.dumps(dict(gpu, passed=count, total=count)))
        for name in ("dispatch", "crest", "fft"):
            (self.root / f"{name}.json").write_text(json.dumps(
                dict(gpu, passed=[dict(vectors=10, maxAbsError=0)])))
        result = check_result(self.root, True)
        self.assertEqual(result["mode"], "hardware")
        self.assertFalse(result["hardware"]["physicalM1"])
        for changes in (dict(apple7OrLater=False), dict(bcCompression=False), dict(passed=6)):
            (self.root / "pipelines.json").write_text(json.dumps(dict(gpu, passed=7, total=7) | changes))
            with self.assertRaises(ValueError):
                check_result(self.root, True)

    def test_static_shell_accepts_spaces_and_refuses_reuse_or_output_inside_app(self):
        # Only dirname and a Python interpreter are present. No compiler or GPU tools.
        tools = self.root / ".build/venv/bin"
        tools.mkdir(parents=True)
        (tools / "dirname").symlink_to(shutil.which("dirname"))
        (tools / "python").symlink_to(sys.executable)
        script = self.root / "compatibility/check.sh"
        script.parent.mkdir()
        shutil.copyfile(Path(__file__).with_name("check.sh"), script)
        app = self.root / "A Local Game.app"
        (app / "Contents").mkdir(parents=True)
        (app / "Contents/Info.plist").touch()
        (script.parent / "audit.py").write_text(
            "from compatibility.audit import check_result\n"
            "if __name__ == '__main__':\n"
            "    import sys\n"
            f"    assert sys.argv[1:] == ['--app', {str(app)!r}]\n"
            f"    print({json.dumps(self.report)!r})\n")

        def run(dest):
            env = dict(PATH=str(tools), PYTHONPATH=str(Path(__file__).resolve().parents[1]),
                       FOY_CHECK_DIR=str(dest))
            return subprocess.run(["/bin/sh", script, "--static", app], env=env, cwd=tools,
                                  text=True, capture_output=True)

        dest = self.root / "release evidence"
        test = run(dest)
        self.assertEqual(test.returncode, 0, test.stderr)
        result = json.loads((dest / "result.json").read_text())
        self.assertEqual(result["mode"], "static")
        self.assertIsNone(result["hardware"])
        self.assertNotEqual(run(dest).returncode, 0)
        alias = self.root / "alias"
        alias.symlink_to(app / "Contents")
        self.assertNotEqual(run(alias / "evidence").returncode, 0)
        self.assertFalse((alias / "evidence").exists())
