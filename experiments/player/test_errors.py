"""Synthetic, privacy-safe fixtures for log comparison and managed error traces."""
import json
import unittest

from . import error_trace, errors


class LogChecks(unittest.TestCase):
    def test_job_warnings_do_not_count_as_leaks_or_deletions(self):
        warning = ("Internal: JobTempAlloc has allocations that are more than the maximum "
                   "lifespan of 4 frames old - this is not allowed and likely a leak")
        deletion = ("Internal: deleting an allocation that is older than its permitted "
                    "lifetime of 4 frames (age = {})")
        report = errors.log_counts([warning, warning, warning, warning, deletion.format(11),
                                    deletion.format(5), deletion.format(7), deletion.format(4),
                                    "private " + warning, deletion.format("private"), deletion.format(7) + " room"])
        self.assertEqual(report["job_temp"], dict(warning_lines=4, late_frees=3, min_age_frames=5, max_age_frames=11))
        self.assertNotIn("private", json.dumps(report))
        self.assertEqual(errors.log_counts([warning])["job_temp"],
                         dict(warning_lines=1, late_frees=0, min_age_frames=None, max_age_frames=None))

    def test_only_known_fingerprints_and_flags_can_escape(self):
        private = "PRIVATE-NAME-AND-ROOM-NEVER-PRINT"
        report = errors.log_counts([
            "Initialize engine version: 2022.3.7f1",
            "Version: Direct3D 11.0 [level 11.1]",
            "Game version Coop_1842 " + private,
            "OnJoinRoomFailed(32758) Game does not exist " + private,
            "Failed to join room " + private + " 32758 Game does not exist",
            "Host rejoin failed " + private + " 32758 Game does not exist",
            "No rigidbody " + private,
            "SceneInstance: PlayerController not specified!",
            "SceneInstance: PlayerController not specified!",
            "Unknown exception " + private,
        ])
        self.assertNotIn(private, json.dumps(report))
        self.assertTrue(report["coop_1842"] and report["unity_2022_3_7f1"] and report["direct3d"])
        self.assertEqual(report["matches"], {"join_callback": 1, "join_error": 1, "missing_body": 1,
                                             "missing_controller": 2})
        self.assertEqual(report["room_missing"], ["join_callback", "join_error", "host_fallback"])

    def test_room_name_is_not_a_photon_status(self):
        report = errors.log_counts(["Failed to join room named 32758 with temporary network error",
                                    "Unrelated shader warning."])
        self.assertFalse(report["room_missing"])
        self.assertEqual(report["matches"], {"join_error": 1})
        self.assertFalse(report["coop_1842"])

    def test_unrelated_log_does_not_claim_success(self):
        empty = errors.log_counts(["This is some unrelated log."])
        self.assertFalse(empty["matches"])
        self.assertFalse(empty["room_missing"])
        self.assertNotIn("ok", empty)


class TraceChecks(unittest.TestCase):
    def evidence(self):
        def error(name, frame, **values):
            return [dict(event="unity_log", severity="Error", category=errors.MESSAGES[name]),
                    dict(event="error_trace", category=errors.MESSAGES[name], methods=[["Assembly-CSharp", 1]],
                         observer_caller=False, frame=frame, **values)]

        def water(frame, **values):
            return dict(event="crest", frame=frame, renderer_active=True, ocean_active=True,
                        displacements=True, **values)

        return [
            *error("join_callback", 2, room_missing=True), *error("join_error", 2, room_missing=True),
            *error("ocean", 7), water(7, on_log=True, ready=False, owner=False, stamp=-1, prior_stamp=-1),
            *error("ocean", 8), water(8, on_log=True, ready=False, owner=True, stamp=0.1, prior_stamp=-1),
            water(9, on_log=False, error_frame=False, owner=True, prior_owner=True,
                  stamp=0.2, prior_stamp=0.1, ready=True, checked=512, invalid=0),
            dict(event="player_before_exit", controller_reference=True, controller_alive=True),
            dict(event="host", stage="return"),
            *error("missing_controller", 42, controller_reference=True, controller_alive=False, level=True),
            *error("missing_controller", 43, controller_reference=True, controller_alive=False, level=True),
            dict(event="quit_requested"),
        ]

    def report(self, rows):
        return error_trace.summarize(rows, {("Assembly-CSharp", 1): "Example.Method"})

    def test_trace_distinguishes_warmup_and_teardown(self):
        result = self.report(self.evidence())
        self.assertEqual(result["observed_errors"], 6)
        self.assertTrue(result["all_resolved"])
        self.assertTrue(result["same_missing_room_response"])
        self.assertEqual(result["ocean"]["first_valid_frame"], 9)
        self.assertEqual(result["ocean"]["validated_samples"], 512)
        self.assertTrue(result["ocean"]["startup_only"])
        self.assertEqual(result["controller"]["frames"], [42, 43])
        self.assertTrue(result["controller"]["stale_during_unload"])

    def test_late_missing_or_invalid_water_results_are_not_explained(self):
        for field in ("invalid", "ready_at_error", "missing", "no_second_result", "late"):
            rows = self.evidence()
            check = next(r for r in rows if r.get("checked"))
            if field == "invalid":
                check["invalid"] = 1
            elif field == "ready_at_error":
                first = next(r for r in rows if r.get("on_log"))
                first.update(owner=True, stamp=2, prior_stamp=1, ready=True)
            elif field == "missing":
                rows.remove(check)
            elif field == "no_second_result":
                check["prior_stamp"] = -1
            else:
                rows.insert(0, {"event": "world", "loaded": True, "control": True, "clear": True})
            with self.subTest(field=field):
                self.assertFalse(self.report(rows)["ocean"]["startup_only"])

    def test_no_inference_from_untraced_or_untrusted_data(self):
        rows = self.evidence()
        self.assertFalse(self.report([])["controller"]["stale_during_unload"])
        traces = [r for r in rows if r["event"] == "error_trace"]
        traces[-1]["controller_alive"] = True
        self.assertFalse(self.report(rows)["controller"]["stale_during_unload"])
        traces[0]["methods"] = [["PRIVATE-UNTRUSTED", 1]]
        result = self.report(rows)
        self.assertFalse(result["all_resolved"])
        self.assertNotIn("PRIVATE-UNTRUSTED", json.dumps(result))
        rows.remove(traces[0])
        self.assertFalse(self.report(rows)["same_missing_room_response"])
        self.assertFalse(self.report(rows)["all_resolved"])

    def test_incomplete_trace_and_unrelated_frames_are_not_explained(self):
        rows = self.evidence()
        rows.append(dict(event="quitting", errors=9))
        self.assertFalse(self.report(rows)["all_resolved"])
        rows.pop()
        rows[1]["frame"] += 1
        self.assertFalse(self.report(rows)["same_missing_room_response"])
        rows.append(rows[1].copy())
        self.assertFalse(self.report(rows)["all_resolved"])

    def test_child_observation_only_exposes_numeric_counts(self):
        row = dict(event="entity_check", available=True, live_unnamed=2, live_with_id=2,
                   saved=2, null_names=2, parents_found=2, single_child=2, matched=2, unique_matches=2,
                   unmatched=0, serializers=2, packets=4, registered=4, types_matched=4, extra="PRIVATE")
        self.assertIsNone(self.report([])["unnamed_children"])
        report = self.report([row])
        self.assertEqual(report["unnamed_children"]["matched"], 2)
        self.assertNotIn("PRIVATE", json.dumps(report))
        row["matched"] = "PRIVATE"
        self.assertIsNone(self.report([row])["unnamed_children"])
