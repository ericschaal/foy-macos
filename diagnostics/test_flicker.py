"""Synthetic, CPU-only captures. No Unity, player accounts or screenshots required."""
import json
from pathlib import Path
import tempfile
import unittest

from PIL import Image, ImageChops, ImageDraw

from .flicker import analyze, measure


class TemporalTests(unittest.TestCase):
    def setUp(self):
        self.base = Image.linear_gradient("L").resize((160, 90))
        self.times = [i / 30 for i in range(10)]

    def test_alternation_and_single_flash_are_distinct(self):
        alternate = self.base.copy()
        alternate.paste(255, (20, 10, 100, 50))
        report = measure([self.base, alternate] * 5, self.times)
        self.assertTrue(report["alternating"])
        self.assertEqual(report["longest_reversal_run"], 8)
        self.assertEqual(report["changed_pct"]["lag2"], 0)
        self.assertGreater(report["reversal_pct"], 20)
        self.assertLess(report["sparse_pct"], .1)
        frames = [self.base] * 10
        frames[4] = Image.new("L", self.base.size)
        report = measure(frames, self.times)
        self.assertEqual(report["black_frames"], [4])
        self.assertEqual(report["blank_frames"], [4])
        self.assertEqual(report["broad_reversals"], [4])
        self.assertFalse(report["alternating"])

    def test_smooth_motion_accumulates_and_stays_spatially_coherent(self):
        frames = []
        for i in range(10):
            image = self.base.copy()
            ImageDraw.Draw(image).rectangle((i * 4, 10, i * 4 + 30, 50), fill=255)
            frames.append(image)
        report = measure(frames, self.times)
        changes = report["changed_pct"]
        self.assertGreater(changes["lag4"], 3 * changes["lag1"])
        self.assertEqual(report["sparse_pct"], 0)
        self.assertEqual(report["reversal_pct"], 0)
        self.assertFalse(report["broad_reversals"])
        self.assertFalse(report["alternating"])

    def test_sparse_changes_are_measured_without_failing_the_capture(self):
        frames = []
        for i in range(10):
            image = self.base.copy()
            for x in range(50, 80, 5):
                image.putpixel((x + i % 2, 20), 255)
            frames.append(image)
        report = measure(frames, self.times)
        self.assertGreater(report["sparse_pct"], 0)
        self.assertEqual(report["strong_pixels"], dict(min=12, mean=12, max=12))
        self.assertEqual(report["sparse_pct"], report["changed_pct"]["lag1"])
        self.assertEqual(report["sparse_pct"], report["reversal_pct"])
        self.assertFalse(report["broad_reversals"])
        self.assertFalse(report["alternating"])
        # A soft edge treatment should attenuate the isolated changes.
        softened = [ImageChops.blend(self.base, frame, .05) for frame in frames]
        soft = measure(softened, self.times)
        self.assertEqual(soft["sparse_pct"], 0)
        self.assertGreater(report["strong_pct"], soft["strong_pct"])
        self.assertGreater(report["rms_luma"], soft["rms_luma"])


class CaptureTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.stream = self.root / "flicker.rgba"
        self.events = self.root / "events.jsonl"
        self.rows = [dict(event="flicker_frame", i=i, frame=i + 200, t=round(i / 30, 3),
                          width=640, height=360) for i in range(7)]
        image = Image.linear_gradient("L").resize((640, 360)).convert("RGBA")
        with self.stream.open("wb") as stream:
            for i in range(7):
                frame = image.copy()
                if i % 2:
                    frame.paste("white", (0, 0, 100, 100))
                    frame.putalpha(0)  # Screen alpha may be unused.
                stream.write(frame.tobytes())
        self.write_rows(self.rows)

    def write_rows(self, rows):
        unrelated = dict(event="unrelated", value="never include in a report")
        self.events.write_text("".join(json.dumps(r) + "\n" for r in [unrelated, *rows]))

    def test_reports_use_top_left_native_pixels_without_private_fields(self):
        top = analyze(self.root, 7, (0, 0, 160, 160))
        self.assertFalse(top["ok"])
        self.assertTrue(top["alternating"])
        self.assertEqual(top["fps"], 30)
        self.assertNotIn("never include", json.dumps(top))
        self.assertNotIn(str(self.root), json.dumps(top))
        bottom = analyze(self.root, 7, (0, 200, 160, 160))
        self.assertTrue(bottom["ok"])
        self.assertEqual(bottom["peak_pct"], 0)
        self.assertIsNone(bottom["busiest_tile"])
        self.assertFalse(analyze(self.root, 7, (630, 350, 16, 16))["ok"])

    def test_rejects_bad_metadata_and_incomplete_input(self):
        self.assertFalse(analyze(self.root)["ok"])
        for key, value in (("t", float("nan")), ("t", 0), ("frame", 200), ("width", 641), ("i", 1)):
            rows = self.rows.copy()
            rows[2] = dict(rows[2], **{key: value})
            self.write_rows(rows)
            with self.subTest(key=key, value=value):
                self.assertIn("error", analyze(self.root, 7))
        self.write_rows(self.rows)
        with self.stream.open("r+b") as stream:
            stream.truncate(self.stream.stat().st_size - 1)
        self.assertIn("error", analyze(self.root, 7))


if __name__ == "__main__":
    unittest.main()
