from hashlib import sha256
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock

from .warmup_plan import first_frames, for_islands, sweep_report, trial_settings
from converter import settings


class LabPlanTests(unittest.TestCase):
    def test_isolated_trial_restores_original_settings_even_on_failure(self):
        with tempfile.TemporaryDirectory() as work:
            lab = Path(work)
            with trial_settings(lab, True):
                self.assertTrue(settings.read(lab)["prewarm"])
            self.assertFalse((lab / settings.FILE).exists())
            source = dict(version=1, aa="taa", prewarm=True)
            settings.write(lab, source)
            with self.assertRaises(RuntimeError), trial_settings(lab, False):
                self.assertEqual(settings.read(lab), settings.DEFAULTS)
                raise RuntimeError("Simulated launch failure")
            self.assertEqual(settings.read(lab), source)

    def setUp(self):
        self.payload = (b"6\t4\tA\t00000300\tLIGHT\n1\t8\tB\t00000300\t\n"
                        b"4\t0\tC\t00000300\t\n2\t0\tD\t00000300\t\n")
        self.receipt = dict(rows=4, bytes=len(self.payload), sha256=sha256(self.payload).hexdigest(),
                            scenes=4, scene_rows=[1, 2, 2, 0])

    def test_selected_islands_keep_non_island_rows_for_startup_only(self):
        self.assertEqual(for_islands(self.payload, self.receipt, [2, 1]),
                         b"3\t4\tA\t00000300\tLIGHT\n4\t8\tB\t00000300\t\n"
                         b"1\t0\tC\t00000300\t\n2\t0\tD\t00000300\t\n")

    def test_remapping_keeps_exact_shader_keys_with_duplicate_names(self):
        source = b"6\t4\tA\t00000300\tLIGHT\t0000\n1\t8\tA\t00000300\t\t0001\n"
        receipt = dict(format=2, rows=2, scenes=3, scene_rows=[1, 1, 1],
                       bytes=len(source), sha256=sha256(source).hexdigest())
        self.assertEqual(for_islands(source, receipt, [2]),
                         b"1\t4\tA\t00000300\tLIGHT\t0000\n2\t8\tA\t00000300\t\t0001\n")
        for incompatible in (dict(receipt, format=1), dict(receipt, format=3)):
            with self.assertRaises(ValueError):
                for_islands(source, incompatible, [2])

    def test_full_sweep_counts_extra_instances_separately_and_rejects_bad_evidence(self):
        path = Mock()
        stats = dict(smoke_only=True, enabled=True, variants=4)
        path.read_text.return_value = "0\n3\n2\n0\n"
        self.assertEqual(sweep_report(path, self.payload, stats),
                         dict(rows=4, submitted_rows=3, extra_instances=1, unavailable_rows=1))
        for invalid in ("", "0\n3\n", "0\n1\n2\n4", "0\n1\n2\n-1"):
            path.read_text.return_value = invalid
            with self.assertRaises(ValueError):
                sweep_report(path, self.payload, stats)

    def test_plan_must_agree_with_inventory(self):
        for islands in ([], [0, 0], [1, 3], [-1], [4]):
            with self.assertRaises(ValueError):
                for_islands(self.payload, self.receipt, islands)
        with self.assertRaises(ValueError):
            for_islands(self.payload.replace(b"LIGHT", b"OTHER"), self.receipt, [2, 1])
        with self.assertRaises(ValueError):
            for_islands(self.payload, dict(self.receipt, scene_rows=[1, 0, 2, 0]), [1])

    def test_preparation_must_finish_before_scene_retries_in_both_viewer_modes(self):
        path = Mock()
        for stats in (dict(enabled=True, variants=6, smoke_only=True, variants_by_island=[5, 1]),
                      dict(enabled=True, variants=6, islands=[{"variants": 5}, {"variants": 1}])):
            path.read_text.return_value = "0\n1\n2\n3\n2\n"
            proof = sweep_report(path, self.payload, stats, startup=True)
            self.assertEqual((proof["submitted_rows"], proof["extra_instances"]), (4, 1))
            for bad in ("0\n1\n2\n2\n1\n", "0\n1\n2\n2\n1\n3\n"):
                path.read_text.return_value = bad
                with self.assertRaises(ValueError):
                    sweep_report(path, self.payload, stats, startup=True)

    def test_timing_separates_loads_from_cuts_and_fails_on_unexpected_work(self):
        data = ["0 0 310 0 22 22 0 0 4 0 ", "0 1 310 0 22 22 0 0 4 0 ", "1 0 310 620 22 35 0 1 6 0 "]
        path = Mock()
        path.read_text.return_value = "\n".join(row + "110000," + "33000," * 58 + "20000" for row in data)
        result = first_frames(path, [2, 1], True)
        self.assertEqual([x["calls"] for x in result["islands"]], [22, 13])
        self.assertEqual([x["warmup_ms"] for x in result["islands"]], [4, 2])
        self.assertEqual(result["cut_over_100_ms"], 1)
        with self.assertRaises(ValueError):
            first_frames(path, [2, 1], False)
        with self.assertRaises(ValueError):
            first_frames(path, [2], True)
        path.read_text.return_value = path.read_text.return_value.replace(data[1], data[1].replace("22 22", "22 25"))
        with self.assertRaises(ValueError):
            first_frames(path, [2, 1], True)

    def test_batch_smoke_requires_a_real_warmup_but_never_reports_frame_times(self):
        path = Mock()
        path.read_text.return_value = "0 0 310 0 22 22 0 0 4 0 89000\n"
        result = first_frames(path, [1], True, offscreen=True)
        self.assertEqual(result["calls_by_island"], [22])
        self.assertEqual(result["warmup_ms_by_island"], [4])
        self.assertTrue(result["smoke_only"])
        path.read_text.return_value = "0 0 310 0 22 22 0 0 4 0 81 89000\n"
        self.assertEqual(first_frames(path, [1], True, offscreen=True)["variants_by_island"], [81])
        self.assertNotIn("cut_worst_ms", result)
        with self.assertRaises(ValueError):
            first_frames(path, [1], True)
        path.read_text.return_value = "0 0 310 0 0 0 0 0 0 0 89000\n"
        with self.assertRaises(ValueError):
            first_frames(path, [1], True, offscreen=True)

    def test_batch_time_never_runs_backward_or_increases_during_a_camera_cut(self):
        path = Mock()
        start = "0 0 310 0 22 22 0 1 4 0 81 89000\n"
        for line, sizes in [("1 0 310 200 22 23 0 1 3 0 82 89000", [1, 1]),
                            ("0 1 310 0 22 22 0 1 5 0 81 90000", [2]),
                            ("1 0 310 200 22 23 0 0 5 0 82 90000", [1, 1])]:
            path.read_text.return_value = start + line
            with self.assertRaises(ValueError):
                first_frames(path, sizes, True, offscreen=True)

    def test_slow_catalog_can_exhaust_startup_but_a_later_submission_is_required(self):
        path = Mock()
        path.read_text.return_value = "0 0 310 0 0 0 0 1 2100 0 0 89000\n"
        with self.assertRaisesRegex(ValueError, "budget"):
            first_frames(path, [1], True, offscreen=True)
        path.read_text.return_value += "1 0 310 640 0 1 0 1 2110 0 2 90000"
        result = first_frames(path, [1, 1], True, offscreen=True)
        self.assertTrue(result["startup_budget_exhausted_before_first_call"])
        self.assertEqual(result["variants_by_island"], [0, 2])
        with self.assertRaises(ValueError):
            first_frames(path, [1, 1], True, offscreen=True, prepare=True)
