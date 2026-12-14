"""Synthetic sloping plane with two independent shadow boundaries."""
import json
from pathlib import Path
import struct
import tempfile
import unittest

from .cascade_edge import analyze


class CascadeEdgeTests(unittest.TestCase):
    region = (35, 0, 26, 54)

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def write_trace(self, *, flip=True, cliff=False, partial=True):
        w, h, count = 96, 54, 5
        # Eye depth falls by 5 cm per row. The sphere ends between rows 16/17.
        # Close Fit ends at 2 + (50-2)*.1 = 6.8 m between rows 34/35.
        rows = list(range(h))
        order = rows[::-1] if flip else rows
        z = [8.515 - y*.05 + (.25 if cliff and y <= 16 else 0) for y in rows]
        depth = b"".join(struct.pack("<f", (1/z[y] - .01) / (.5 - .01))*w for y in order)
        matrix = [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0]]
        info = dict(near=2, far=100, fov=2, reversed=True, aspect=w/h, depth_index=2,
                    matrices=[[matrix]*4]*count)
        frames = [dict(event="flicker_frame", width=w, height=h, t=i/30, frame=10+i, i=i)
                  for i in range(count)]
        events = []
        for case, boundary in (("reference", 16), ("projection", 34)):
            path = self.root / case
            path.mkdir(exist_ok=True)
            (path / "shadow.json").write_text(json.dumps(info))
            (path / "events.jsonl").write_text("".join(json.dumps(r)+"\n" for r in frames))
            (path / "depth.f32").write_bytes(depth)
            mask = bytearray()
            color = bytearray()
            for frame in range(count):
                values = [20 + frame + min(y, boundary) + (40 + 3*(y-boundary-1) if y > boundary else 0)
                          for y in rows]
                mask.extend(b"".join(bytes([values[y] if partial else 255*(y > boundary)])*w
                                     for y in order))
                color.extend(b"".join(bytes([v, 0, 0, 255])*w for v in values))
            (path / "flicker.rgba").write_bytes(color)
            (path / "mask.r8").write_bytes(mask)
            events.append(dict(event="shadow_trace", case=case, count=count, turn=0, travel=0,
                               width=w, height=h, projection=int(case == "reference"),
                               cascades=4, distance=50, split_m=[5, 15, 30]))
            events.extend(dict(event="cascade", case=case, i=i, sphere=[0, 0, 0, radius])
                          for i, radius in enumerate((7.675, 14, 30, 50)))
        (self.root / "events.jsonl").write_text("".join(json.dumps(r)+"\n" for r in events))

    def test_move_the_edge_and_measure_the_same_columns_in_both_controls(self):
        for flip in (True, False):
            with self.subTest(flip=flip):
                self.write_trace(flip=flip)
                result = analyze(self.root, self.region, expected=5, flip=flip)
                self.assertEqual(result["columns"], 26)
                for case, y, control in (("reference", 16, 3), ("projection", 34, 1)):
                    line = result["cases"][case]["predicted"]
                    self.assertEqual(line["first"], [35, y])
                    self.assertEqual(line["last"], [60, y])
                    for side, expected in (("far", 1), ("boundary", 40), ("near", 3)):
                        self.assertEqual(line[side]["depth_m"], .05)
                        self.assertEqual(line[side]["partial_pairs"], 26*5)
                        for key in ("mask", "partial_mask", "red"):
                            self.assertEqual(line[side][key], expected)
                            self.assertEqual(result["cases"][case]["control"][side][key], control)

    def test_saturated_mask_has_no_partial_pairs(self):
        self.write_trace(partial=False)
        boundary = analyze(self.root, self.region, expected=5)["cases"]["reference"]["predicted"]["boundary"]
        self.assertEqual(boundary["mask"], 255)
        self.assertEqual(boundary["partial_pairs"], 0)
        self.assertIsNone(boundary["partial_mask"])

    def test_reject_terrain_step_wrong_orientation_and_missing_control(self):
        self.write_trace(cliff=True)
        with self.assertRaisesRegex(ValueError, "smooth surface"):
            analyze(self.root, self.region, expected=5)
        self.write_trace()
        with self.assertRaisesRegex(ValueError, "smooth surface"):
            analyze(self.root, self.region, expected=5, flip=False)
        events = self.root / "events.jsonl"
        events.write_text("".join(r for r in events.read_text().splitlines(True)
                                  if json.loads(r)["case"] != "projection"))
        with self.assertRaisesRegex(ValueError, "reference and projection"):
            analyze(self.root, self.region, expected=5)
