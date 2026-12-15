"""Synthetic camera and depth readback tests. No Unity or Steam client."""
from array import array
import json
import math
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from .host import check_shadow_trace
from .shadow_trace import cascade, highpass_correlation, load_trace, point, verify_trace


class TraceTests(unittest.TestCase):
    def test_perspective_and_reversed_depth(self):
        for reversed_z in (True, False):
            info = dict(near=.05, far=800, fov=60, aspect=16/9, reversed=reversed_z)
            for d in (.05, 2, 5, 50, 500, 800):
                t = (1/d - 1/info["far"]) / (1/info["near"] - 1/info["far"])
                x, y, z = point(info, .75, .25, t if reversed_z else 1-t)
                self.assertAlmostEqual(z, d)
                self.assertAlmostEqual(y, d * math.tan(math.pi/6) * .5)
                self.assertAlmostEqual(x, y * info["aspect"])

    def test_membership_and_missing_or_overlapping_ranges(self):
        spheres = [(0, 0, c, r) for c, r in [(2, 3), (6, 8), (12, 16), (25, 30)]]
        for z, i in ((1, 0), (5, 1), (12, 1), (25, 2), (36, 3), (100, 4)):
            self.assertEqual(cascade((0, 0, z), spheres), i)
        with self.assertRaises(ValueError):
            cascade((0, 0, 2), [spheres[0], (0, 0, 6, 1), *spheres[2:]])

    def test_correlation_excludes_linear_drift(self):
        left = [[7, 5], [2, 7], [8, 2], [4, 8]]
        right = [[10 - x + i for x in frame] for i, frame in enumerate(left)]
        self.assertEqual(highpass_correlation(left, left), 1)
        self.assertEqual(highpass_correlation(left, right), -1)
        self.assertIsNone(highpass_correlation(left, [[3, 5]]*4))

    def test_incomplete_or_blank_readbacks_fail(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            frame = [[[1, 0, 0, .1], [0, 1, 0, .2], [0, 0, 1, .3]]]*4
            info = dict(near=.05, far=500, aspect=16/9, fov=60, reversed=True, depth_index=1,
                        matrices=[frame]*3)
            files = {"shadow.json": json.dumps(info).encode(),
                     "mask.r8": bytes(range(144))*3,
                     "depth.f32": array("f", [.25, .75]*72).tobytes()}
            for name, content in files.items():
                (root / name).write_bytes(content)
            self.assertEqual(load_trace(root, 16, 9, 3)[0], info)
            for name, content in files.items():
                for bad in (content[:-1], bytes(len(content))):
                    (root / name).write_bytes(bad)
                    with self.assertRaises((ValueError, UnicodeError)):
                        load_trace(root, 16, 9, 3)
                (root / name).write_bytes(content)
            (root / "mask.r8").write_bytes(bytes(144) + files["mask.r8"][144:])
            with self.assertRaisesRegex(ValueError, "at frame 0"):
                load_trace(root, 16, 9, 3)

    def test_require_complete_color_frames_matching_shadow_resolution(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rows = [dict(event="flicker_frame", width=16, height=9, t=i/30, frame=50+i, i=i) for i in range(5)]
            (root / "events.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
            (root / "flicker.rgba").write_bytes(bytes(16 * 9 * 4 * 5))
            with self.assertRaisesRegex(ValueError, "dimensions differ"):
                verify_trace(root, 32, 18, 5)
            (root / "flicker.rgba").write_bytes(bytes(16 * 9 * 4 * 4))
            with self.assertRaisesRegex(ValueError, "Truncated"):
                verify_trace(root, 16, 9, 5)

    @patch("experiments.player.shadow_trace.verify_trace")
    def test_trace_requires_five_matching_passes_with_correct_splits_and_aa(self, verify):
        base = dict(event="shadow_trace", count=90, travel=0, turn=0, width=1280, height=720,
                    mip_limit=2, fog_active=True, volume=2, blur_scattering=True, blur_light=False,
                    occlusion_active=True, occlusion=2, resolution=1, shadow=2, shadows=2, filter=0,
                    projection=1, cascades=4, probes=True, distance=500, split_m=[4, 20, 65],
                    cloud_shadows=True, aa=1, jittered=0)
        views = [dict(base, case="reference"), dict(base, case="geometric", split_m=[4, 20, 100]),
                 dict(base, case="balanced", split_m=[4, 20, 100]),
                 dict(base, case="projection", projection=0), dict(base, case="repeat")]
        cascades = [dict(event="cascade", case=view["case"], i=i, atlas=4096, height=4096)
                    for view in views for i in range(4)]
        root = Path("trace")
        self.assertTrue(check_shadow_trace(views + cascades, root))
        self.assertEqual(verify.call_count, 5)
        self.assertFalse(check_shadow_trace(views + cascades[:-1], root))
        for i, change in [(0, dict(jittered=1)), (1, dict(split_m=[4, 20, 65])),
                          (2, dict(turn=.1)), (3, dict(projection=1)), (4, dict(aa=3))]:
            other = views.copy()
            other[i] = dict(views[i], **change)
            self.assertFalse(check_shadow_trace(other + cascades, root))
        taa = [dict(view, aa=3, jittered=90) for view in views]
        support = dict(event="temporal", supported=True, motion_vectors=True, targets=4, shader=True, passes=2)
        self.assertFalse(check_shadow_trace(taa + cascades, root, temporal=True))
        self.assertTrue(check_shadow_trace([support] + taa + cascades, root, temporal=True))
        taa[3]["jittered"] -= 1
        self.assertFalse(check_shadow_trace([support] + taa + cascades, root, temporal=True))
        verify.side_effect = ValueError("Invalid plane")
        self.assertFalse(check_shadow_trace(views + cascades, root))
