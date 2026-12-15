"""Synthetic telemetry tests. No Steam client or network access."""
import copy
import json
from pathlib import Path
import plistlib
import tempfile
import unittest
from unittest.mock import patch

from . import lobby
from .lobby import summary


class LobbyTest(unittest.TestCase):
    def setUp(self):
        self.version = "Coop_42"
        self.events = [
            dict(event="profile", isolated=True, lobby_test=True),
            dict(event="started", renderer="Metal"),
            dict(event="status", steam_initialized=True, steam_app_matches=True,
                 steam_identity_verified=True, steam_logged_on=True, platform_joined=True,
                 photon_state="JoinedLobby", photon_version=self.version, in_room=False),
            dict(event="quitting", errors=0)
        ]

    def test_requires_matching_identity_and_version_in_the_lobby(self):
        self.assertTrue(summary(self.events, self.version)["ok"])
        self.assertFalse(summary(self.events, "Coop_43")["ok"])
        for field in ("steam_initialized", "steam_app_matches", "steam_identity_verified",
                      "steam_logged_on", "platform_joined"):
            events = copy.deepcopy(self.events)
            events[2][field] = False
            self.assertFalse(summary(events, self.version)["ok"])
        self.events[2]["photon_state"] = "PeerCreated"
        self.assertFalse(summary(self.events, self.version)["ok"])

    def test_unexpected_room_is_a_failure(self):
        self.events[2].update(in_room=True, room_code="private")
        report = summary(self.events, self.version)
        self.assertFalse(report["ok"])
        self.assertNotIn("private", str(report))

    def test_steam_must_still_be_valid_when_entering_the_lobby(self):
        self.events.insert(2, dict(self.events[2], photon_state="Connecting"))
        self.events[3]["steam_logged_on"] = False
        report = summary(self.events, self.version)
        self.assertTrue(report["verified_steam"])
        self.assertFalse(report["joined_lobby"])
        self.assertFalse(report["ok"])

    def test_preserve_complete_events_before_a_partial_write_without_accepting_gaps(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "events.jsonl"
            self.assertEqual(lobby.read_events(path), ([], False))
            path.touch()
            self.assertEqual(lobby.read_events(path), ([], False))
            rows = [(json.dumps(e) + "\n").encode() for e in self.events]
            path.write_bytes(b"".join(rows))
            self.assertEqual(lobby.read_events(path), (self.events, True))
            for gap in (b'{"event":"m', b'{"event":"\xe2\x82', b"[]", b"{}", b'{"event":0}'):
                with self.subTest(gap=gap):
                    path.write_bytes(rows[0] + gap + b"\n" + b"".join(rows[1:]))
                    self.assertEqual(lobby.read_events(path), (self.events[:1], False))
            path.write_bytes(b"".join(rows) + b'{"event":')
            self.assertEqual(lobby.read_events(path), (self.events, False))

    def test_rejects_unisolated_or_truncated_run_and_late_errors(self):
        self.assertFalse(summary([], self.version)["ok"])
        self.assertFalse(summary(self.events[:-1], self.version)["ok"])
        for late in (dict(event="probe_error"), dict(event="unity_log", severity="Exception")):
            self.assertFalse(summary(self.events + [late], self.version)["ok"])
        self.events[0]["isolated"] = False
        self.assertFalse(summary(self.events, self.version)["ok"])


class DiagnosticBundleTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.test = self.root / ".build/trial/test"
        self.bundle = self.test / "Local.app"
        contents = self.bundle / "Contents"
        self.exe = contents / "MacOS/FountainOfYouth"
        self.probe = contents / "Resources/Data/Managed/FoyDiagnostics.dll"
        for file in (self.exe, self.probe):
            file.parent.mkdir(parents=True)
            file.touch()
        self.uid = "local.foy.prototype.test.012345abcdef"
        self.manifest = self.test / "manifest.json"
        self.manifest.write_text(json.dumps(dict(game="Local", diagnostic=True, photon_version="Coop_42",
                                                bundle_identifier=self.uid)))
        (contents / "Info.plist").write_bytes(plistlib.dumps(
            dict(CFBundleIdentifier=self.uid, CFBundleExecutable=self.exe.name)))
        (contents / "Resources/Data/app.info").write_text("FOY Diagnostics\nFOY Network Test\n")
        (self.test / "steam_appid.txt").write_text("1967630\n")
        self.enterContext(patch.object(lobby, "BUILD", self.root / ".build"))
        self.run_tool = self.enterContext(patch.object(lobby.subprocess, "run"))

    def test_require_the_selected_bundle_and_verify_its_signature(self):
        self.assertEqual(lobby.check_bundle(host=True, directory=self.test), (self.exe, "Coop_42", self.uid))
        self.run_tool.assert_called_once_with(["codesign", "--verify", "--strict", "--deep", self.bundle],
                                              check=True)

    def test_reject_playable_mismatched_and_escaping_bundles(self):
        original = json.loads(self.manifest.read_bytes())
        for changes in (dict(diagnostic=False), dict(diagnostic=1), dict(bundle_identifier="other"),
                        dict(game="../Local"), dict(game=str(self.root / "Local"))):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.manifest.write_text(json.dumps(original | changes))
                lobby.check_bundle(host=True, directory=self.test)
        self.run_tool.assert_not_called()

    def test_reject_linked_external_or_incomplete_test_player(self):
        alias = self.test.parent / "alias"
        alias.symlink_to(self.test, target_is_directory=True)
        for directory in (alias, self.root, self.root / ".build"):
            with self.subTest(directory=directory), self.assertRaises(ValueError):
                lobby.check_bundle(host=True, directory=directory)
        self.probe.rename(self.root / "external")
        with self.assertRaises(ValueError):
            lobby.check_bundle(host=True, directory=self.test)
        self.probe.symlink_to(self.root / "external")
        with self.assertRaises(ValueError):
            lobby.check_bundle(host=True, directory=self.test)
        self.run_tool.assert_not_called()


if __name__ == "__main__":
    unittest.main()
