"""Synthetic override windows and disposable settings. No live player or Steam access."""
from contextlib import redirect_stderr
import io
import json
from pathlib import Path
import tempfile
import unittest

from .host import check_taa_override, override_settings, parse_args


class OverrideTests(unittest.TestCase):
    def test_isolated_mode_only(self):
        flags = ["--reload", "--low-memory", "--check-taa", "apply"]
        self.assertEqual(parse_args(flags).check_taa, "apply")
        for mode in ("restart", "presets", "shared", "menu"):
            self.assertEqual(parse_args([*flags[:-1], mode]).check_taa, mode)
        self.assertIsNone(parse_args([]).check_taa)
        self.assertTrue(parse_args(["--reload", "--low-memory", "--temporal", "--shadow-trace"]).temporal)
        incompatible = ["look", "validate", "capture", "flicker", "temporal", "lighting", "shadow-study",
                        "shadow-trace", "controllers", "pad-test"]
        for request in [flags[1:], [flags[0], *flags[2:]], [*flags, "--performance", "single"],
                        *([*flags, "--" + other] for other in incompatible)]:
            with self.subTest(request=request), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                parse_args(request)

    def test_policy_and_off_must_be_present_on_restart(self):
        with tempfile.TemporaryDirectory() as work:
            test, profile = Path(work) / "test", Path(work) / "profile"
            test.mkdir()
            profile.mkdir()
            config = test / "foy-fixes.json"
            choices = profile / "GraphicsSettings.json"
            policy = dict(version=1, aa="taa")
            config.write_text(json.dumps(policy))
            choices.write_text('{"Antialiasing":1}')
            self.assertEqual(override_settings(test, profile, False), 1)
            for value in (1, 3, False, "0", None):
                choices.write_text(json.dumps({"Antialiasing": value}))
                with self.assertRaises(ValueError):
                    override_settings(test, profile, True)
            choices.write_text('{"Antialiasing":0}')
            self.assertEqual(override_settings(test, profile, True), 0)
            for change in (dict(aa="game"), dict(version=True), dict(resolution="game"), dict(window="game")):
                config.write_text(json.dumps(policy | change))
                with self.assertRaises(ValueError):
                    override_settings(test, profile, True)
            config.rename(test / "other.json")
            config.symlink_to(test / "other.json")
            with self.assertRaises(ValueError):
                override_settings(test, profile, True)

    def test_preset_profiles_require_matching_policy_and_complete_final_low(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            policy = root / "foy-fixes.json"
            choices = root / "GraphicsSettings.json"
            low = dict(CurrentPresetIndex=1, Antialiasing=0, TextureQuality=2, ShadowDistance=500.0,
                       ShadowResolution=2, AnisotropicFiltering=0, VolumetricLighting=2, FoliageQuality=0,
                       HBAO=2, VSyncCount=0, FPSLimit=30)
            for mode, aa in (("menu", "game"), ("presets", "taa"), ("shared", "taa-shared")):
                choices.write_text(json.dumps(low))
                for bad in (f'{{"version":1,"aa":"{aa}","aa":"{aa}"}}', "null", "[]",
                            json.dumps(dict(version=1, aa="taa" if aa == "game" else "game"))):
                    policy.write_text(bad)
                    with self.assertRaises(ValueError):
                        override_settings(root, root, False, mode=mode)
                policy.write_text(json.dumps(dict(version=1, aa=aa)))
                self.assertEqual(override_settings(root, root, True, mode=mode), 0)
                for key in low:
                    choices.write_text(json.dumps(low | {key: low[key] + 1}))
                    with self.subTest(key=key, mode=mode), self.assertRaises(ValueError):
                        override_settings(root, root, True, mode=mode)

    @staticmethod
    def sequence(restart=False):
        ready = dict(event="world", private=True, master=True, players=1, spawned=True, loaded=True,
                     host_ready=True, clear=True, control=True, can_save=True, restored=True, video=False)
        sample = dict(event="taa_override", width=1280, height=720, game_aa=0,
                      active=True, motion_depth=True, unchanged=True, advances=16)
        rows = [dict(sample, phase="restart")] if restart else [
            dict(sample, phase="initial", game_aa=1),
            dict(sample, phase="resized", width=1600, height=900),
            dict(sample, phase="restored")]
        return [ready, *rows, dict(event="playable", restored=True)]

    def test_apply_requires_all_three_windows_and_stable_world(self):
        def verify(events):
            return check_taa_override(events, "apply", 1)

        rows = self.sequence()
        self.assertTrue(verify(rows))
        for i in range(len(rows)):
            self.assertFalse(verify(rows[:i] + rows[i+1:]))
        for i, change in [(1, dict(game_aa=0)), (2, dict(game_aa=3)), (3, dict(width=1600)),
                          (2, dict(advances=15)), (2, dict(active=False)), (3, dict(motion_depth=False)),
                          (1, dict(unchanged=False)), (2, dict(game_aa=False)), (3, dict(advances=True))]:
            with self.subTest(change=change):
                self.assertFalse(verify([*rows[:i], rows[i] | change, *rows[i+1:]]))
        self.assertFalse(verify([*rows[:2], dict(rows[0], private=False), rows[0], *rows[2:]]))
        self.assertFalse(verify([*rows[:2], *rows[1:]]))

    def test_restart_requires_saved_off_and_observed_off(self):
        rows = self.sequence(restart=True)
        self.assertTrue(check_taa_override(rows, "restart", 0))
        self.assertFalse(check_taa_override(rows, "restart", 1))
        self.assertFalse(check_taa_override(self.sequence(), "restart", 0))
        rows[1]["game_aa"] = 3
        self.assertFalse(check_taa_override(rows, "restart", 0))

    def test_paired_presets_require_applied_render_quality_and_saved_choices(self):
        for mode in ("presets", "shared", "menu"):
            temporal = mode != "menu"
            ready, sample, end = self.sequence(restart=True)
            low = dict(sample, phase="low", preset=1, mip_limit=2, shadows_m=500.0, anisotropy=0, occlusion=2,
                       unity_level=0, saved=True, intervals=16, effective_aa=3 if temporal else 0,
                       active=temporal, motion_depth=temporal, advances=16 if temporal else 0)
            high = dict(low, phase="high", preset=3, mip_limit=0, shadows_m=700.0, anisotropy=1, occlusion=3,
                        game_aa=2, effective_aa=3 if temporal else 2)
            ultra = dict(high, phase="ultra", preset=4, occlusion=4)
            fxaa = dict(ultra, phase="fxaa", game_aa=1, effective_aa=3 if temporal else 1)
            rows = [ready, low, high, ultra, fxaa, dict(low, phase="low_return"), end]
            self.assertTrue(check_taa_override(rows, mode, 1))
            self.assertFalse(check_taa_override(rows, "menu" if temporal else "presets", 1))
            for idx in range(len(rows)):
                self.assertFalse(check_taa_override(rows[:idx] + rows[idx+1:], mode, 1))
            for change in (dict(intervals=15), dict(advances=0 if temporal else 1), dict(active=not temporal),
                           dict(effective_aa=2 if temporal else 3), dict(saved=False), dict(game_aa=0),
                           dict(game_aa=3), dict(preset=4), dict(occlusion=4), dict(mip_limit=2),
                           dict(anisotropy=True), dict(shadows_m=500), dict(unchanged=False), dict(width=1600)):
                with self.subTest(mode=mode, change=change):
                    self.assertFalse(check_taa_override([*rows[:2], high | change, *rows[3:]], mode, 1))
            self.assertFalse(check_taa_override([*rows[:2], dict(ready, clear=False), ready, *rows[2:]], mode, 1))
            self.assertFalse(check_taa_override([*rows[:2], ultra, high, *rows[4:]], mode, 1))
