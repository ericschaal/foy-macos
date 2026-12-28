from pathlib import Path
import tempfile
import unittest

from report import presentation_metrics, summarize, window_metrics


def samples(ids):
    return [dict(time=i / 60, id=value) for i, value in enumerate(ids)]


def drawables(ids):
    # The marker for frame i is read the next time its surface becomes available.
    surfaces = [7, 8, 9, 7, 9, 8, 7, 8, 9]
    last = {}
    events = []
    for i, surface in enumerate(surfaces):
        events.append(dict(drawable=100+i, resource=surface, time=10+i/60,
                           previous=last.get(surface, -1)))
        last[surface] = ids[i] if i < len(ids) else -1
    return events


class FrameOrder(unittest.TestCase):
    def test_presented_content_can_go_back_with_ordered_timestamps(self):
        events = drawables([1, 2, 3, 2, 5, 6])
        report = presentation_metrics(events[::-1], 6)
        self.assertEqual(report["reversals"], 1)
        self.assertEqual(report["examples"], [[2, 3, 2, 5]])
        self.assertEqual(report["p99_ms"], 16.67)

    def test_presented_stale_frame_is_detected_even_without_a_reversal(self):
        events = drawables([1, 2, 2, 4, 5, 6])
        report = presentation_metrics(events, 6)
        self.assertEqual(report["reversals"], 0)
        self.assertEqual(report["content_mismatches"], 1)
        events[2]["time"] = 0
        report = presentation_metrics(events, 6)
        self.assertEqual((report["skipped"], report["content_mismatches"]), (1, 0))

    def test_presentation_order_is_independent_of_capture_and_callbacks(self):
        events = drawables([1, 2, 3, 4, 5, 6])
        self.assertEqual(window_metrics(samples([1, 2, 3, 2, 5, 6]), 6)["reversals"], 1)
        self.assertEqual(presentation_metrics(events[::-1], 6)["reversals"], 0)
        events[2]["time"], events[3]["time"] = events[3]["time"], events[2]["time"]
        self.assertEqual(presentation_metrics(events, 6)["reversals"], 1)
        events[3]["time"] = 0
        report = presentation_metrics(events, 6)
        self.assertEqual((report["skipped"], report["reversals"]), (1, 0))

    def test_broken_presentation_trace_is_inconclusive(self):
        for field, value in (("time", float("nan")), ("time", 10), ("time", -1),
                             ("drawable", 100), ("previous", -1), ("previous", 0)):
            events = drawables([1, 2, 3, 4, 5, 6])
            events[4][field] = value
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                presentation_metrics(events, 6)
        with self.assertRaises(ValueError):
            presentation_metrics(drawables([1, 2, 3, 4, 5, 6])[:-1], 6)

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
