"""Verify the display, quality and resource tables against the Windows player."""
from collections import defaultdict
from copy import deepcopy
import gc
import json
import os
from pathlib import Path
import tempfile
import unittest

import UnityPy

import assemble
from graphics import warmup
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

    @unittest.skipUnless(os.environ.get("FOY_CANDIDATE_DIR"), "Requires a staged Mac conversion")
    def test_shader_catalog_preserves_all_original_keys_and_only_refers_to_planned_shaders(self):
        root = Path(os.environ["FOY_CANDIDATE_DIR"])
        data = root / APP_NAME / "Contents/Resources/Data"
        receipt = json.loads((root / "manifest.json").read_bytes())["warmup"]
        rows = [line.split("\t") for line in (data.parent / "FOYWarmup.tsv").read_text().splitlines()]
        names = {row[2] for row in rows}

        def table(folder):
            file = UnityPy.load(str(folder / "globalgamemanagers")).file
            resource, = (o for o in file.objects.values() if o.type.name == "ResourceManager")
            return [x.path for x in file.externals], resource.read_typetree()["m_Container"]

        old_files, old = table(assemble.DATA)
        files, current = table(data)
        self.assertEqual(files, old_files)
        self.assertEqual([(k, v) for k, v in current if not k.startswith("foyshaderwarmup/")], old)
        aliases = [(k, v) for k, v in current if k.startswith("foyshaderwarmup/")]
        self.assertEqual(aliases, [(f"foyshaderwarmup/{i:04d}", v)
                                   for i, v in enumerate(receipt["shader_resources"])])
        selected = defaultdict(set)
        for _, ref in aliases:
            i = ref["m_FileID"]
            self.assertTrue(1 <= i <= len(files))
            selected[files[i - 1]].add(ref["m_PathID"])
        self.assertEqual(sum(map(len, selected.values())), len(aliases))
        found, programs = {}, {}
        for filename, ids in selected.items():
            path = data / filename
            if filename.casefold() == "library/unity default resources":
                path = data.parent / "unity default resources"
            file = UnityPy.load(str(path)).file
            for pid in ids:
                obj = file.objects[pid]
                self.assertEqual(obj.type.name, "Shader")
                tree = obj.read_typetree()
                parsed = tree["m_ParsedForm"]
                found[filename, pid] = parsed["m_Name"]
                if receipt.get("format") == 2:
                    self.assertIn(14, tree["platforms"])
                    programs[filename, pid] = list(warmup.passes(parsed))
            del obj, file
            gc.collect()
        self.assertEqual(names, set(found.values()))
        self.assertEqual(len(names), receipt["shader_names"])
        if receipt.get("format") == 2:
            catalog = {key: (files[ref["m_FileID"] - 1], ref["m_PathID"]) for key, ref in aliases}
            used = set()
            for _, kind, name, _, keywords, slot in rows:
                self.assertRegex(slot, r"^[0-9]{4}$")
                key = "foyshaderwarmup/" + slot
                self.assertIn(key, catalog)
                source = catalog[key]
                self.assertEqual(found[source], name, key)
                # Same-name assets can have incompatible programs. Check the
                # pass on the object Unity will actually load for this key.
                keys = tuple(keywords.split())
                self.assertTrue(any(warmup.PASSES[g.tag] == int(kind) and g.match(set(keys)) == keys
                                    for g in programs[source]), key)
                used.add(key)
            self.assertEqual(used, set(catalog))
