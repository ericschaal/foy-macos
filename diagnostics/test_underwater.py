"""Synthetic camera diagnostics. No player, profile or capture dependency."""
import json
import math
from pathlib import Path
import random
import struct
import tempfile
import unittest

from .underwater import underwater_report


PHASES = ("air", "shallow", "deep", "seabed", "volume-off", "repeat", "up", "return")
WIDTH, HEIGHT = 23, 13
PIXELS = WIDTH * HEIGHT


def image(scale=1., fog=False, alpha=1.):
    data = bytearray()
    for i in range(PIXELS):
        x = scale * (.1 + .3 * i / PIXELS)
        data.extend(struct.pack("<4e", x * .6, x, x + (.12 if fog else 0.), alpha))
    return data


def capture(folder):
    events = []
    for phase in PHASES:
        wet = phase not in ("air", "return")
        density = [.02, .03, .04]
        events.append(dict(event="dive", phase=phase, camera=True, underwater=False,
                           y=-2 if wet else 3, height=-1 if wet else 2, attached=True,
                           active=wet, volume=phase != "volume-off", effect_shader=True,
                           mask_shader=True, material=wet, full_screen=wet and phase != "shallow",
                           factor=.2, source=[.1, .15, .2], density=density,
                           effect_density=density if wet else [0]*3, masks=int(wet), passes=int(wet),
                           width=WIDTH, height_px=HEIGHT, mask_width=WIDTH, depth_width=WIDTH,
                           hdr=True, msaa=False, samples=0, extra="hidden"))
        events.append(dict(event="water_pass", phase=phase, spans=wet))
        for plane in ("opaque", "filtered", "before", "after"):
            scale = {"return": .85, "repeat": 1.08}.get(phase, 1.)
            color = image(scale, fog=wet and plane == "after", alpha=float(phase != "volume-off"))
            (folder / f"{phase}-{plane}.rgba16f").write_bytes(color)
    return events


class UnderwaterTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name)
        self.events = capture(self.path)

    def report(self, events=None):
        result = underwater_report(self.events if events is None else events, self.path)
        text = json.dumps(result, allow_nan=False)
        self.assertNotIn("hidden", text)
        self.assertNotIn(str(self.path), text)
        return result

    def test_complete_ordered_views_with_motion_and_zero_alpha(self):
        self.events.insert(3, dict(event="other", phase="hidden"))
        result = self.report()
        self.assertTrue(result["ok"])
        self.assertEqual(tuple(result["views"]), PHASES)
        for phase, view in result["views"].items():
            wet = phase not in ("air", "return")
            self.assertEqual(view["changed"], PIXELS if wet else 0)
            self.assertAlmostEqual(view["mean_abs_rgb_change"], .04 if wet else 0, places=4)
            self.assertGreater(view["before"]["luma_sd"], 0)
            self.assertEqual(view["after"]["black"], 0)

    def test_exact_coverage(self):
        rows = self.events
        for bad in ([], rows[:-1], rows[2:], rows + rows[-2:], rows[:1] + rows[2:4] + rows[1:2] + rows[4:],
                    [dict(rows[0], phase="hidden")] + rows[1:], [None], None):
            result = self.report(bad) if bad is not None else underwater_report(None, self.path)
            self.assertFalse(result["ok"])

    def test_camera_pass_fog_and_restoration(self):
        for idx, changes in (
            (0, dict(underwater=True)), (0, dict(camera=1)), (1, dict(spans=True)),
            (2, dict(height=None)), (2, dict(active=False)), (3, dict(spans=False)),
            (4, dict(full_screen=False)), (4, dict(material=False)), (4, dict(factor=math.nan)),
            (4, dict(source=[.1, .2])), (4, dict(density=[0]*3)), (4, dict(effect_density=[.2]*3)),
            (4, dict(effect_shader=False)), (4, dict(mask_shader=False)), (4, dict(depth_width=0)),
            (4, dict(mask_width=WIDTH+1)), (4, dict(masks=True)), (4, dict(passes=2)),
            (6, dict(volume=False)), (8, dict(volume=True)), (10, dict(volume=False)), (10, dict(y=-8)),
            (12, dict(width=True)), (12, dict(height_px=0)), (12, dict(width=HEIGHT, height_px=WIDTH)),
            (14, dict(y=-1)), (14, dict(passes=1)), (14, dict(msaa=True)), (14, dict(hdr=False)),
        ):
            with self.subTest(index=idx, field=list(changes)):
                rows = list(self.events)
                rows[idx] = dict(rows[idx], **changes)
                self.assertFalse(self.report(rows)["ok"])

    def test_fog_cannot_hide_a_black_or_flat_input(self):
        for plane in ("opaque", "filtered", "before", "after"):
            target = self.path / f"seabed-{plane}.rgba16f"
            original = target.read_bytes()
            for value in (0, .2):
                target.write_bytes(struct.pack("<4e", value, value, value, 1)*PIXELS)
                result = self.report()
                self.assertFalse(result["ok"])
                view = result["views"]["seabed"]
                self.assertEqual(view[plane]["black"], 0 if value else PIXELS)
                if plane != "after":
                    self.assertTrue(view["after"]["ok"])
            target.write_bytes(original)

    def test_partial_black_and_nonfinite_or_saturated_pixels(self):
        target = self.path / "shallow-before.rgba16f"
        data = image()
        data[:8*30] = struct.pack("<4e", -0., 0, 0, 1)*30
        target.write_bytes(data)
        result = self.report()
        self.assertFalse(result["ok"])
        self.assertEqual(result["views"]["shallow"]["before"]["black"], 30)
        for index, value in ((0, math.nan), (1, math.inf), (2, -math.inf), (3, math.nan), (0, 65504)):
            data = image()
            struct.pack_into("<e", data, len(data)-8+index*2, value)
            target.write_bytes(data)
            result = self.report()
            self.assertFalse(result["ok"])
            key = "saturated" if math.isfinite(value) else "nonfinite"
            self.assertEqual(result["views"]["shallow"]["before"][key], 1)

    def test_random_or_inconsistent_colour(self):
        target = self.path / "deep-filtered.rgba16f"
        rng = random.Random(13)
        target.write_bytes(b"".join(struct.pack("<4e", rng.random(), rng.random(), rng.random(), 1)
                                    for _ in range(PIXELS)))
        self.assertFalse(self.report()["ok"])
        target.write_bytes(image())
        for phase in ("seabed", "repeat", "return"):
            path = self.path / f"{phase}-opaque.rgba16f"
            original = path.read_bytes()
            path.write_bytes(image(scale=4))
            result = self.report()
            self.assertFalse(result["ok"])
            self.assertFalse(result["views"][phase]["consistent"])
            path.write_bytes(original)

    def test_dynamic_depth_and_dim_but_nonzero_signal_against_volume_control(self):
        for row in self.events[::2]:
            if row["phase"] in ("seabed", "volume-off", "repeat"):
                row.update(y=-14, height=-13.9)
        self.assertTrue(self.report()["ok"])
        for phase in ("seabed", "repeat"):
            (self.path / f"{phase}-filtered.rgba16f").write_bytes(image(scale=.04))
        result = self.report()
        self.assertFalse(result["ok"])
        self.assertTrue(result["views"]["volume-off"]["ok"])
        self.assertTrue(result["views"]["seabed"]["filtered"]["ok"])
        self.assertFalse(result["views"]["seabed"]["consistent"])

    def test_active_pass_must_change_color_and_controls_must_not(self):
        target = self.path / "up-after.rgba16f"
        target.write_bytes(image(alpha=0))
        self.assertFalse(self.report()["ok"])
        target.write_bytes(image(fog=True))
        (self.path / "return-after.rgba16f").write_bytes(image(fog=True))
        self.assertFalse(self.report()["ok"])

    def test_missing_truncated_oversized_or_linked_planes(self):
        target = self.path / "air-opaque.rgba16f"
        for data in (image()[:-2], image() + b"x"):
            target.write_bytes(data)
            self.assertFalse(self.report()["ok"])
        target.unlink()
        self.assertFalse(self.report()["ok"])
        target.symlink_to(self.path / "air-before.rgba16f")
        self.assertFalse(self.report()["ok"])
