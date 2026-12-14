"""Synthetic turn, exposure and history traces for the offline pan measurement."""
import json
from pathlib import Path
import tempfile
import unittest

from PIL import Image

from .pan import analyze


def write_rows(folder, rows):
    (folder / "events.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))


class PanTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.size = 96, 54
        self.events = [dict(event="temporal", supported=True, shader=True, motion_vectors=True,
                            targets=8, passes=2), dict(event="unrelated", info="private marker")]
        for aa in (1, 3):
            for kind, count, turn in (("flicker", 120, 0), ("pan", 90, 7.2)):
                self.events.append(dict(event=kind, aa=aa, count=count, turn=turn, return_angle=0.,
                                        travel=0., jittered=count if aa == 3 else 0,
                                        width=self.size[0], height=self.size[1], mip_limit=2))
            self.series(aa)
        write_rows(self.root, self.events)

    def series(self, aa, back=55, *, flat=False):
        folder = self.root / f"pan-{aa}"
        folder.mkdir(exist_ok=True)
        rows = []
        with (folder / "flicker.rgba").open("wb") as stream:
            for i in range(90):
                turn = min(18, max(0, i - 12)) if i < back else 0
                rows.append(dict(event="flicker_frame", yaw=turn * .4, i=i, frame=100 + i,
                                 width=self.size[0], height=self.size[1], t=i / 30))
                # The two sides have opposite contrast. Add the same 4-level
                # exposure change to both sides after returning to zero.
                mix = turn / 18
                if aa == 3 and back <= i < back + 3:
                    mix = (.25, .125, -.0625)[i - back]
                offset = 4 if back <= i < back + 3 else 0
                left, right = round(40 + 160 * mix) + offset, round(200 - 160 * mix) + offset
                frame = Image.new("L", self.size, left)
                frame.paste(right, (48, 0, 96, 54))
                if aa == 3 and i % 2:
                    frame.paste(255, (0, 0, 24, 54))  # Motion in just one capture.
                if flat:
                    frame.paste(90, (0, 0, 96, 54))
                stream.write(frame.convert("RGBA").tobytes())
        write_rows(folder, rows)
        return rows

    def test_signed_retention_uses_identical_support_and_removes_exposure_offset(self):
        report = analyze(self.root)
        self.assertTrue(report["ok"])
        self.assertNotIn("private marker", json.dumps(report))
        self.assertNotIn(str(self.root), json.dumps(report))
        self.assertEqual(report["shared_pixels"], 72 * 54)
        self.assertEqual(report["fxaa"]["response"][0]["retained_pct"], 0)
        self.assertEqual(report["fxaa"]["response"][0]["rms"], 4)
        self.assertEqual(report["taa"]["baseline_rms"], 0)
        response = report["taa"]["response"]
        self.assertEqual([r["retained_pct"] for r in response[:4]], [25, 12.5, -6.25, 0])
        self.assertEqual(response[0]["error_ge20_pct"], 100)
        self.assertEqual(response[3]["error_ge20_pct"], 0)
        self.assertEqual([r["ms"] for r in response[:4]], [0, 33.33, 66.67, 100])
        self.assertEqual(response[-1]["excess_rms"], 0)

    def test_uses_the_returned_pose_and_checks_all_steps(self):
        rows = self.series(3, back=56)
        report = analyze(self.root)
        self.assertEqual(report["taa"]["return_frame"], 56)
        self.assertEqual(report["taa"]["response"][0]["retained_pct"], 25)
        folder = self.root / "pan-3"
        for i, change in [(1, dict(yaw=1.)), (15, dict(yaw=.8)), (44, dict(yaw=0.)),
                          (76, dict(yaw=.2)), (59, dict(frame=155))]:
            modified = rows.copy()
            modified[i] = dict(rows[i], **change)
            write_rows(folder, modified)
            self.assertFalse(analyze(self.root)["ok"])

    def test_rejects_moved_camera_or_unverified_temporal_history(self):
        for change in (dict(return_angle=10.), dict(jittered=0), dict(turn=9.6), dict(mip_limit=0)):
            write_rows(self.root, [*self.events[:-1], dict(self.events[-1], **change)])
            result = analyze(self.root)
            self.assertFalse(result["ok"])
            self.assertNotIn("taa", result)

    def test_no_contrast_or_truncated_capture_gives_no_estimate(self):
        self.series(3, flat=True)
        self.assertFalse(analyze(self.root)["ok"])
        (self.root / "pan-3" / "flicker.rgba").write_bytes(b"short")
        self.assertFalse(analyze(self.root)["ok"])


if __name__ == "__main__":
    unittest.main()
