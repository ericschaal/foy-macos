"""Synthetic block signals for the stationary recurrence measurement."""
import json
import math
from pathlib import Path
import tempfile
import unittest

from PIL import Image

from .shimmer import analyze


class ShimmerTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.count = 60

    def write(self, signal, *, scale=1, times=None):
        rows = [dict(event="unrelated", marker="private marker")]
        if times is None:
            times = [i / 30 for i in range(self.count)]
        with (self.root / "flicker.rgba").open("wb") as file:
            for i, t in enumerate(times):
                rows.append(dict(event="flicker_frame", yaw=0, width=32, height=18, i=i, frame=i + 10, t=t))
                image = Image.new("RGBA", (32, 18), (30, 30, 30, 255))
                # Neighboring blocks have opposing phases, leaving their mean constant.
                for side, sign in enumerate((1, -1)):
                    value = sign * signal[i]
                    color = (scale * (60 + value), scale * (60 + 2 * value), 60 * scale, 255)
                    image.paste(color, (side * 8, 0, (side + 1) * 8, 8))
                file.write(image.tobytes())
        (self.root / "events.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))

    def result(self, region=(0, 0, 16, 8)):
        return analyze(self.root, self.count, region)

    def test_against_opposite_phases_and_static_control(self):
        self.write([0, 5, 0, -5, 0] * 12)
        report = self.result()
        self.assertTrue(report["ok"])
        self.assertNotIn("private marker", json.dumps(report))
        self.assertNotIn(str(self.root), json.dumps(report))
        self.assertEqual(report["mean_luma"], 60)
        self.assertEqual(report["blocks"], 2)
        self.assertEqual(report["lag5_ms"], [166.6667] * 3)
        self.assertEqual(report["luma_lags"]["5"]["correlation"], 1.)
        self.assertEqual(report["luma_lags"]["10"]["correlation"], 1.)
        self.assertEqual(report["luma_lags"]["5"]["pairs"], self.count - 7)
        self.assertLess(report["luma_lags"]["4"]["correlation"], .5)
        red, green, blue = report["rgb_covariance5"]
        self.assertGreater(red, 0.)
        self.assertAlmostEqual(green, 4 * red, places=5)
        self.assertEqual(blue, 0.)
        control = self.result((16, 0, 16, 18))
        self.assertEqual(control["region_xywh"], [16, 0, 16, 16])
        self.assertEqual(control["residual_rms"], 0.)
        self.assertIsNone(control["peak"])
        self.assertEqual(control["luma_lags"]["5"]["correlation"], 0.)

    def test_relative_rms_survives_exposure_change(self):
        signal = [3, 10, -4, -5, 0] * 12
        self.write(signal)
        dim = self.result()
        self.write(signal, scale=2)
        bright = self.result()
        self.assertEqual(dim["relative_rms_pct"], bright["relative_rms_pct"])
        self.assertAlmostEqual(2 * dim["residual_rms"], bright["residual_rms"], places=5)
        self.assertAlmostEqual(4 * dim["luma_lags"]["5"]["covariance"],
                               bright["luma_lags"]["5"]["covariance"], places=5)

    def test_actual_clock_removes_linear_drift(self):
        self.count = 30
        ticks = [i + i // 2 for i in range(self.count)]
        signal = [tick - 22 for tick in ticks]
        self.write(signal, times=[tick / 40 for tick in ticks])
        report = self.result()
        self.assertEqual(report["residual_rms"], 0.)
        self.assertEqual(report["max_step_ms"], 50.)
        self.assertEqual(report["luma_lags"]["5"]["correlation"], 0.)
        self.write(signal)
        self.assertGreater(self.result()["residual_rms"], 0.)

    def test_alternation_has_negative_lag_five_and_positive_lag_ten(self):
        self.write([5, -5] * 30)
        report = self.result()
        self.assertEqual(report["luma_lags"]["5"]["correlation"], -1.)
        self.assertEqual(report["luma_lags"]["10"]["correlation"], 1.)
        self.assertEqual(report["peak"]["period_frames"], 2.)
        self.assertEqual(report["peak"]["power_pct"], 100.)

    def test_six_frame_tone_reports_matching_frequency_without_spatial_cancellation(self):
        self.count = 92
        self.write([round(10 * math.cos(math.tau * i / 6)) for i in range(self.count)])
        peak = self.result()["peak"]
        self.assertEqual(peak["sampled_blocks"], 2)
        self.assertEqual(peak["period_frames"], 6.)
        self.assertEqual(peak["nominal_hz"], 5.)
        self.assertEqual(peak["power_pct"], 100.)

    def test_rejects_bad_geometry_motion_or_truncation(self):
        self.write([0] * self.count)
        for region in [(-1, 0, 16, 8), (0, 0, 33, 17), (0, 0, 16, 7), (0, 0.5, 16, 8)]:
            self.assertFalse(self.result(region)["ok"])
        self.assertFalse(analyze(self.root, self.count, block=0)["ok"])
        self.assertFalse(analyze(self.root, self.count + 1)["ok"])
        events = self.root / "events.jsonl"
        events.write_text(events.read_text().replace('"yaw": 0', '"yaw": 1', 1))
        self.assertFalse(self.result()["ok"])
        self.write([0] * self.count)
        raw = self.root / "flicker.rgba"
        raw.write_bytes(raw.read_bytes()[:-1])
        self.assertFalse(self.result()["ok"])
