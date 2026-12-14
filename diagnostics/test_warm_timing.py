"""Synthetic data only. No Unity, graphics API, profiles or game installation."""
from copy import deepcopy
from contextlib import redirect_stderr
from io import StringIO
import unittest

from .host import parse_args
from .warm_timing import CAPACITY, warm_timing_report, warmup_report


def events(reload=False):
    title = [10000, 50000, 50001, 100000, 100001]
    load = [20000] * 95 + [33000] * 3 + [99000, 350000]
    play = [33000] * 400
    a = .42
    b = a + sum(title) / 1e6
    c = b + sum(load) / 1e6
    d = c + sum(play) / 1e6
    phases = [dict(frames=len(v), focused=len(v), memory_samples=1, unity_bytes=120,
                   texture_bytes=100, markers=[None, [len(v), 0, 0, 0, 0, 0, 0], None])
              for v in (title, load, play)]
    phases[1]["markers"][0] = [99, 2, 4, 6000000, 5000000, 2, 1]
    return [
        dict(event="profile", host_test=True, isolated=True),
        dict(event="started", renderer="Metal", screenshots=False),
        dict(event="host", t=round(b + .01, 3), stage="world", reload=reload),
        dict(event="playable", t=round(d, 3), seconds=round(d - c, 3), restored=reload),
        dict(event="warm_timing", t=round(d, 3), first_ms=1000*a, last_ms=round(1000*d, 3),
             reload=reload, version=1, incomplete=False, phases=phases, us=title + load + play),
    ]


class WarmTimingTests(unittest.TestCase):
    def test_exact_thresholds_and_nearest_rank_on_fresh_and_reload(self):
        for reload in (True, False):
            rows = events(reload)
            report = warm_timing_report(rows, reload=reload)
            self.assertTrue(report["ok"])
            self.assertEqual(report["first_update_ms"], 420)
            title, loading, control = report["phases"].values()
            self.assertEqual((title["over_50_ms"], title["over_100_ms"]), (3, 1))
            self.assertEqual((loading["p95_ms"], loading["p99_ms"], loading["worst_ms"]), (20, 99, 350))
            self.assertEqual(loading["worst_start_ms"], 2098)
            self.assertEqual(control["seconds"], 13.2)
            self.assertFalse(warm_timing_report(rows, reload=not reload)["ok"])

    def test_missing_and_zero_counters_are_distinct(self):
        rows = events()
        rows[-1]["phases"][2].update(texture_bytes=0, focused=380)
        rows[-1]["private"] = "unused"
        report = warm_timing_report(rows, reload=False)
        self.assertNotIn("unused", str(report))
        markers = report["phases"]["loading"]["markers"]
        self.assertIsNone(markers["async_pipeline"])
        self.assertEqual(markers["program_compile"]["active_frames"], 0)
        self.assertEqual(markers["program_create"]["calls"], 4)
        self.assertEqual(markers["program_create"]["total_ms"], 6)
        self.assertEqual(markers["program_create"]["coincident_over_100_ms"], 1)
        control = report["phases"]["control"]
        self.assertEqual(control["focused_frames"], 380)
        self.assertIsNone(control["peak_sampled_texture_bytes"])

    def test_reject_incomplete_or_inconsistent_runs(self):
        original = events()
        for i in range(len(original)):
            self.assertFalse(warm_timing_report(original[:i] + original[i+1:], reload=False)["ok"])
            self.assertFalse(warm_timing_report(original + [original[i]], reload=False)["ok"])
        for index, change in [(0, dict(isolated=False)), (1, dict(screenshots=True)), (2, dict(t=1.5)),
                              (3, dict(seconds=1)), (-1, dict(version=True)), (-1, dict(incomplete=True)),
                              (-1, dict(us=[1] * (CAPACITY+1))), (-1, dict(first_ms=float("nan"))),
                              (-1, dict(last_ms=1000)), (-1, dict(phases=[]))]:
            rows = deepcopy(original)
            rows[index].update(change)
            self.assertFalse(warm_timing_report(rows, reload=False)["ok"])
        for v in (False, 0, -1, 200000, float("inf")):
            rows = events()
            rows[-1]["us"][1] = v
            self.assertFalse(warm_timing_report(rows, reload=False)["ok"])

    def test_reject_invalid_phase_and_counter_coverage(self):
        for change in (dict(frames=99), dict(focused=101), dict(memory_samples=0), dict(unity_bytes=-1),
                       dict(markers=[None]), dict(markers=[[101,1,1,1,1,0,0], None, None]),
                       dict(markers=[[10,4,1,1,1,0,0], None, None]),
                       dict(markers=[[12,3,3,5,4,3,2], None, None])):
            rows = events()
            rows[-1]["phases"][1].update(change)
            self.assertFalse(warm_timing_report(rows, reload=False)["ok"])


class TimingOptions(unittest.TestCase):
    def test_warmup_submission_is_distinct_from_warmup_requests(self):
        events = [dict(event="shader_warmup", stage=stage, enabled=True, rows=100, startup=20, calls=calls,
                       variants=calls * 2, failed=0, limited=0, total_ms=calls / 2, longest_ms=10)
                  for stage, calls in (("title", 20), ("control", 43), ("playable", 43))]
        self.assertTrue(warmup_report(events, enabled=True)["ok"])
        self.assertFalse(warmup_report(events, enabled=False)["ok"])
        for field in (dict(failed=1), dict(calls=0), dict(calls=44), dict(rows=0), dict(variants=86 * 10)):
            self.assertFalse(warmup_report(events[:-1]+[dict(events[-1], **field)], enabled=True)["ok"])
        self.assertFalse(warmup_report(events[1:], enabled=True)["ok"])
        off = [dict(row, enabled=False, calls=0, variants=0, startup=0, rows=0, total_ms=0, longest_ms=0)
               for row in events]
        self.assertTrue(warmup_report(off, enabled=False)["ok"])
        self.assertFalse(warmup_report(off, enabled=True)["ok"])
        deferred = [dict(events[0], startup=0, calls=0, variants=0, limited=1, total_ms=2010, longest_ms=2010)]
        deferred += [dict(r, startup=0, limited=1, total_ms=2080, longest_ms=2010) for r in events[1:]]
        report = warmup_report(deferred, enabled=True)
        self.assertTrue(report["ok"] and report["startup_budget_exhausted_before_first_call"])
        self.assertFalse(warmup_report([dict(r, limited=0) for r in deferred], enabled=True)["ok"])
        self.assertFalse(warmup_report([dict(r, calls=0, variants=0) for r in deferred], enabled=True)["ok"])
        full = [dict(row, prepare=True, submitted_rows=40, rows=40) for row in events]
        click = dict(event="action", menu="coop")
        self.assertFalse(warmup_report([click] + full, enabled=True, prepare=True)["ok"])
        full.insert(1, click)
        self.assertTrue(warmup_report(full, enabled=True, prepare=True)["ok"])
        joined = dict(event="status", photon_state="JoinedLobby")
        self.assertFalse(warmup_report([joined] + full, enabled=True, prepare=True)["ok"])
        self.assertFalse(warmup_report(full, enabled=True)["ok"])
        automatic = [dict(r, automatic=True) if r is not click else click for r in full]
        report = warmup_report(automatic, enabled=True)
        self.assertTrue(report["ok"] and report["automatic"] and report["prepare"])
        self.assertFalse(warmup_report(automatic, enabled=True, prepare=True)["ok"])
        self.assertFalse(warmup_report([joined] + automatic, enabled=True)["ok"])
        for field in (dict(automatic=False), dict(startup=1), dict(limited=1), dict(variants=41),
                      dict(submitted_rows=39), dict(automatic=1), dict(prepare=False)):
            self.assertFalse(warmup_report([dict(automatic[0], **field)] + automatic[1:], enabled=True)["ok"])
        for n in (39, 41, None):
            full[0]["submitted_rows"] = n
            self.assertFalse(warmup_report(full, enabled=True, prepare=True)["ok"])

    def test_isolated_measurement(self):
        self.assertFalse(parse_args([]).warm_timing)
        self.assertTrue(parse_args(["--warm-timing", "--reload", "--low-memory"]).warm_timing)
        self.assertTrue(parse_args(["--warm-timing", "--prepare-shaders"]).prepare_shaders)
        with redirect_stderr(StringIO()), self.assertRaises(SystemExit):
            parse_args(["--prepare-shaders"])
        for flag in ("--capture", "--validate", "--look", "--trace-errors"):
            with self.subTest(flag=flag), redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                parse_args(["--warm-timing", "--reload", flag])


if __name__ == "__main__":
    unittest.main()
