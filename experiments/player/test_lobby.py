"""Synthetic telemetry tests. No Steam client or network access."""
import copy
import unittest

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

    def test_rejects_unisolated_or_truncated_run_and_late_errors(self):
        self.assertFalse(summary([], self.version)["ok"])
        self.assertFalse(summary(self.events[:-1], self.version)["ok"])
        for late in (dict(event="probe_error"), dict(event="unity_log", severity="Exception")):
            self.assertFalse(summary(self.events + [late], self.version)["ok"])
        self.events[0]["isolated"] = False
        self.assertFalse(summary(self.events, self.version)["ok"])


if __name__ == "__main__":
    unittest.main()
