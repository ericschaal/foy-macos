"""Synthetic, account-free test traces for the uncapped frame probe."""
import json
import unittest

from .performance import performance_report


def trace(compare=False):
    display = dict(width=1280, height=720, mode=3, quality=1, mip_limit=2, vsync=1, target_fps=30, aa=0)
    rows = [dict(display, event="performance_begin", t=10)]
    for i in range(2 if compare else 1):
        scale = 1.5 if i else 1
        start = rows[-1]["t"] + 6
        ms = 20 if i else 10
        frames = 30000 // ms
        rows.append(dict(display, event="performance_window", t=start + 30.1, index=i,
                         width=int(1280 * scale), height=int(720 * scale), vsync=0, target_fps=-1,
                         start=start, end=start + 30, warmup_seconds=5, focused_frames=frames,
                         travel=0, turn=0, fov_delta=0,
                         timing_enabled=True, sync_frames=0, observed_ms=[ms] * frames,
                         timings_ms=[[ms, 8, 0, 5, ms - 1] for _ in range(frames)]))
    rows.append(dict(display, event="performance_restored", t=rows[-1]["t"] + .2))
    return rows


class PerformanceTests(unittest.TestCase):
    def test_isolates_windows_and_compares_costs(self):
        events = trace(True)
        events.insert(1, dict(event="frames", fps=3, t=11, account="omit this"))
        result = performance_report(events, compare=True)
        self.assertTrue(result["ok"])
        self.assertTrue(result["restored"])
        self.assertTrue(result["timings_available"])
        self.assertNotIn("omit this", json.dumps(result))
        low, high = result["windows"]
        self.assertEqual((low["fps"], high["fps"]), (100, 50))
        self.assertEqual(low["cpu_present_wait_ms"]["samples"], 3000)
        self.assertEqual(low["cpu_present_wait_ms"]["p99"], 0)
        self.assertEqual(high["gpu_ms"]["p95"], 19)
        comp = result["comparison"]
        self.assertEqual(comp["pixel_ratio"], 2.25)
        self.assertEqual(comp["higher_to_lower_cpu_main_ms"], 1)
        self.assertEqual(comp["higher_to_lower_observed_ms"], 2)

    def test_fallback_is_ordered_by_pixels(self):
        rows = trace(True)
        rows[2].update(width=960, height=540)
        result = performance_report(rows, compare=True)
        self.assertTrue(result["ok"])
        self.assertEqual(result["comparison"]["lower"], [960, 540])
        self.assertEqual(result["comparison"]["higher"], [1280, 720])

    def test_comparison_rejects_camera_movement_even_when_fps_is_available(self):
        for key in ("travel", "turn", "fov_delta"):
            rows = trace(True)
            rows[2][key] = .25
            result = performance_report(rows, compare=True)
            self.assertFalse(result["ok"])
            self.assertEqual(result["reason"], "camera moved")
            self.assertNotIn("comparison", result)
            self.assertEqual(len(result["windows"]), 2)

    def test_matrix_checks_mode_resolution_order_and_restoration(self):
        first, low, high, last = trace(True)
        rows = [first, low]
        for i, template in enumerate((low, high, high), 1):
            start = rows[-1]["t"] + 6
            rows.append(dict(template, index=i, aa=1 if i < 3 else 0, start=start,
                             end=start + 30, t=start + 30.1))
        rows.append(dict(last, t=rows[-1]["t"] + .2))
        report = performance_report(rows, matrix=True)
        self.assertTrue(report["ok"], report.get("reason"))
        self.assertEqual(report["comparison"]["fxaa"]["lower_fps"], 100)
        for index, fields in ((2, dict(aa=0)), (3, dict(width=1280, height=720)),
                              (4, dict(width=960, height=540)), (5, dict(aa=1))):
            bad = list(rows)
            bad[index] = dict(rows[index], **fields)
            self.assertFalse(performance_report(bad, matrix=True)["ok"])

    def test_elapsed_fps_and_slow_frames(self):
        rows = trace()
        # A long frame belongs in the elapsed time. Averaging inverse frame
        # times would substantially overstate performance in this trace.
        rows[1].update(observed_ms=[10] * 98 + [2000, 27020], timings_ms=[],
                       timing_enabled=False, focused_frames=100)
        result = performance_report(rows)
        self.assertTrue(result["ok"])
        self.assertFalse(result["timings_available"])
        window, = result["windows"]
        self.assertEqual(window["fps"], 3.33)
        self.assertEqual(window["observed_ms"]["p99"], 2000)
        self.assertEqual(window["over_50_ms"], 2)
        self.assertEqual(window["gpu_ms"], {"samples": 0})

    def test_partial_or_invalid_gpu_results_remain_distinct_from_observed_frames(self):
        rows = trace(True)
        rows[2]["timings_ms"].pop()
        for i, bad in enumerate((0, -1, None, float("nan"), float("inf"))):
            rows[2]["timings_ms"][i][-1] = bad
        result = performance_report(rows, compare=True)
        self.assertTrue(result["ok"])
        self.assertFalse(result["timings_available"])
        self.assertEqual(result["windows"][1]["gpu_ms"]["samples"], 1494)
        self.assertNotIn("higher_to_lower_gpu_ms", result["comparison"])
        json.dumps(result, allow_nan=False)

    def test_rejects_warmup_or_settings_changes_and_capture_gaps(self):
        for fields in (dict(warmup_seconds=4.9), dict(start=10), dict(end=45),
                       dict(target_fps=30), dict(vsync=1), dict(quality=2), dict(width=1278),
                       dict(mip_limit=0), dict(focused_frames=3100), dict(timing_enabled=False),
                       dict(observed_ms=[float("nan")]), dict(observed_ms=[10] * 2999),
                       dict(timings_ms=[[0, 1]]), dict(index=1)):
            with self.subTest(field=next(iter(fields))):
                rows = trace()
                rows[1].update(fields)
                self.assertFalse(performance_report(rows)["ok"])
        for key in ("vsync", "target_fps", "width", "height", "quality", "mode", "mip_limit"):
            with self.subTest(restore=key):
                rows = trace()
                rows[-1][key] += 1
                self.assertFalse(performance_report(rows)["ok"])

    def test_incomplete_or_interrupted_runs_fail(self):
        rows = trace(True)
        for events in ([], rows[:-1], rows[::-1], rows + rows, trace()):
            self.assertFalse(performance_report(events, compare=True)["ok"])
        rows.insert(-1, dict(event="performance_cancelled", t=80))
        self.assertEqual(performance_report(rows, compare=True)["reason"], "interrupted")


if __name__ == "__main__":
    unittest.main()
