"""Offline tour fixtures. Requires Pillow and no game assets or Metal device."""
import json
from pathlib import Path
import re
import tempfile
import unittest

from PIL import Image

if __package__:
    from . import check
else:
    import check


class TourTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.run_dir = Path(temporary.name).resolve()
        self.metrics = self.run_dir / "measurements.txt"
        self.player = self.run_dir / "Player.log"
        self.player.write_text(
            "Initializing Metal device caps: Apple\n"
            "The referenced script (UI.Panel) on this Behaviour is missing!\n"
            "A scripted object (probably UI.Panel?) has a different serialization layout when loading.\n"
            "Memory Statistics:\n"
            "Failed Allocations. Bucket layout:\n"
            "  16B: 1 Subsections = 4096 buckets. Failed count: 1329\n")
        self.fixture([12])

    def fixture(self, islands):
        frame = Image.new("RGB", (64, 36), (14, 70, 32))
        frame.paste((72, 131, 201), (0, 0, 64, 18))
        lines = ["device=Metal size=64x36 probes=512"]
        for index, island in enumerate(islands):
            scene, level, views = check.ISLANDS[island]
            lines.append(f"scene={scene} sky=Skybox index={index}")
            if not index:
                lines.append("platform=Metal custom=True mode=Default threads=x512 dispatch=512 side=16")
            lines.extend(["terrain=9 ocean=True provider=QueryDisplacements",
                          f"initial_wind=15 wind=15 level={level} time=0.1 material=Crest/Ocean",
                          "fft_wind=4.167 weight=1.00 enabled=True"])
            for view in views:
                lines.append("textures=1024 target=1024 fixed=512 desired=1024 budget_mb=1536")
                lines.append(f"view={view} fps=2.3 managers=10 initialized=10 water=7 "
                             f"missed=3 invalid=0 min={level - .1} max={level + .1} "
                             "speed=0.12 errors=0 warnings=2")
                frame.save(self.run_dir / f"{view}.png")
        self.metrics.write_text("\n".join(lines + ["finished=true errors=0 warnings=2"]) + "\n")

    def test_tour_matches_navigation(self):
        self.fixture(check.ISLANDS)
        source = Path(__file__).with_name("Navigation.cs").read_text()
        names = re.findall(r'View\("([^"]+)"', source)
        report = check.check(self.run_dir)
        self.assertTrue(report["ok"], report["problems"])
        self.assertEqual(list(report["views"]), names)
        self.assertEqual(len(names), 14)

    def test_taa_requires_a_complete_sampling_period_at_every_view(self):
        def result():
            return check.check(self.run_dir, 12, require_temporal=True)["ok"]
        self.assertFalse(result())
        text = self.metrics.read_text().replace("fps=2.3", "fps=2.3 aa=TAA jittered=8")
        self.metrics.write_text(text)
        self.assertTrue(result())
        for key, new in (("TAA", "FXAA"), ("jittered=8", "jittered=7")):
            self.metrics.write_text(text.replace(key, new, 1))
            self.assertFalse(result())

    def test_subset_counts_batches_after_warmup_and_separates_script_noise(self):
        report = check.check(self.run_dir, 12)
        self.assertTrue(report["ok"], report["problems"])
        self.assertEqual(report["warnings"], 2)
        self.assertEqual(report["log"]["omitted_script_lines"], 1)
        self.assertEqual(report["log"]["omitted_layout_lines"], 1)
        self.assertEqual(report["views"]["sulfur-aerial"]["checked_probes"], 1024)
        self.assertFalse(check.check(self.run_dir)["ok"])

    def test_scoped_route_reuses_build_indices_and_requires_each_frame(self):
        for path in self.run_dir.glob("*.png"):
            path.unlink()
        self.fixture([8, 10])
        lines = self.metrics.read_text().splitlines()
        second = [line.replace("view=", "view=cycle2-") for line in lines[1:-1]
                  if not line.startswith("platform=")]
        self.metrics.write_text("\n".join([*lines[:-1], *second, lines[-1]]) + "\n")
        for path in list(self.run_dir.glob("*.png")):
            path.with_name("cycle2-" + path.name).write_bytes(path.read_bytes())
        report = check.check(self.run_dir, [8, 10], cycles=2)
        self.assertTrue(report["ok"], report["problems"])
        self.assertEqual(len(report["views"]), 8)
        self.assertFalse(check.check(self.run_dir, [10, 8], cycles=2)["ok"])
        self.assertFalse(check.check(self.run_dir, [8, 10])["ok"])
        self.assertFalse(check.check(self.run_dir, [8, 10], cycles=3)["ok"])
        (self.run_dir / "cycle2-iron-aerial.png").unlink()
        self.assertFalse(check.check(self.run_dir, [8, 10], cycles=2)["ok"])

    def test_runtime_errors_and_missing_streams_are_independent(self):
        self.metrics.write_text(self.metrics.read_text().replace("finished=true errors=0",
                                                                "finished=true errors=3"))
        with self.player.open("a") as log:
            for stream in ("level10", "level12"):
                path = f"/Users/private-person/test/{stream}.resS"
                log.write(f"Could not open file {path} for read\nasync texture load: failed to load from {path}\n")
        report = check.check(self.run_dir, 12)
        self.assertFalse(report["ok"])
        self.assertEqual(report["errors"], 3)
        self.assertEqual(report["log"]["missing_texture_streams"], 2)
        self.assertEqual(report["log"]["texture_load_failures"], 2)
        self.assertNotIn("private-person", json.dumps(report))

    def test_require_both_validation_layers_and_reject_runtime_binding_errors(self):
        issues = []
        check.logs(self.run_dir, issues, require_validation=True)
        self.assertTrue(issues)
        with self.player.open("a") as log:
            log.write("Viewer[123:456] Metal API Validation Enabled\n")
            log.write("Viewer[123:456] Metal GPU Validation Enabled\n")
        issues.clear()
        check.logs(self.run_dir, issues, require_validation=True)
        self.assertFalse(issues)
        self.assertTrue(check.check(self.run_dir, 12)["ok"])
        with self.player.open("a") as log:
            log.write("Draw Errors Validation\n")
            log.write("Vertex Function(test): missing Sampler binding at index 0 for s[0].\n")
            log.write("Fragment Function(test): missing Texture binding at index 3 for t[0].\n")
            log.write("Compute Function(test): buffer access out of bounds\n")
        report = check.check(self.run_dir, 12)
        self.assertFalse(report["ok"])
        self.assertEqual(report["log"]["missing_metal_bindings"], 2)
        self.assertEqual(report["log"]["metal_validation_errors"], 2)

    def test_invalid_measurements_fail_without_performance_cutoff(self):
        original = self.metrics.read_text()
        for before, after in (("device=Metal", "device=Null"), ("x512", "x256"),
                              ("dispatch=512", "dispatch=256"), ("initialized=10", "initialized=9"),
                              ("QueryDisplacements", "None"), ("level=44.15", "level=44"),
                              ("enabled=True", "enabled=False"), ("water=7", "water=5"),
                              ("probes=512", "probes=256"), ("invalid=0", "invalid=1"),
                              ("min=44.05", "min=nan"), ("speed=0.12", "speed=inf"),
                              ("speed=0.12", "speed=0.0"), ("fps=2.3", "fps=nan"),
                              ("errors=0", "errors=1"), ("finished=true", "finished=false"),
                              ("finished=true errors=0 warnings=2", ""), ("view=sulfur-aerial", "view=other")):
            with self.subTest(before=before, after=after):
                self.assertIn(before, original)
                self.metrics.write_text(original.replace(before, after, 1))
                self.assertFalse(check.check(self.run_dir, 12)["ok"])
        self.metrics.write_text(original + original)
        self.assertFalse(check.check(self.run_dir, 12)["ok"])

    def test_player_and_console_diagnostics_fail_even_after_finish(self):
        console = self.run_dir / "console.log"
        for message in ("NullReferenceException: test", "Metal: Shader warning", "SIGSEGV",
                        "Process exited with code 137", "Could not load texture",
                        "Releasing render texture that is set as Camera.targetTexture!",
                        "The referenced script (Crest.OceanRenderer) on this Behaviour is missing!"):
            with self.subTest(message=message):
                console.write_text(message)
                self.assertFalse(check.check(self.run_dir, 12)["ok"])
        console.write_text("Process exited with code 0")
        self.assertTrue(check.check(self.run_dir, 12)["ok"])
        self.player.write_text("Initializing Metal device caps: Apple\n")
        self.assertFalse(check.check(self.run_dir, 12)["ok"])

    def test_missing_corrupt_black_flat_or_partly_magenta_frames_fail(self):
        path = self.run_dir / "sulfur-aerial.png"
        with Image.open(path) as original:
            pink = original.copy()
        pink.paste((255, 0, 255), (0, 0, 8, 8))
        frames = [pink, Image.new("RGB", (64, 36), (90, 90, 90)), Image.new("RGB", (64, 36))]
        for frame in frames:
            frame.save(path)
            self.assertFalse(check.check(self.run_dir, 12)["ok"])
        path.write_bytes(b"not a PNG")
        self.assertFalse(check.check(self.run_dir, 12)["ok"])
        path.unlink()
        self.assertFalse(check.check(self.run_dir, 12)["ok"])

    def test_summary_is_opt_in_and_confined_to_build_directory(self):
        before = set(self.run_dir.iterdir())
        report = check.check(self.run_dir, 12)
        self.assertEqual(set(self.run_dir.iterdir()), before)
        build = self.run_dir / ".build"
        summary = build / "summary.json"
        check.write_summary(summary, report, build=build)
        self.assertEqual(json.loads(summary.read_text()), report)
        with self.assertRaises(ValueError):
            check.write_summary(build / ".." / "outside.json", report, build=build)
        with self.assertRaises(ValueError):
            check.write_summary(build / "measurements.txt", report, build=build)

    def test_mesh_results_require_distinct_complete_positive_cases(self):
        baseline = self.player.read_text()
        self.assertFalse(check.check(self.run_dir, 12, True)["ok"])
        cases = ("MeshCheck key=a role=read changed=1 expected=4 vertices=4 result=6\n"
                 "MeshCheck key=b role=particle changed=0 expected=3 vertices=3 result=16\n"
                 "MeshChecks total=2 passed=2 converted=1\n")
        self.player.write_text(baseline + cases)
        report = check.check(self.run_dir, 12, True)
        self.assertTrue(report["ok"], report["problems"])
        self.assertEqual(report["mesh_checks"]["roles"], {"read": 1, "particle": 1})
        for invalid in ("passed=1", "converted=2", "total=3", "vertices=9", "result=0"):
            field = invalid.split("=")[0]
            self.player.write_text(baseline + re.sub(field + r"=\d+", invalid, cases, count=1))
            self.assertFalse(check.check(self.run_dir, 12, True)["ok"])
        self.player.write_text(baseline + cases + cases)
        self.assertFalse(check.check(self.run_dir, 12, True)["ok"])


if __name__ == "__main__":
    unittest.main()
