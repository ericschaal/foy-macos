"""Verify the display and quality defaults against the actual Windows settings."""
from copy import deepcopy
import json
import os
from pathlib import Path
import tempfile
import unittest

import UnityPy

import assemble
from paths import APP_NAME


def original_settings(path):
    return {obj.type.name: obj.read_typetree() for obj in UnityPy.load(str(path)).objects
            if obj.type.name in {"PlayerSettings", "QualitySettings"}}


class PlayerDefaults(unittest.TestCase):
    def setUp(self):
        self.source = original_settings(assemble.DATA / "globalgamemanagers")

    def check_defaults(self, player, compact):
        expected = deepcopy(self.source)
        expected["PlayerSettings"]["resizableWindow"] = True
        if compact:
            expected["QualitySettings"]["m_QualitySettings"][0].update(
                streamingMipmapsMemoryBudget=1536.0, asyncUploadBufferSize=64)
        self.assertEqual(original_settings(player), expected)

    def test_only_window_resizing_and_optional_memory_budgets_can_change(self):
        for compact in (True, False):
            with self.subTest(compact=compact), tempfile.TemporaryDirectory() as work:
                target = Path(work) / "globalgamemanagers"
                assemble.settings(target, compact=compact)
                self.check_defaults(target, compact)

    @unittest.skipUnless(os.environ.get("FOY_CANDIDATE_DIR"), "Requires a staged Mac conversion")
    def test_candidate_keeps_the_games_screen_and_quality_defaults(self):
        root = Path(os.environ["FOY_CANDIDATE_DIR"])
        manifest = json.loads((root / "manifest.json").read_bytes())
        self.assertIn(manifest["memory"], ("game", "compact"))
        self.check_defaults(root / APP_NAME / "Contents/Resources/Data/globalgamemanagers",
                            manifest["memory"] == "compact")
