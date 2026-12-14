"""Private co-op checks using disposable paths and synthetic player events."""
import copy
from pathlib import Path
import tempfile
import unittest

from .host import evaluate, verify_profile
from compatibility.metal_log import Validation


class PrivateProfileTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.root = self.base / "profile"
        self.slot = self.root / "saves_coop" / "Slot1" / "quick"

    def test_create_requires_empty_profile_and_reload_requires_saved_world(self):
        verify_profile(self.root, False)
        self.slot.mkdir(parents=True)
        verify_profile(self.root, False)
        with self.assertRaises(ValueError):
            verify_profile(self.root, True)
        save = self.slot / "world_coop.sav"
        save.touch()
        for reload in (True, False):
            with self.assertRaises(ValueError):
                verify_profile(self.root, reload)
        save.write_bytes(b"test")
        verify_profile(self.root, True)
        with self.assertRaises(ValueError):
            verify_profile(self.root, False)
        self.assertEqual(save.read_bytes(), b"test")

    def test_validation_requires_both_layers_and_reports_only_counts(self):
        path = self.base / "Player.log"
        path.write_text("Metal API Validation Enabled\n")
        self.assertFalse(Validation.report(self.base)["ok"])
        (self.base / "console.log").write_text("Metal GPU Validation Enabled\n")
        self.assertTrue(Validation.report(self.base)["ok"])
        with path.open("a") as out:
            out.write("Invalid Metal usage: INF or NAN detected in interpolant 'private'\n")
            out.write("Invalid Metal usage: Invalid store in 'device' at GPU address private\n")
            out.write("Vertex Function(private): missing Buffer binding at index 2\n")
        self.assertEqual(Validation.report(self.base), dict(
            ok=False, active=True, diagnostics=dict(nonfinite_interpolants=1,
                invalid_memory_accesses=1, missing_metal_bindings=1)))

    def test_no_overwriting_single_player_saves(self):
        single = self.root / "saves" / "world_coop.sav"
        single.parent.mkdir(parents=True)
        single.write_bytes(b"keep")
        for reload in (True, False):
            with self.assertRaises(ValueError):
                verify_profile(self.root, reload)
        self.assertEqual(single.read_bytes(), b"keep")

    def test_rejects_directory_and_save_symlinks_even_if_broken(self):
        self.slot.mkdir(parents=True)
        for name, target in ((self.base / "alias", self.root),
                             (self.root / "saves", self.base / "absent"),
                             (self.slot / "world_coop.sav", self.base / "absent")):
            name.symlink_to(target)
            for reload in (True, False):
                with self.assertRaises(ValueError):
                    verify_profile(name if name.parent == self.base else self.root, reload)
            name.unlink()


class HostTests(unittest.TestCase):
    def setUp(self):
        self.version = "Coop_42"
        client = dict(event="status", steam_initialized=True, steam_app_matches=True,
                      steam_identity_verified=True, steam_logged_on=True, platform_joined=True,
                      photon_version=self.version)
        self.events = [
            dict(event="profile", isolated=True, host_test=True),
            dict(event="started", renderer="Metal"),
            dict(client, photon_state="JoinedLobby", in_room=False, players=0),
            dict(client, photon_state="Joined", in_room=True, players=1),
            dict(event="world", private=True, master=True, players=1, spawned=True, loaded=True,
                 host_ready=True, control=True, clear=True, can_save=True, video=False, restored=False),
            dict(event="movement", moved=True, metres=1.5),
            dict(event="playable", restored=False),
            dict(event="save", complete=True),
            dict(event="host_stop", reason="complete"),
            dict(event="quitting")
        ]

    def test_new_and_restore_are_distinct(self):
        self.assertTrue(all(evaluate(self.events, self.version, False).values()))
        self.assertFalse(all(evaluate(self.events, self.version, True).values()))
        self.events[4]["restored"] = self.events[6]["restored"] = True
        self.events.pop(7)
        self.assertTrue(all(evaluate(self.events, self.version, True).values()))
        self.assertFalse(all(evaluate(self.events, self.version, False).values()))

    def test_requires_full_flow_without_a_guest(self):
        for i in range(len(self.events)):
            short = self.events[:i] + self.events[i+1:]
            self.assertFalse(all(evaluate(short, self.version, False).values()), i)
        for i, changes in [(0, dict(isolated=False)), (2, dict(steam_logged_on=False)),
                           (3, dict(steam_app_matches=False)), (3, dict(steam_identity_verified=False)),
                           (4, dict(master=False)), (4, dict(private=False)), (4, dict(video=True)),
                           (4, dict(control=False)), (5, dict(metres=0)), (7, dict(complete=False))]:
            events = copy.deepcopy(self.events)
            events[i].update(changes)
            self.assertFalse(all(evaluate(events, self.version, False).values()), changes)
        for extra in [dict(self.events[3], players=2), dict(self.events[4], players=2),
                      dict(event="probe_error"), dict(event="host_stop", reason="public")]:
            self.assertFalse(all(evaluate(self.events + [extra], self.version, False).values()))
        self.assertFalse(all(evaluate(self.events, "Coop_43", False).values()))


if __name__ == "__main__":
    unittest.main()
