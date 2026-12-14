"""Synthetic records for the ocean isolation test. No Metal device required."""
import unittest

from .check_water import cases, evaluate


class CoverageTests(unittest.TestCase):
    def setUp(self):
        self.rows = ["device=Metal size=1920x1080", "scene=Island_Of_Hope", "lod=7 layers=16",
                     "slice=0 tiles=16", *(f"slice={i} tiles=12" for i in range(1, 7)),
                     "coverageWidth=1280 coverageHeight=720", "fadeStart=0.1", "waveResolution=256"]
        self.rows.extend(f"case={case} sample={i} gaps=0 lod0=0 lod1=0 lod2=0 other=0 water=650000"
                         for case, i in cases())
        self.rows.append("finished=true errors=0 warnings=2")

    def test_requires_complete_coverage_independent_of_window_size(self):
        result = evaluate(self.rows)
        self.assertFalse(result["problems"])
        self.assertEqual([result[k]["frames"] for k in ("controls", "filter", "waves")], [9, 16, 108])
        for index in (0, 3, 10, 13, -2, -1):
            rows = self.rows.copy()
            rows.pop(index)
            with self.assertRaises((ValueError, KeyError)):
                evaluate(rows)

    def test_counts_each_failed_frame(self):
        for i in (-4, -2):
            self.rows[i] = self.rows[i].replace("gaps=0 lod0=0", "gaps=17 lod0=17")
        result = evaluate(self.rows)
        self.assertTrue(result["problems"])
        self.assertEqual(result["waves"], dict(frames=108, affected=2, total_gaps=34, peak_gaps=17))

    def test_rejects_missing_geometry_or_inconsistent_measurements(self):
        for n, old, new in [(2, "layers=16", "layers=0"), (10, "1280", "2560"),
                            (13, "water=650000", "water=0"), (-2, "gaps=0", "gaps=1")]:
            rows = self.rows.copy()
            rows[n] = rows[n].replace(old, new)
            with self.assertRaises(ValueError):
                evaluate(rows)

    def test_duplicate_rows_and_unity_errors(self):
        self.rows[-1] = "finished=true errors=1 warnings=10"
        self.assertTrue(evaluate(self.rows)["problems"])
        self.rows[-2] = self.rows[-3]
        with self.assertRaises(ValueError):
            evaluate(self.rows)


if __name__ == "__main__":
    unittest.main()
