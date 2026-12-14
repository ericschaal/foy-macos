"""Use disposable player layouts and simulated process checks."""
import json
import os
from pathlib import Path
import plistlib
import stat
import tempfile
import unittest

import mac_settings as settings


class SettingsTests(unittest.TestCase):
    def setUp(self):
        scratch = Path(__file__).absolute().parent / ".build/taa-review"
        scratch.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=scratch)
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.home = self.root / "home"
        self.home.mkdir()
        self.support = self.home / "Library/Application Support"
        self.legacy = self.support / settings.COMPANY / settings.GAME
        self.profile = self.support / settings.IDENTIFIER
        self.prefs = self.profile / settings.PREFS
        self.backup = self.profile / settings.BACKUP
        contents = self.root / "out" / (settings.GAME + ".app") / "Contents"
        self.executable = contents / "MacOS" / settings.EXE
        self.executable.parent.mkdir(parents=True)
        self.executable.touch(mode=0o755)
        self.plist = contents / "Info.plist"
        self.plist.write_bytes(plistlib.dumps(dict(CFBundleIdentifier=settings.IDENTIFIER,
                                                 CFBundleName=settings.GAME,
                                                 CFBundleExecutable=settings.EXE)))
        self.identity = contents / "Resources/Data/app.info"
        self.identity.parent.mkdir(parents=True)
        self.identity.write_text(settings.COMPANY + "\n" + settings.GAME)
        self.manifest = self.root / "out/manifest.json"
        self.manifest.write_text(json.dumps(dict(bundle_identifier=settings.IDENTIFIER,
                                                 game=settings.GAME, diagnostic=False, arch="arm64")))

    def command(self, pgrep=lambda: 1, **kwargs):
        return settings.configure(self.root, self.home, pgrep=pgrep, **kwargs)

    def seed(self, content):
        self.profile.mkdir(parents=True, exist_ok=True)
        self.prefs.write_bytes(content)

    def test_default_is_read_only_even_during_play(self):
        self.assertIn("preset default", self.command(pgrep=lambda: self.fail("process inspection")))
        self.assertFalse(self.support.exists())
        self.seed(b'{"Antialiasing":1}')
        self.assertIn("FXAA", self.command(pgrep=lambda: 0))
        self.assertEqual(list(self.profile.iterdir()), [self.prefs])

    def test_first_use_and_restore_without_launch(self):
        self.command(aa="taa")
        self.assertEqual(json.loads(self.prefs.read_bytes()), {"Antialiasing": 3})
        for path in (self.prefs, self.backup):
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        self.assertIn("TAA", self.command())
        self.command(restore=True)
        self.assertFalse(self.prefs.exists())
        self.assertFalse(self.backup.exists())
        with self.assertRaises(ValueError):
            self.command(restore=True)

    def test_game_normalization_after_first_launch_preserves_other_choices(self):
        self.command(aa="taa")
        self.seed(b'{"CurrentPresetIndex": 1, "Antialiasing": 3, "FPSLimit": 30}')
        self.command(restore=True)
        self.assertEqual(json.loads(self.prefs.read_bytes()), {"CurrentPresetIndex": 1, "FPSLimit": 30})

    def test_all_modes_preserve_unknown_values_and_restore_original_after_later_edits(self):
        raw = (b'\xef\xbb\xbf{\r\n  "Other":["Antialiasing", {"Antialiasing": 0}, 0.1234567890123456789],'
               b'\r\n  "\\u0041ntialiasing": 2,\r\n  "FPSLimit": 60\r\n}\r\n')
        self.seed(raw)
        for name, value in (("taa", 3), ("off", 0), ("smaa", 2), ("fxaa", 1)):
            self.command(aa=name)
            self.assertEqual(self.prefs.read_bytes(), raw.replace(b": 2,", f": {value},".encode()))
        self.assertNotIn(b"Other", self.backup.read_bytes())
        self.seed(self.prefs.read_bytes().replace(b"60", b"30"))
        self.command(restore=True)
        self.assertEqual(self.prefs.read_bytes(), raw.replace(b"60", b"30"))

    def test_missing_key_and_existing_empty_file_object(self):
        for raw in (b'{ }', b'{"VSyncCount":1}', b'\xef\xbb\xbf{\n "TextureQuality": 1\n}\n'):
            self.seed(raw)
            self.command(aa="taa")
            self.assertEqual(json.loads(self.prefs.read_bytes())["Antialiasing"], 3)
            self.command(restore=True)
            self.assertEqual(self.prefs.read_bytes(), raw)

    def test_noop_does_not_create_backup(self):
        self.seed(b'{"Antialiasing":3}')
        self.command(aa="taa")
        self.assertFalse(self.backup.exists())

    def test_rejects_malformed_and_ambiguous_preferences(self):
        for raw in (b"", b"\xff", b"null", b"[]", b"{bad", b'{"Antialiasing":3,"Antialiasing":1}',
                    b'{"AntiAliasing":1}', b'{"Antialiasing":false}', b'{"Antialiasing":4}',
                    b'{"Antialiasing":null}', b'{"Antialiasing":1.0}', b'{"Antialiasing":"3"}',
                    b'{"Other":NaN}', b'{"Other":1e9999}', b'{"K":1,"k":2}'):
            with self.subTest(raw=raw):
                self.seed(raw)
                with self.assertRaises(ValueError):
                    self.command(aa="taa")
                self.assertEqual(self.prefs.read_bytes(), raw)
                self.assertFalse(self.backup.exists())

    def test_existing_legacy_directory_takes_precedence_but_conflicts_fail(self):
        self.legacy.mkdir(parents=True)
        self.command(aa="taa")
        self.assertTrue((self.legacy / settings.PREFS).is_file())
        self.assertFalse(self.profile.exists())
        self.seed(b"{}")
        with self.assertRaisesRegex(ValueError, "Ambiguous"):
            self.command(aa="off")
        self.assertEqual(self.prefs.read_bytes(), b"{}")

    def test_guard_launch_uncertainty_and_quit_race(self):
        for status in (0, 2, 3, -9):
            with self.assertRaises(ValueError):
                self.command(pgrep=lambda: status, aa="taa")
        self.assertFalse(self.profile.exists())
        self.seed(b'{"Antialiasing":0}')
        checks = iter([1, 0])
        with self.assertRaises(ValueError):
            self.command(pgrep=lambda: next(checks), aa="taa")
        self.assertFalse(self.backup.exists())
        self.command(aa="taa")
        with self.assertRaises(ValueError):
            self.command(pgrep=lambda: 0, restore=True)
        self.assertTrue(self.backup.exists())

    def test_bounds_setting_and_backup_reads(self):
        self.seed(b"{}" + b" " * settings.MAX_CONFIG)
        with self.assertRaisesRegex(ValueError, "large"):
            self.command(aa="taa")
        self.seed(b"{}")
        self.backup.write_bytes(b" " * (1 + settings.MAX_BACKUP))
        self.backup.chmod(0o600)
        with self.assertRaisesRegex(ValueError, "large"):
            self.command(restore=True)

    def test_detects_an_external_edit_between_process_checks(self):
        self.seed(b"{}")
        checks = iter([False, True])
        def check():
            if next(checks):
                self.seed(b'{"FPSLimit":120}')
            return 1
        with self.assertRaisesRegex(ValueError, "changed"):
            self.command(pgrep=check, aa="taa")
        self.assertEqual(self.prefs.read_bytes(), b'{"FPSLimit":120}')
        self.assertFalse(self.backup.exists())

    def test_pending_game_write_or_foreign_backup_fails_closed(self):
        self.seed(b"{}")
        partial = self.profile / (settings.PREFS + ".tmp")
        partial.write_bytes(b"unfinished")
        with self.assertRaises(ValueError):
            self.command(aa="taa")
        partial.unlink()
        self.backup.write_bytes(b'{"version":1,"existed":true,"Antialiasing":2}')
        self.backup.chmod(0o644)
        with self.assertRaises(ValueError):
            self.command(restore=True)
        self.backup.chmod(0o600)
        self.backup.write_bytes(b'{"other":1}')
        with self.assertRaises(ValueError):
            self.command(restore=True)
        self.assertEqual(self.prefs.read_bytes(), b"{}")

    def test_links_refused_for_settings_backup_directories_and_bundle(self):
        victim = self.root / "other.json"
        victim.write_bytes(b'{"Antialiasing":1}')
        self.profile.mkdir(parents=True)
        for path in (self.prefs, self.backup):
            path.symlink_to(victim)
            with self.assertRaises((ValueError, OSError)):
                self.command(aa="taa")
            path.unlink()
        os.link(victim, self.prefs)
        with self.assertRaises(ValueError):
            self.command(aa="taa")
        self.prefs.unlink()
        self.profile.rmdir()
        self.profile.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises((ValueError, OSError)):
            self.command(aa="taa")
        self.profile.unlink()
        saved = self.plist.with_suffix(".old")
        self.plist.rename(saved)
        self.plist.symlink_to(saved)
        with self.assertRaises((ValueError, OSError)):
            self.command(aa="taa")
        self.assertEqual(victim.read_bytes(), b'{"Antialiasing":1}')
        self.assertFalse(self.profile.exists())

    def test_diagnostic_or_mismatched_metadata_fails_before_profile_access(self):
        manifest = self.manifest.read_bytes()
        self.manifest.write_text(json.dumps(dict(json.loads(manifest), diagnostic=True)))
        with self.assertRaises(ValueError):
            self.command(aa="taa")
        self.manifest.write_bytes(manifest)
        self.identity.write_text("FOY Diagnostics\nFOY Network Test")
        with self.assertRaises(ValueError):
            self.command(aa="taa")
        self.assertFalse(self.support.exists())


if __name__ == "__main__":
    unittest.main()
