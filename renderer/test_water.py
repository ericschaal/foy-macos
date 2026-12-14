"""Synthetic records for the ocean isolation test. No Metal device required."""
import json
from pathlib import Path
import tempfile
import unittest

from PIL import Image

from .check_water import WIDTH, HEIGHT, cases, evaluate, shape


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

    def use_masks(self):
        self.rows[10] += " gapMask=top-left-msb"
        for i in range(13, len(self.rows) - 1):
            self.rows[i] += " extent=0 lod3=0 lod4=0"

    def test_strict_mask_with_outer_rings_and_image_origin(self):
        self.use_masks()
        self.assertFalse(evaluate(self.rows)["problems"])
        self.rows[-2] = self.rows[-2].replace("gaps=0", "gaps=2").replace(
            "extent=0 lod3=0 lod4=0", "extent=1278 lod3=1 lod4=1")
        self.rows[0] += " private=do-not-copy"
        with tempfile.TemporaryDirectory() as name:
            data = bytearray(WIDTH * HEIGHT // 8)
            # GPU pixels (1, 639) and (1278, 36) at opposite measurement corners.
            data[80 * 160] = 0x40
            data[683 * 160 + 159] = 0x02
            (Path(name) / "gaps-position-8-11.bin").write_bytes(data)
            result = evaluate(self.rows, Path(name))
        self.assertEqual(result["problems"], ["Exposed water pixels in waves"])
        self.assertNotIn("do-not-copy", json.dumps(result))
        self.assertEqual(result["coverage"]["origin"], "top-left")
        waves = result["coverage"]["waves"]
        self.assertEqual(waves["rings"], {"2x": 0, "4x": 0, "8x": 0, "16x": 1, "32x": 1, "other": 0})
        self.assertEqual(waves["examples"][0]["xy"], [[1, 80], [1278, 683]])
        self.assertEqual((waves["largest_component_px"], waves["aligned_components"]), (1, 0))

    def test_rejects_missing_or_inconsistent_masks(self):
        self.use_masks()
        self.rows[13] = self.rows[13].replace("gaps=0 lod0=0", "gaps=1 lod0=1").replace("extent=0", "extent=1")
        with tempfile.TemporaryDirectory() as name:
            directory = Path(name)
            with self.assertRaises(OSError):
                evaluate(self.rows, directory)
            mask = Image.new("1", (WIDTH, HEIGHT))
            for points in ([], [(1, 79)], [(1, 684)], [(0, 100)], [(1279, 100)], [(1, 100), (1, 101)]):
                mask.paste(0, (0, 0, WIDTH, HEIGHT))
                for point in points:
                    mask.putpixel(point, 1)
                (directory / "gaps-flat-0.bin").write_bytes(mask.tobytes())
                with self.subTest(points=points), self.assertRaises(ValueError):
                    evaluate(self.rows, directory)
            mask = Image.new("1", (WIDTH, HEIGHT))
            mask.putpixel((1, 100), 1)
            for data in (mask.tobytes()[:-1], mask.tobytes() + b"x"):
                (directory / "gaps-flat-0.bin").write_bytes(data)
                with self.assertRaises(ValueError):
                    evaluate(self.rows, directory)
            (directory / "gaps-flat-0.bin").write_bytes(mask.tobytes())
            self.assertEqual(evaluate(self.rows, directory)["problems"], ["Exposed water pixels in controls"])
            rows = self.rows.copy()
            rows[13] = rows[14].replace("case=ramp", "case=flat")
            with self.assertRaises(ValueError):
                evaluate(rows, directory)
            for idx, old, new in ((10, "top-left-msb", "unknown"), (10, " gapMask=top-left-msb", ""),
                                  (13, "extent=1", "extent=2"), (13, "lod3=0", "lod3=1"),
                                  (13, " lod4=0", ""), (14, "extent=0", "extent=1")):
                rows = self.rows.copy()
                rows[idx] = rows[idx].replace(old, new)
                with self.subTest(old=old), self.assertRaises((ValueError, KeyError)):
                    evaluate(rows, directory)

    def test_connected_and_dotted_shapes_are_separate(self):
        diagonal = shape([i * WIDTH + i for i in range(100, 200)])
        self.assertEqual((diagonal["largest_component_px"], diagonal["aligned_components"]), (100, 0))
        for dx, dy in ((0, 20), (20, 0), (23, -5), (11, 13)):
            with self.subTest(dx=dx, dy=dy):
                line = shape([(200 + i * dy) * WIDTH + 400 + i * dx + j for i in range(9) for j in range(3)])
                self.assertEqual((line["largest_component_px"], line["aligned_components"]), (3, 9))
                self.assertGreater(line["aligned_span_px"], 100)
        for points in [[(3, 90), (50, 90), (70, 190)], [(10, 100), (15, 100), (20, 100)]]:
            self.assertEqual(shape([y * WIDTH + x for x, y in points])["aligned_components"], 0)
        dense = shape([200 * WIDTH + i for i in range(1, 1200, 2)])
        self.assertEqual((dense["components"], dense["largest_component_px"]), (600, 1))
        self.assertTrue(dense["alignment_sampled"])
        self.assertEqual(dense["aligned_components"], 512)

    def test_examples_are_bounded_and_include_largest_component(self):
        self.use_masks()
        with tempfile.TemporaryDirectory() as name:
            for i in range(12):
                step = 1 if i == 11 else 7
                mask = Image.new("1", (WIDTH, HEIGHT))
                for j in range(12):
                    mask.putpixel((100 + step * j, 100), 1)
                (Path(name) / f"gaps-position-8-{i}.bin").write_bytes(mask.tobytes())
                self.rows[i - 13] = self.rows[i - 13].replace("gaps=0 lod0=0", "gaps=12 lod0=12").replace(
                    "extent=0", f"extent={11 * step + 1}")
            waves = evaluate(self.rows, Path(name))["coverage"]["waves"]
        self.assertEqual((waves["measured_frames"], waves["unknown_frames"]), (12, 0))
        self.assertEqual((waves["largest_component_px"], waves["aligned_components"]), (12, 12))
        self.assertEqual(len(waves["examples"]), 8)
        self.assertIn(11, [e["sample"] for e in waves["examples"]])
        self.assertTrue(all(len(e["xy"]) == 8 for e in waves["examples"]))

    def test_legacy_first_and_earliest_peak_only_when_image_agrees(self):
        for i, count in enumerate([1, 2, 2]):
            self.rows[i - 13] = self.rows[i - 13].replace("gaps=0 lod0=0", f"gaps={count} lod0={count}")
            self.rows[i - 13] += f" extent={count}"
        self.assertIsNone(evaluate(self.rows)["coverage"]["waves"]["largest_component_px"])
        with tempfile.TemporaryDirectory() as name:
            directory = Path(name)
            image = Image.new("RGB", (WIDTH, HEIGHT))
            image.putpixel((3, 5), (255, 0, 255))  # Sky is outside the measurement.
            image.putpixel((5, 120), (247, 5, 247))
            image.save(directory / "ocean-position-8-first.png")
            image.putpixel((6, 120), (255, 0, 255))
            image.save(directory / "ocean-position-8-worst.png")
            waves = evaluate(self.rows, directory)["coverage"]["waves"]
            self.assertEqual((waves["measured_frames"], waves["unknown_frames"]), (2, 1))
            self.assertEqual([e["sample"] for e in waves["examples"]], [1, 0])
            self.assertEqual(waves["largest_component_px"], 2)
            image.putpixel((100, 120), (255, 0, 255))
            image.save(directory / "ocean-position-8-worst.png")
            result = evaluate(self.rows, directory)
            self.assertEqual(result["coverage"]["waves"]["unknown_frames"], 2)
            self.assertEqual(result["waves"]["total_gaps"], 5)
            self.assertTrue(result["problems"])


if __name__ == "__main__":
    unittest.main()
