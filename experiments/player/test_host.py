"""Private co-op checks using disposable paths and synthetic player events."""
import copy
import json
from pathlib import Path
import tempfile
import unittest

from .host import (LOW_SETTINGS, check_flicker, check_lighting, check_shadow_study, check_temporal,
                   controller_report, evaluate, gameplay_metrics, memory_report, pad_report, phase_counts,
                   has_metal_frame, parse_args, prepare_low_memory, verify_profile, walk_report)
from compatibility.metal_log import Validation


class PrivateProfileTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.root = self.base / "profile"
        self.slot = self.root / "saves_coop" / "Slot1" / "quick"

    def test_metal_frame_is_separate_from_timing_and_other_interventions(self):
        import contextlib
        from io import StringIO
        flags = ["--reload", "--metal-frame"]
        self.assertTrue(parse_args(flags).metal_frame)
        self.assertTrue(parse_args(flags + ["--low-memory"]).metal_frame)
        for args in (["--metal-frame"], flags + ["--validate"], flags + ["--performance", "single"],
                     flags + ["--walk"], flags + ["--capture"], flags + ["--check-taa", "apply"]):
            with self.subTest(args=args), contextlib.redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                parse_args(args)

    def test_metal_frame_requires_one_event_and_a_nonempty_local_capture(self):
        data = [dict(event="metal_frame", width=1920, height=1080)]
        path = self.base / "frame.gputrace" / "capture"
        path.parent.mkdir()
        self.assertFalse(has_metal_frame(self.base, data))
        path.touch()
        self.assertFalse(has_metal_frame(self.base, data))
        path.write_bytes(b"fixture")
        self.assertTrue(has_metal_frame(self.base, data))
        for bad in ([], data * 2, [dict(data[0], height=0)]):
            self.assertFalse(has_metal_frame(self.base, bad))
        path.rename(self.base / "elsewhere")
        path.symlink_to(self.base / "elsewhere")
        self.assertFalse(has_metal_frame(self.base, data))

    def test_dive_can_validate_but_needs_an_isolated_reload(self):
        import contextlib
        from io import StringIO
        for args in ([], ["--low-memory"], ["--validate", "--low-memory"]):
            self.assertTrue(parse_args(["--underwater", "--reload", *args]).underwater)
        for args in ([], ["--reload", "--capture"], ["--reload", "--look"],
                     ["--reload", "--warm-timing"], ["--reload", "--performance", "single"],
                     ["--reload", "--low-memory", "--check-taa", "apply"]):
            with self.subTest(args=args), contextlib.redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                parse_args(["--underwater", *args])

    def test_walking_rejects_another_test_and_short_or_new_worlds(self):
        import contextlib
        from io import StringIO
        baseline = ["--reload", "--walk", "--play-seconds", "45"]
        self.assertTrue(parse_args(baseline).walk)
        for args in (["--walk"], ["--walk", "--reload"], baseline + ["--underwater"],
                     baseline + ["--look"], baseline + ["--check-taa", "apply"]):
            with self.subTest(args=args), contextlib.redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                parse_args(args)

    def test_walk_summary_requires_sustained_movement_and_transport_activity(self):
        good = [dict(event="walk", seconds=t, metres=t*2, turns=t//20, furthest=min(t, 12),
                     max_gap=.55, dispatches=30*t, sends=t*10, bytes_in=100*t, bytes_out=50*t,
                     in_flight=2, resent=0, complete=t==48) for t in range(3, 49, 5)]
        r = walk_report(good, 45)
        self.assertTrue(r["ok"])
        self.assertEqual((r["turns"], r["metres"], r["delta"]["bytes_in"]), (2, 96, 4500))
        for key, value in (("complete", False), ("metres", 0), ("metres", float("nan")),
                           ("max_gap", 8), ("in_flight", -1), ("turns", True), ("sends", 1),
                           ("dispatches", 0), ("seconds", 44)):
            with self.subTest(key=key):
                self.assertFalse(walk_report(good[:-1] + [dict(good[-1], **{key: value})], 45)["ok"])
        for bad in ([], good[:4] + good[5:], good[1:], good[::-1], good[:-1], [dict(event="walk")]):
            self.assertFalse(walk_report(bad, 45)["ok"])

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

    def test_graphics_preset_only_created_once_and_verified_on_reload(self):
        prepare_low_memory(self.root, False)
        path = self.root / "GraphicsSettings.json"
        self.assertEqual(json.loads(path.read_text()), LOW_SETTINGS)
        with self.assertRaises(FileExistsError):
            prepare_low_memory(self.root, False)
        path.write_text(json.dumps(dict(LOW_SETTINGS, TextureQuality=2)))
        prepare_low_memory(self.root, True)
        path.write_text('{"CurrentPresetIndex": 4}')
        with self.assertRaises(ValueError):
            prepare_low_memory(self.root, True)
        self.assertEqual(path.read_text(), '{"CurrentPresetIndex": 4}')
        path.unlink()
        path.symlink_to(self.base / "untouched")
        for reload in (True, False):
            with self.assertRaises(ValueError):
                prepare_low_memory(self.root, reload)
        self.assertFalse((self.base / "untouched").exists())

    def test_gameplay_metrics_exclude_loading_and_teardown(self):
        events = [dict(event="frames", fps=v, t=t) for t, v in
                  [(5, 1), (10, 4), (15, 20), (20, 32), (25, 30), (30, 2)]]
        self.assertEqual(gameplay_metrics(events), {})
        events.append(dict(event="playable", t=27, seconds=18))
        self.assertEqual(gameplay_metrics(events), dict(play_seconds=18, full_windows=3,
                                                       min_fps=20, median_fps=30, max_fps=32))
        events[-1]["seconds"] = 4
        self.assertEqual(gameplay_metrics(events), dict(play_seconds=4, full_windows=0))

    def test_comparison_requires_a_stable_view_across_three_aa_modes(self):
        rows = [dict(event="flicker", aa=i, count=90, travel=0.01, turn=0, width=1280, height=720,
                     mip_limit=2) for i in range(3)]
        self.assertTrue(check_flicker(rows))
        self.assertFalse(check_flicker(rows[1:]))
        for change in (dict(aa=0), dict(travel=.6), dict(turn=1), dict(count=30), dict(mip_limit=0)):
            self.assertFalse(check_flicker([*rows[:-1], dict(rows[-1], **change)]))

    def test_temporal_requires_active_sampling_and_two_matching_pans(self):
        support = dict(event="temporal", supported=True, shader=True, passes=2, motion_vectors=True, targets=8)
        rows = [support]
        for aa in (1, 3):
            for event, count, turn in (("flicker", 120, 0), ("pan", 90, 7.2)):
                rows.append(dict(event=event, aa=aa, count=count, turn=turn, return_angle=0,
                                 travel=.002, jittered=count if aa == 3 else 0,
                                 width=1280, height=720, mip_limit=2))
        def verify(events):
            return check_temporal(events, 1280, 720)
        self.assertTrue(verify(rows))
        self.assertFalse(verify(rows[1:]))
        self.assertFalse(verify(rows[:-1]))
        self.assertFalse(check_temporal(rows, 1920, 1080))
        for index, change in [(0, dict(shader=False)), (0, dict(motion_vectors=False)), (0, dict(passes=1)),
                              (1, dict(jittered=1)), (2, dict(turn=1)), (2, dict(return_angle=2)),
                              (3, dict(jittered=119)), (3, dict(turn=7.2)), (4, dict(aa=1)),
                              (4, dict(mip_limit=0)), (4, dict(width=1920)), (4, dict(travel=.2))]:
            modified = rows.copy()
            modified[index] = dict(rows[index], **change)
            self.assertFalse(verify(modified))

    def test_isolated_lighting_cases_need_fixed_aa_and_a_repeat_control(self):
        baseline = dict(event="lighting", aa=1, count=90, travel=0, turn=0, width=1280, height=720,
                        mip_limit=2, fog_active=True, volume=2, blur_scattering=True, blur_light=False,
                        occlusion_active=True, occlusion=2, resolution=1, shadow=1, shadows=2, filter=0)
        rows = [dict(baseline, case="reference"),
                dict(baseline, case="scattering", volume=1, blur_scattering=False),
                dict(baseline, case="lighting", volume=3, blur_light=True),
                dict(baseline, case="ambient", occlusion=3, resolution=0),
                dict(baseline, case="shadow", shadow=3),
                dict(baseline, case="filter", filter=2),
                dict(baseline, case="shadowless", shadows=0),
                dict(baseline, case="volume-off", fog_active=False),
                dict(baseline, case="ambient-off", occlusion_active=False),
                dict(baseline, case="repeat")]
        self.assertTrue(check_lighting(rows))
        self.assertFalse(check_lighting(rows[:-1]))
        for i, change in [(0, dict(filter=2)), (1, dict(blur_scattering=True)), (2, dict(aa=3)),
                          (3, dict(resolution=1)), (4, dict(occlusion=3)), (6, dict(shadows=2)),
                          (7, dict(fog_active=True)), (8, dict(turn=.2)), (9, dict(travel=.05))]:
            modified = rows.copy()
            modified[i] = dict(rows[i], **change)
            self.assertFalse(check_lighting(modified))

    def test_shadow_controls_require_original_and_scaled_cascade_distances(self):
        baseline = dict(event="shadow_study", aa=1, count=90, travel=0, turn=0, width=1280, height=720,
                        mip_limit=2, fog_active=True, volume=2, blur_scattering=True, blur_light=False,
                        occlusion_active=True, occlusion=2, resolution=1, shadow=2, shadows=2, filter=0,
                        projection=1, cascades=4, probes=True, distance=500, split_m=[10, 30, 75],
                        cloud_shadows=True)
        rows = [dict(baseline, case="reference"), dict(baseline, case="hard", shadows=1),
                dict(baseline, case="near", distance=200, split_m=[4, 12, 30]),
                dict(baseline, case="near-fixed", distance=200),
                dict(baseline, case="projection", projection=0), dict(baseline, case="two-cascades", cascades=2),
                dict(baseline, case="probes-off", probes=False),
                dict(baseline, case="clouds-off", cloud_shadows=False),
                dict(baseline, case="shadowless", shadows=0), dict(baseline, case="repeat")]
        self.assertTrue(check_shadow_study(rows))
        for i, change in [(1, dict(shadows=0)), (2, dict(split_m=[10, 30, 75])),
                          (3, dict(split_m=[4, 12, 30])), (5, dict(cascades=4)),
                          (6, dict(probes=True)), (7, dict(cloud_shadows=True)),
                          (8, dict(shadows=2)), (9, dict(turn=.15))]:
            modified = rows.copy()
            modified[i] = dict(rows[i], **change)
            self.assertFalse(check_shadow_study(modified))

    def test_steam_input_enumeration_is_separate_from_controller_support(self):
        events = [dict(event="controllers_begin", licensed=True, initialized=True),
                  dict(event="controllers", mac_xbox_layout=False, windows_xbox_layout=True,
                       dualshock_layout=True, dualsense_layout=True, xbox_paths=0, playstation_paths=0,
                       other_paths=0, unity_gamepads=0, unity_joysticks=0, steam_sampled=True,
                       steam_connected=0, steam_emulated=0, steam_slots=0, private_value="ignored"),
                  dict(event="controllers_end", shutdown=True)]
        result = controller_report(events)
        self.assertTrue(result["ok"])
        self.assertEqual(result["steam_emulated"], 0)
        self.assertIsNone(result["late"])
        self.assertNotIn("steam_playstation_opted_in", result)
        self.assertNotIn("private_value", result)
        self.assertFalse(controller_report(events[:-1])["ok"])
        events[1].update(steam_connected=1, steam_emulated=1, steam_slots=1)
        self.assertTrue(controller_report(events)["ok"])
        for i, change in [(0, dict(licensed=False)), (1, dict(steam_sampled=False)),
                          (1, dict(steam_connected=0)), (1, dict(steam_slots=5)),
                          (1, dict(xbox_paths=1)), (2, dict(shutdown=False))]:
            modified = events.copy()
            modified[i] = dict(events[i], **change)
            self.assertFalse(controller_report(modified)["ok"])

    @staticmethod
    def controller_samples():
        early = dict(event="controllers", mac_xbox_layout=True, windows_xbox_layout=False,
                     dualshock_layout=True, dualsense_layout=True, xbox_paths=0, playstation_paths=1,
                     other_paths=0, unity_gamepads=1, unity_joysticks=0, xbox_hid_active=0, xbox_hid_unmatched=0,
                     steam_sampled=True, steam_connected=0, steam_emulated=0, steam_slots=0,
                     sample_focused=False, steam_playstation_opted_in=True,
                     steam_playstation_connected=0, steam_playstation_emulated=0)
        late = dict(early, event="controllers_late", xbox_paths=1, playstation_paths=0, sample_focused=True,
                    steam_connected=1, steam_emulated=1, steam_slots=1,
                    steam_playstation_connected=1, steam_playstation_emulated=1, private_value="ignored")
        return [dict(event="controllers_begin", licensed=True, initialized=True, pad_test=True), early,
                dict(event="pad_ready"), late,
                dict(event="pad_play", playstation=False, xbox=True, movement=True, camera=True,
                     focused=True, left=True, right=True), dict(event="controllers_end", shutdown=True)]

    def test_controller_samples_separate_session_opt_in_from_gamepad_emulation(self):
        events = self.controller_samples()
        result = controller_report(events)
        self.assertTrue(result["ok"] and result["steam_playstation_opted_in"])
        self.assertEqual(result["steam_playstation_emulated"], 0)
        self.assertEqual(result["late"]["steam_playstation_emulated"], 1)
        self.assertTrue(result["late"]["sample_focused"])
        self.assertNotIn("private_value", result["late"])
        self.assertTrue(pad_report(events)["late_sampled"])
        # A plain --controllers probe has no interactive phase.
        single = [dict(events[0], pad_test=False), events[1], events[-1]]
        self.assertIsNone(controller_report(single)["late"])
        # A focused physical pad can work without any Steam Input association.
        events[3] = dict(events[1], event="controllers_late", sample_focused=True,
                         steam_playstation_opted_in=False)
        events[4].update(playstation=True, xbox=False)
        self.assertTrue(pad_report(events)["ok"])
        self.assertFalse(controller_report(events)["late"]["steam_playstation_opted_in"])

    def test_incomplete_or_inconsistent_controller_samples_fail(self):
        events = self.controller_samples()
        invalid = [events[:3] + events[4:], events[:2] + [events[3], events[2]] + events[4:],
                   events[:3] + [events[3]] + events[3:]]
        for i, change in [(0, dict(pad_test=False)), (0, dict(pad_test=1)),
                          (1, dict(steam_playstation_connected=1)), (3, dict(steam_sampled=False)),
                          (3, dict(steam_playstation_opted_in=1)), (3, dict(steam_playstation_emulated=0)),
                          (3, dict(steam_playstation_connected=0)), (3, dict(steam_emulated=0)),
                          (3, dict(steam_connected=17)), (3, dict(steam_playstation_connected=True))]:
            rows = events.copy()
            rows[i] = dict(rows[i], **change)
            invalid.append(rows)
        for rows in invalid:
            self.assertFalse(controller_report(rows)["ok"])
            self.assertFalse(pad_report(rows)["ok"])

    def test_historical_pad_run_has_no_late_or_opt_in_evidence(self):
        start, sample, ready, _, play, end = self.controller_samples()
        del start["pad_test"]
        for key in ("sample_focused", "steam_playstation_opted_in",
                    "steam_playstation_connected", "steam_playstation_emulated"):
            del sample[key]
        play.update(playstation=True, xbox=False)
        events = [start, sample, ready, play, end]
        self.assertTrue(pad_report(events)["ok"])
        self.assertFalse(pad_report(events)["late_sampled"])
        self.assertIsNone(controller_report(events)["late"])
        self.assertNotIn("steam_playstation_opted_in", controller_report(events))

    def test_live_stick_test_requires_effective_gameplay_input(self):
        begin = dict(event="pad_ready")
        play = dict(event="pad_play", playstation=True, xbox=False, movement=True, camera=True,
                    focused=True, left=True, right=True)
        self.assertTrue(pad_report([begin, play])["ok"])
        self.assertTrue(pad_report([begin, dict(play, playstation=False, xbox=True)])["ok"])
        for field in ("playstation", "camera", "movement", "focused", "left", "right"):
            self.assertFalse(pad_report([begin, dict(play, **{field: False})])["ok"])
        self.assertFalse(pad_report([play])["ok"])

    def test_memory_report_tracks_only_measured_bytes(self):
        self.assertEqual(memory_report("  1234  maximum resident set size\n"
                                      "  101   instructions retired\n  1230  peak memory footprint\n"),
                         dict(peak_rss_bytes=1234, peak_footprint_bytes=1230))
        self.assertEqual(memory_report("time: sysctl failed"), {})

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

    def test_require_complete_directional_shadow_data_only_on_validation_runs(self):
        shadow = dict(event="shadows", lights=2, cascades=4, valid=8)
        self.assertNotIn("shadow_data", evaluate(self.events, self.version, False))
        def result(*rows):
            return evaluate(self.events + list(rows), self.version, False, validate=True)["shadow_data"]
        self.assertTrue(result(shadow))
        self.assertFalse(result())
        self.assertFalse(result(shadow, shadow))
        self.assertFalse(result(dict(shadow, valid=7)))
        self.assertFalse(result(dict(shadow, lights=0, valid=0)))
        self.assertFalse(result(dict(shadow, cascades=3, valid=6)))

    def test_error_counts_follow_actual_playability_and_menu_transitions(self):
        error = dict(event="unity_log", severity="Error")
        series = [error, self.events[4], error, error, dict(error, severity="Warning"),
                  dict(event="host", stage="save_menu"), error,
                  dict(event="host", stage="quit_menu"), error, dict(error, severity="Exception")]
        self.assertEqual(phase_counts(series, False), dict(loading=1, gameplay=2, saving=1, exit=2))
        self.assertEqual(phase_counts(series, True), dict(loading=3, gameplay=0, saving=1, exit=2))
        for stop in ("host_stop", "quit_requested"):
            aborted = [self.events[4], error, dict(event=stop), error]
            self.assertEqual(phase_counts(aborted, False), dict(loading=0, gameplay=1, saving=0, exit=1))

    def test_require_four_ordered_camera_turns(self):
        turns = [dict(event="look", turn=i, ok=True) for i in range(1, 5)]
        def result(rows):
            return evaluate(self.events + rows, self.version, True, look=True)["look"]
        self.assertTrue(result(turns))
        self.assertFalse(result([]))
        self.assertFalse(result(turns[:-1]))
        self.assertFalse(result(turns[::-1]))
        self.assertFalse(result([dict(turns[0], ok=False), *turns]))
        self.assertFalse(result([*turns[:-1], dict(turns[-1], ok=False)]))
        self.assertFalse(evaluate(self.events + turns, self.version, False, look=True)["look"])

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
