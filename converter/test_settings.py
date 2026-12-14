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
        self.assertEqual(s.read(self.folder), {"version": 1, "aa": "game"})
        self.assertFalse(self.file.exists())
        with s.locked(self.folder):
            s.write(self.folder, s.update(s.read(self.folder), aa="taa"))
            user.write_text('{"Antialiasing": 0, "other": 27}')
            self.assertEqual(s.read(self.folder), {"version": 1, "aa": "taa"})
            s.write(self.folder, s.update(s.read(self.folder), reset=True))
            self.assertEqual(s.read(self.folder), s.DEFAULTS)
        self.assertEqual(user.read_text(), '{"Antialiasing": 0, "other": 27}')

    def test_shader_warmup_is_independent_and_off_is_canonical(self):
        on = s.update(s.DEFAULTS, prewarm=True)
        self.assertIs(on["prewarm"], True)
        self.assertEqual(s.DEFAULTS, {"version": 1, "aa": "game"})
        with s.locked(self.folder):
            s.write(self.folder, on)
            s.write(self.folder, s.update(s.read(self.folder), aa="taa"))
            self.assertEqual(s.read(self.folder), dict(on, aa="taa"))
            off = s.update(s.read(self.folder), prewarm=False)
            s.write(self.folder, off)
        self.assertEqual(json.loads(self.file.read_bytes()), {"version": 1, "aa": "taa"})
        self.file.write_bytes(b'{"prew\\u0061rm":false,"aa":"taa","version":1}')
        self.assertEqual(s.read(self.folder), off)
        self.assertEqual(s.update(on, reset=True), s.DEFAULTS)
        for choice in (True, False):
            with self.assertRaises(ValueError):
                s.update(on, prewarm=choice, reset=True)

    def test_shader_warmup_rejects_non_booleans_and_duplicate_keys(self):
        for value in (0, 1, 1.0, "true", "false", None, [], {}):
            with self.subTest(value=value), self.assertRaises(ValueError):
                s.validate(dict(s.DEFAULTS, prewarm=value))
        raw = b'{"version":1,"aa":"game","prewarm":true,"prew\\u0061rm":false}'
        self.file.write_bytes(raw)
        with self.assertRaises(ValueError):
            s.write(self.folder, s.DEFAULTS)
        self.assertEqual(self.file.read_bytes(), raw)

    def test_hang_reports_are_explicit_and_independent(self):
        on = s.update(s.DEFAULTS, aa="taa", prewarm=True, hang_reports=True)
        with s.locked(self.folder):
            s.write(self.folder, on)
            self.assertEqual(s.read(self.folder), on)
            self.assertEqual(s.update(on, hang_reports=False), dict(s.DEFAULTS, aa="taa", prewarm=True))
            only = s.update(on, prewarm=False, aa="game")
            self.assertEqual(only, dict(s.DEFAULTS, hang_reports=True))
            self.assertEqual(s.update(only, reset=True), s.DEFAULTS)
            self.assertEqual(s.validate(dict(on, prewarm=False, hang_reports=False)), dict(s.DEFAULTS, aa="taa"))
            with self.assertRaises(ValueError):
                s.write(self.folder, only, legacy=True)
        for value in (0, 1, None, "true", [], {}, 0.0):
            with self.subTest(value=value), self.assertRaises(ValueError):
                s.validate(dict(s.DEFAULTS, hang_reports=value))
        self.file.write_bytes(b'{"version":1,"aa":"game","hang_reports":true,"hang\\u005freports":true}')
        with self.assertRaises(ValueError):
            s.read(self.folder)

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
        for key, value in [("resolution", "1920x1080"), ("aa", "auto"), ("aa", False),
                           ("window", "windowed"), ("preset", "Ultra")]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                s.validate(dict(s.DEFAULTS, **{key: value}))
        with self.assertRaises(ValueError):
            s.update(s.DEFAULTS, reset=True, aa="off")

    def test_only_legacy_installations_accept_old_screen_settings(self):
        old = dict(s.DEFAULTS, aa="taa", resolution="1600x900", window="windowed")
        self.file.write_text(json.dumps(old))
        with self.assertRaises(ValueError):
            s.read(self.folder)
        self.assertEqual(s.read(self.folder, legacy=True), dict(s.DEFAULTS, aa="taa"))
        with self.assertRaises(ValueError):
            s.write(self.folder, dict(s.DEFAULTS, prewarm=True), legacy=True)
        with self.assertRaises(ValueError):
            s.write(self.folder, s.DEFAULTS)
        self.assertEqual(json.loads(self.file.read_bytes()), old)
        s.write(self.folder, s.DEFAULTS, legacy=True)
        self.assertEqual(json.loads(self.file.read_bytes()), dict(s.DEFAULTS, window="game", resolution="game"))

    def test_size_encoding_and_duplicate_keys(self):
        body = b'{"a\\u0061":"t\\u0061a", "version":1}'
        self.file.write_bytes(body.ljust(4096))
        self.assertEqual(s.read(self.folder)["aa"], "taa")
        for raw in (body.ljust(4097), b'\xef\xbb\xbf'+body, body+b'\x80', body[:-1]+b',"aa":"game"}'):
            self.file.write_bytes(raw)
            with self.assertRaises(ValueError):
                s.read(self.folder)

    def test_simultaneous_launcher_and_converter(self):
        with s.locked(self.folder), self.assertRaises(RuntimeError), s.locked(self.folder):
            self.fail("Concurrent writers acquired both locks")
