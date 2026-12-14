import json
from pathlib import Path
import plistlib
import tempfile
import unittest
from unittest.mock import patch

from . import publish as p, settings


def fixture(directory, version="new", launcher=False):
    directory.mkdir(exist_ok=True)
    def app(name, identifier, binary):
        contents = directory / name / "Contents"
        (contents / "MacOS").mkdir(parents=True)
        exe = contents / "MacOS" / binary
        exe.write_text(version)
        exe.chmod(0o700)
        (contents / "Info.plist").write_bytes(plistlib.dumps(
            dict(CFBundleIdentifier=identifier, CFBundleExecutable=binary)))
    app(p.APP_NAME, p.IDENTIFIER, "FountainOfYouth")
    if launcher:
        app(p.LAUNCHER, "local.foy.launcher", "FOYLauncher")
    (directory / p.MANIFEST).write_text(json.dumps(
        dict(bundle_identifier=p.IDENTIFIER, arch="arm64", diagnostic=False, game=p.NAME, version=version)))
    (directory / p.ID_FILE).write_text(p.STEAM_ID + "\n")
    return directory


class PublicationTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.out = Path(work.name).resolve() / "output with spaces"
        self.out.mkdir()
        self.unrelated = self.out / "untouched"
        self.unrelated.write_text("unchanged")
        self.next = fixture(self.out / ".foy-stage-sample", launcher=True)
        settings.write(self.next, dict(settings.DEFAULTS, aa="taa"))
        patcher = patch("converter.publish.ensure_idle")
        self.idle = patcher.start()
        self.addCleanup(patcher.stop)

    def test_initial_release_update_and_rollback(self):
        self.assertIsNone(p.promote(self.out, self.next))
        first = p._inventory(self.out)
        self.assertTrue((self.out / p.LAUNCHER).exists())
        second = fixture(self.next, "later")
        previous = p.promote(self.out, second)
        self.assertEqual(p.installed(self.out)["version"], "later")
        self.assertEqual(first, p._inventory(previous))
        with patch("converter.publish.subprocess.run") as sign:
            rolled = p.rollback(self.out)
        self.assertEqual(sign.call_count, 2)
        self.assertEqual(p._inventory(self.out), first)
        self.assertEqual(p.installed(rolled)["version"], "later")
        self.assertEqual(self.unrelated.read_text(), "unchanged")
        self.assertEqual(settings.read(self.out)["aa"], "taa")

    def test_reject_foreign_bundle_or_id_before_any_moves(self):
        fixture(self.out, "old")
        (self.out / p.ID_FILE).write_text("123")
        with self.assertRaises(ValueError):
            p.promote(self.out, self.next)
        (self.out / p.ID_FILE).write_text(p.STEAM_ID)
        (self.next / p.APP_NAME / "Contents/Info.plist").write_bytes(plistlib.dumps({}))
        with self.assertRaises(ValueError):
            p.promote(self.out, self.next)
        self.assertEqual(p.installed(self.out)["version"], "old")
        self.assertFalse((self.out / p.JOURNAL).exists())

    def test_occupied_or_linked_output_keeps_old_bundle(self):
        fixture(self.out, "old")
        old = p._inventory(self.out)
        self.idle.side_effect = RuntimeError("Still playing")
        with self.assertRaisesRegex(RuntimeError, "Still playing"):
            p.promote(self.out, self.next)
        self.assertEqual(old, p._inventory(self.out))
        (self.out / settings.FILE).symlink_to(self.unrelated)
        with self.assertRaises((ValueError, OSError)):
            p.promote(self.out, self.next)
        self.assertEqual(self.unrelated.read_text(), "unchanged")

    def test_every_interrupted_move_restores_old_bundle_and_manifest(self):
        fixture(self.out, "old")
        before = p._inventory(self.out), p._inventory(self.next)
        move = p._move
        for i in range(len(before[0]) + len(before[1])):
            calls = 0
            def fail_once(*args):
                nonlocal calls
                calls += 1
                if calls == i+1:
                    raise OSError("test interruption")
                move(*args)
            with self.subTest(move=i), patch.object(p, "_move", fail_once), self.assertRaises(OSError):
                p.promote(self.out, self.next)
            self.assertEqual((p._inventory(self.out), p._inventory(self.next)), before)
            self.assertFalse((self.out / p.JOURNAL).exists())
            self.assertEqual(self.unrelated.read_text(), "unchanged")

    def test_recover_after_second_interruption_during_rollback(self):
        fixture(self.out, "old")
        old = p._inventory(self.out)
        move = p._move
        def fail(*args):
            if args[0].parent == self.out:
                move(*args)
            else:
                raise KeyboardInterrupt
        with patch.object(p, "_move", fail), self.assertRaises(KeyboardInterrupt):
            p.promote(self.out, self.next)
        with self.assertRaisesRegex(ValueError, "recover"):
            p.installed(self.out)
        self.assertEqual(p.recover(self.out), self.next)
        self.assertEqual(p._inventory(self.out), old)
        self.assertFalse((self.out / p.JOURNAL).exists())

    def test_deny_unexpected_journal_path(self):
        (self.out / p.JOURNAL).write_text(json.dumps(dict(source="../other", backup=".")))
        with self.assertRaises(ValueError):
            p.recover(self.out)
        self.assertEqual(self.unrelated.read_text(), "unchanged")

    def test_journal_write_failure_preserves_both_builds(self):
        fixture(self.out, "old")
        before = p._inventory(self.out), p._inventory(self.next)
        with patch.object(p.os, "fsync", side_effect=OSError("disk full")), self.assertRaises(OSError):
            p.promote(self.out, self.next)
        self.assertEqual((p._inventory(self.out), p._inventory(self.next)), before)
        self.assertEqual(list(self.out.glob(".foy-*")), [self.next])

    def test_rollback_tolerates_finder_metadata_and_keeps_it(self):
        fixture(self.out, "old")
        previous = p.promote(self.out, self.next)
        finder = previous / ".DS_Store"
        finder.write_bytes(b"untouched")
        with patch("converter.publish.subprocess.run"):
            p.rollback(self.out)
            self.assertEqual(p.installed(self.out)["version"], "old")
            p.rollback(self.out)
            self.assertEqual(p.installed(self.out)["version"], "new")
        self.assertEqual(finder.read_bytes(), b"untouched")

    def test_exclusive_publication_cannot_replace_a_file_or_an_empty_directory(self):
        for directory in (False, True):
            with self.subTest(directory=directory), tempfile.TemporaryDirectory() as work:
                src, dest = Path(work) / "from", Path(work) / "to"
                for path in (src, dest):
                    path.mkdir() if directory else path.touch()
                before = p._stamp(src), p._stamp(dest)
                with self.assertRaises(FileExistsError):
                    p.move_exclusive(src, dest)
                self.assertEqual(before, (p._stamp(src), p._stamp(dest)))
