import json
from pathlib import Path
import tempfile
import unittest

from . import settings as s


class SettingsTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.folder = Path(scratch.name)
        self.file = self.folder / s.FILE

    def test_opt_in_and_reset_preserve_game_preferences(self):
        user = self.folder / "GraphicsSettings.json"
        user.write_text('{"Antialiasing": 1, "other": 5}')
        self.assertEqual(s.launch_args(s.read(self.folder)), [])
        self.assertFalse(self.file.exists())
        with s.locked(self.folder):
            s.write(self.folder, s.update(s.read(self.folder), aa="taa"))
            user.write_text('{"Antialiasing": 0, "other": 27}')
            s.write(self.folder, s.update(s.read(self.folder), window="windowed", resolution="3456x2168"))
            self.assertEqual(s.read(self.folder)["aa"], "taa")
            self.assertEqual(s.launch_args(s.read(self.folder)), [
                "-screen-width", "3456", "-screen-height", "2168", "-screen-fullscreen", "0"])
            s.write(self.folder, s.update(s.read(self.folder), reset=True))
            self.assertEqual(s.read(self.folder), s.DEFAULTS)
        self.assertEqual(user.read_text(), '{"Antialiasing": 0, "other": 27}')

    def test_do_not_clobber_invalid_linked_or_future_settings(self):
        other = self.folder / "other"
        other.write_text(json.dumps(s.DEFAULTS))
        self.file.symlink_to(other)
        with self.assertRaises(OSError):
            s.write(self.folder, s.update(s.DEFAULTS, aa="taa"))
        self.file.unlink()
        for raw in ('{}', '{"version": 1, "version": 1}', '[]', '{', json.dumps(dict(s.DEFAULTS, extra=5)),
                    json.dumps(dict(s.DEFAULTS, version=True)), json.dumps(dict(s.DEFAULTS, version=2))):
            self.file.write_text(raw)
            with self.assertRaises(ValueError):
                s.write(self.folder, s.DEFAULTS)
            self.assertEqual(self.file.read_text(), raw)

    def test_validation(self):
        for key, value in [("resolution", v) for v in ("0640x360", "1920x1080 --args", None, "700x300",
                                                       "640x16385", "400x500", "0x0")] + [
                ("aa", "auto"), ("aa", False), ("window", "display")]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                s.validate(dict(s.DEFAULTS, **{key: value}))
        with self.assertRaises(ValueError):
            s.update(s.DEFAULTS, reset=True, aa="off")
        self.assertEqual(s.launch_args(dict(s.DEFAULTS, window="fullscreen")), ["-screen-fullscreen", "1"])

    def test_simultaneous_launcher_and_converter(self):
        with s.locked(self.folder), self.assertRaises(RuntimeError), s.locked(self.folder):
            self.fail("Concurrent writers acquired both locks")
