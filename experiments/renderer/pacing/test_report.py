from pathlib import Path
import tempfile
import unittest

from report import summarize, window_metrics


def samples(ids):
    return [dict(time=i / 60, id=value) for i, value in enumerate(ids)]


class FrameOrder(unittest.TestCase):
    def test_return_and_forward_gap(self):
        report = window_metrics(samples([-1, 1, 2, 3, 2, 5, 6, 6, -1]), 6)
        self.assertEqual(report["reversals"], 1)
        self.assertEqual(report["returns"], 1)
        self.assertEqual(report["examples"], [[2, 3, 2, 5]])
        self.assertEqual(report["holds"], 1)
        self.assertEqual(report["gaps"], 1)

    def test_holds_and_skips_are_not_reversals(self):
        self.assertEqual(window_metrics(samples([1, 1, 2, 4, 5]), 5)["reversals"], 0)

    def test_unreliable_capture_fails(self):
        for ids in ([-1, -1], [1, 2, -1, 4, 5], [1, 2, 6], [1, 2, 3]):
            with self.assertRaises(ValueError):
                window_metrics(samples(ids), 5)
        broken = samples([1, 2, 3, 4, 5])
        broken[3]["time"] = 0
        with self.assertRaises(ValueError):
            window_metrics(broken, 5)

    def test_output_mismatch_and_missing_marker(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "walk.csv"
            path.write_text("frame,time,draws,passes,input,output\n"
                            "33,0,9,3,-1,1\n34,.02,8,2,-1,2\n35,.04,7,2,-1,1\n")
            self.assertEqual(summarize(path, 3, False, False)["output_mismatches"], 1)
            with self.assertRaises(ValueError):
                summarize(path, 3, True, False)
            with self.assertRaises(ValueError):
                summarize(path, 4, False, False)

    def test_bad_window_order_is_separate_from_rendering(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "walk.csv"
            path.write_text("frame,time,draws,passes,input,output\n" + "".join(
                f"{i+90},{i/60},15,4,{i},{i}\n" for i in range(1, 6)))
            window = path.with_suffix(".csv.window")
            window.write_text("time,id\n1,-1\n2,1\n3,2\n4,3\n5,2\n6,5\n7,-1\n")
            result = summarize(path, 5, True, True)
            self.assertEqual(result["input_mismatches"], 0)
            self.assertEqual(result["output_mismatches"], 0)
            self.assertEqual(result["window"]["examples"], [[2, 3, 2, 5]])
            path.write_text(path.read_text().replace("93,", "95,"))
            with self.assertRaisesRegex(ValueError, "Missing Unity update"):
                summarize(path, 5, True, True)


if __name__ == "__main__":
    unittest.main()
