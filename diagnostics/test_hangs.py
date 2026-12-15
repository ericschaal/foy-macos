"""Synthetic self-sample reports. No game, developer tools or user logs needed."""
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from diagnostics import hangs


HEADER = """FOY local hang report v1
UTC 20260512-112233, game PID 54321, threshold 8000 ms
Elapsed ms, main queue delay ms, cumulative process CPU ms, physical footprint MiB
"""
ROWS = """1000, 100, 1000, 1000
2000, 200, 2000, 2100
3000, 200, 3500, 1850
4000, 995, 4700, 1010
6000, 2995, 4900, 1020
8000, 4995, 4950, 1030
10000, 6995, 5000, 1040
12000, 8995, 5100, 1050
"""
UNITY = "01234567-1111-2222-3333-444444444444"
MONO = "99999999-AAAA-BBBB-CCCC-DDDDDDDDDDDD"
STACK = f"""Sampling process 54321 for 2 seconds with 10 milliseconds of run time between samples
Sampling completed, processing symbols...
Analysis of sampling PrivateLabel (pid 54321) every 10 milliseconds
Process:         PrivateLabel [54321]
Path:            /Users/PrivateLabel/Hidden
Code Type:       ARM64

Call graph:
    12 Thread_4321   DispatchQueue_1: com.apple.main-thread  (serial)
    + 12 PrivateLabel  (in UnityPlayer.dylib) + 2  [0x1004]
    +   9 ???  (in UnityPlayer.dylib)  load address 0x1000 + 0x28  [0x1028]
    +   ! 9 nanosleep  (in libsystem_c.dylib) + 1  [0xabcd]
    +   3 ???  (in libmonobdwgc-2.0.dylib) + 10  [0x202c]
    +     3 PrivateLabel  (in <unknown binary>)  [0xabcdef]
    12 Thread_4322   PrivateLabel
    + 12 PrivateLabel  (in UnityPlayer.dylib) + 10  [0x1038]
Total number in stack (recursive counted multiple, when >=5):
  10 PrivateLabel

Binary Images:
   0x1000 - 0x11ff +UnityPlayer.dylib (0) <{UNITY}> /Users/PrivateLabel/UnityPlayer.dylib
   0x2000 - 0x21ff +libmonobdwgc-2.0.dylib (0) <{MONO}> /Users/PrivateLabel/libmonobdwgc-2.0.dylib
Sample analysis of process 54321 written to file /dev/fd/1
"""
END = "\nFOY sample exit status 0\n"
REPORT = HEADER + ROWS + STACK + END
GUID = "0abc0000-1111-2222-3333-444444444444"
RANGE = f"J abcde0 16 {GUID} 7\n"
INDEX = f"FOY managed v1 1\n{RANGE}FOY managed end 1\n"


class HangReportTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.path = self.root / "PrivateLabel"
        self.path.write_text(REPORT)
        self.symbols = self.root / "symbols"
        self.enterContext(patch.object(hangs, "DWARF", self.symbols))
        self.enterContext(patch.object(Path, "home", return_value=self.root))

    def local_symbols(self):
        self.symbols.mkdir()
        for module in hangs.IMAGES.values():
            (self.symbols / module).touch()

    def read(self, text):
        self.path.write_text(text)
        result = hangs.summarize(self.path)
        self.assertNotRegex(json.dumps(result), r"PrivateLabel|54321|20260512|Thread_|/|0x[0-9a-f]")
        return result

    def test_numeric_history_and_separate_branches_without_tools(self):
        result = self.read(REPORT)
        self.assertEqual(result["main_delay_ms"], 8995)
        self.assertEqual(result["physical_footprint_mib"], 1050)
        self.assertEqual(result["recent_peak_mib"], 2100)
        self.assertEqual(result["stall"], dict(cpu_percent=5, duration_ms=8000))
        self.assertEqual(result["preceding"], dict(cpu_percent=125, duration_ms=2000))
        sample = result["sample"]
        self.assertTrue(sample["complete"])
        self.assertEqual((sample["threads"], sample["main_samples"]), (2, 12))
        self.assertEqual(sample["unknown_main_frame_nodes"], 1)
        self.assertEqual(sample["symbols"], dict(unity="missing_dsym", mono="missing_dsym"))
        self.assertEqual(sample["representative_main_stacks"], [
            dict(samples=9, frames=["unity", "unity", "system!nanosleep"]),
            dict(samples=3, frames=["unity", "mono", "unknown"])])

    def test_only_matching_arm64_image_is_symbolicated(self):
        self.local_symbols()

        def run(tool, *args):
            if tool == "dwarfdump":
                if args[-1].endswith("UnityPlayer.dylib"):
                    return [f"UUID: {UNITY} (arm64) /PrivateLabel"]
                return [f"UUID: {MONO} (x86_64) /PrivateLabel", f"UUID: {UNITY} (arm64) /PrivateLabel"]
            self.assertEqual((tool, *args), ("atos", "-arch", "arm64", "-o",
                str(self.symbols / "UnityPlayer.dylib"), "-offset", "0x4", "0x28"))
            return ["Loop::Update(float) (in UnityPlayer.dylib) (/PrivateLabel:100)",
                    "0x1028 (in UnityPlayer.dylib)"]

        with patch.object(hangs, "_tool", side_effect=run):
            report = self.read(REPORT)["sample"]
        self.assertEqual(report["symbols"], dict(unity="partial", mono="uuid_mismatch"))
        self.assertEqual(report["representative_main_stacks"][0]["frames"],
                         ["unity!Loop::Update", "unity", "system!nanosleep"])

    def test_graphics_jobs_and_submission_do_not_merge_with_the_main_thread(self):
        wait = """    + 12 PrivateLabel  (in UnityPlayer.dylib) + 10  [0x1038]
    +   12 semaphore_wait_trap  (in libsystem_kernel.dylib) + 1  [0x5555]
"""
        extra = "".join(f"    12 Thread_{100 + n}: {role}\n{wait}" for n, role in enumerate((
            "Job.worker 0", "Job.worker 1", "Background Job.worker 0", "Metal Submission Thread",
            "UnityGfxDeviceWorker PrivateLabel", "PrivateLabel Job.worker 0", "Job.worker 2 PrivateLabel")))
        extra += """    12 Thread_200: Job.worker 2
    + 12 PrivateLabel  (in UnityPlayer.dylib) + 10  [0x1010]
    12 Thread_201: UnityGfxDeviceWorker
    + 12 PrivateLabel  (in UnityPlayer.dylib) + 20  [0x1020]
    +   8 PrivateLabel  (in PrivateLabel) + 1  [0x3333]
    +   4 sleep  (in libsystem_c.dylib) + 2  [0x4444]
    12 Thread_202: Finalizer
"""
        base = self.read(REPORT)["sample"]
        report = REPORT.replace("Total number", extra + "Total number")
        sample = self.read(report)["sample"]
        self.assertEqual(sample["representative_main_stacks"], base["representative_main_stacks"])
        self.assertEqual(sample["threads"], 12)
        workers = sample["workers"]
        self.assertEqual(set(workers), {"job", "background_job", "graphics", "metal_submission", "finalizer"})
        self.assertEqual(workers["job"]["threads"], 3)
        self.assertEqual(workers["job"]["dominant_stacks"], [
            dict(threads=2, samples=24, frames=["unity", "system!semaphore_wait_trap"]),
            dict(threads=1, samples=12, frames=["unity"])])
        self.assertEqual(workers["graphics"]["dominant_stacks"],
                         [dict(threads=1, samples=8, frames=["unity", "other"])])
        self.assertEqual(workers["finalizer"]["dominant_stacks"], [])
        self.assertEqual(workers["metal_submission"]["threads"], 1)
        self.assertEqual(workers["background_job"]["threads"], 1)
        self.assertEqual(self.read(report.replace("pid 54321", "pid 1"))["sample"]["workers"], {})
        self.assertEqual(self.read(report.split("Binary Images:")[0])["sample"]["workers"], workers)

    def test_worker_symbols_use_the_same_uuid_checks_and_bounded_output(self):
        self.local_symbols()
        extra = "".join(f"    12 Thread_{n}: Job.worker {n}\n"
                        f"    + {n+1} PrivateLabel  (in UnityPlayer.dylib) + 1  [{hex(0x1080+n)}]\n"
                        for n in range(10))

        def run(tool, *args):
            if tool == "dwarfdump":
                return [f"UUID: {UNITY} (arm64) /PrivateLabel"]
            return ["Worker::Run() (in UnityPlayer.dylib) (/PrivateLabel:100)"
                    for _ in args[args.index("-offset")+1:]]

        with patch.object(hangs, "_tool", side_effect=run):
            sample = self.read(REPORT.replace("Total number", extra + "Total number"))["sample"]
        jobs = sample["workers"]["job"]
        self.assertEqual(jobs["threads"], 10)
        self.assertEqual(jobs["distinct_stacks"], 10)
        self.assertEqual([x["samples"] for x in jobs["dominant_stacks"]], [10, 9, 8])
        self.assertTrue(all(x["frames"] == ["unity!Worker::Run"] for x in jobs["dominant_stacks"]))

    def test_worker_grouping_precedes_redaction_of_unrecognized_native_callers(self):
        extra = "".join(f"""    12 Thread_{n}: Job.worker {n}
    + 12 PrivateLabel  (in PrivateLabel) + 10  [{hex(address)}]
    +   12 semaphore_wait_trap  (in libsystem_kernel.dylib) + 1  [0x5555]
""" for n, address in enumerate((0x1234, 0x1234, 0x5678)))
        sample = self.read(REPORT.replace("Total number", extra + "Total number"))["sample"]
        jobs = sample["workers"]["job"]
        self.assertEqual(jobs["distinct_stacks"], 2)
        self.assertEqual([x["threads"] for x in jobs["dominant_stacks"]], [2, 1])
        self.assertTrue(all(x["frames"] == ["other", "system!semaphore_wait_trap"]
                            for x in jobs["dominant_stacks"]))

    def test_incomplete_capture_still_has_watchdog_history(self):
        for body, reason in [("", "missing_footer"), (STACK, "missing_footer"),
                             (STACK.split("Binary Images:")[0] + END, "incomplete_sample"),
                             (STACK + "\nFOY sample exit status -1\n", "sampler_failed"),
                             (STACK.replace("pid 54321", "pid 1") + END, "pid_mismatch")]:
            with self.subTest(reason=reason):
                result = self.read(HEADER + ROWS + body)
                self.assertEqual(result["main_delay_ms"], 8995)
                self.assertFalse(result["sample"]["complete"])
                self.assertEqual(result["sample"]["status"], reason)
                if reason == "pid_mismatch":
                    self.assertFalse(result["sample"]["representative_main_stacks"])
        self.assertIsNone(self.read(HEADER + "1000, 1")["main_delay_ms"])

    def test_only_unique_sampled_managed_ranges_are_resolved(self):
        body = HEADER + ROWS + INDEX + STACK
        with patch("diagnostics.managed_symbols.resolve", return_value={(GUID, 7): "Game!Example.Update"}) as names:
            sample = self.read(body)["sample"]  # Forced exit can prevent the footer.
            self.assertEqual(sample["status"], "missing_footer")
            self.assertEqual(sample["managed"], dict(status="captured", ranges=1, matched=1, resolved=1))
            self.assertEqual(sample["representative_main_stacks"][-1]["frames"][-1], "Game!Example.Update")
            self.assertNotIn(GUID, json.dumps(sample))
            names.assert_called_once_with({(GUID, 7)})
        with patch("diagnostics.managed_symbols.resolve", return_value={}):
            sample = self.read(body + END)["sample"]
            self.assertTrue(sample["complete"])
            self.assertEqual(sample["managed"]["matched"], 1)
            self.assertEqual(sample["managed"]["resolved"], 0)
            self.assertEqual(sample["representative_main_stacks"][-1]["frames"][-1], "unknown")

    def test_managed_index_fails_closed_without_losing_native_evidence(self):
        ambiguous = f"FOY managed v1 2\n{RANGE}{RANGE.replace(' 7', ' 8')}FOY managed end 2\n"
        for index, status in [
                ("", "absent"), ("FOY managed invalidated\n", "invalidated"),
                (INDEX.replace(" 16 ", " 15 "), "captured"),  # end is exclusive
                (INDEX.replace("abcde0", "abcdf0"), "captured"), (ambiguous, "captured"),
                (INDEX.replace(" end 1", " end 2"), "malformed"),
                (INDEX.replace(GUID, "PrivateLabel"), "malformed"),
                (INDEX.replace(" 7\n", " 16777216\n"), "malformed"),
                (INDEX.replace("abcde0", "ffffffffffffffff"), "malformed"),
                (INDEX.replace(" v1 1", " v1 0"), "malformed")]:
            with self.subTest(status=status), patch("diagnostics.managed_symbols.resolve") as lookup:
                report = self.read(HEADER + ROWS + index + STACK + END)["sample"]
                self.assertEqual(report["managed"]["status"], status)
                self.assertEqual(report["managed"]["resolved"], 0)
                self.assertTrue(report["complete"])
                self.assertEqual(report["representative_main_stacks"][-1]["frames"][-1], "unknown")
                lookup.assert_not_called()
        with patch("diagnostics.managed_symbols.resolve") as lookup:
            self.read(HEADER + ROWS + INDEX + STACK.replace("pid 54321", "pid 1") + END)
            lookup.assert_not_called()

    def test_runtime_unload_during_sampling_discards_managed_names_only(self):
        report = HEADER + ROWS + INDEX + STACK + "\nFOY managed invalidated\n" + END
        with patch("diagnostics.managed_symbols.resolve") as lookup:
            sample = self.read(report)["sample"]
            lookup.assert_not_called()
        self.assertTrue(sample["complete"])
        self.assertEqual(sample["managed"]["status"], "invalidated")
        self.assertEqual(sample["representative_main_stacks"][-1]["frames"][-1], "unknown")

    def test_deep_wait_keeps_managed_caller_even_when_another_branch_dominates(self):
        wait = "".join("    +" + " " * n + "3 PrivateLabel  (in PrivateLabel)  [0x100]\n"
                       for n in range(8, 29))
        stack = STACK.replace("    12 Thread_4322", wait + "    12 Thread_4322")
        # Partial index, e.g. one JIT callback still running during capture.
        index = INDEX.replace(" v1 1", " v1 2")
        with patch("diagnostics.managed_symbols.resolve", return_value={(GUID, 7): "Game!Example.Update"}):
            sample = self.read(HEADER + ROWS + index + stack + END)["sample"]
            self.assertEqual(sample["managed"]["status"], "partial")
            self.assertEqual(sample["representative_main_stacks"][-1]["frames"][-2:],
                             ["Game!Example.Update", "other"])

    def test_direct_script_from_another_directory_handles_managed_reports(self):
        self.path.write_text(HEADER + ROWS + INDEX + STACK + END)
        run = subprocess.run([sys.executable, "-B", hangs.__file__, self.path.name],
                             cwd=self.root, capture_output=True, check=True, timeout=30)
        self.assertNotIn(b"PrivateLabel", run.stdout)
        self.assertEqual(json.loads(run.stdout)["sample"]["managed"]["matched"], 1)

    def test_invalid_input_and_absent_tools_never_emit_private_fields(self):
        for text in [STACK, REPORT.replace("v1", "v2"), REPORT.replace("game PID", "PID"),
                     REPORT.replace("delay ms", "delay"), REPORT.replace("2000, 200", "999, 200")]:
            with self.assertRaises(ValueError):
                self.read(text)
        self.local_symbols()
        with patch.object(hangs, "_tool", side_effect=FileNotFoundError("/PrivateLabel")):
            result = self.read(REPORT)
        self.assertEqual(result["sample"]["symbols"]["unity"], "tool_unavailable")
        with patch("sys.stdout", new_callable=io.StringIO) as stdout:
            self.assertEqual(hangs.main([str(self.root / "PrivateLabel-missing")]), 2)
        self.assertNotIn("PrivateLabel", stdout.getvalue())

    def test_automatic_selection_reads_only_latest_regular_report(self):
        folder = self.root / "Library/Logs/FOY"
        folder.mkdir(parents=True)
        old = folder / "Hang-a.sample.txt"
        old.write_text("invalid")
        os.utime(old, (10, 10))
        (folder / "Hang-b.sample.txt").write_text(HEADER + ROWS)
        (folder / "Hang-c.sample.txt").symlink_to(self.path)
        (folder / "other.log").write_text("invalid")
        report = hangs.summarize()
        self.assertEqual(report["sample"]["status"], "missing_footer")
        self.assertEqual(report["readings"], 8)

    def test_no_cpu_estimate_across_suspension_or_counter_reset(self):
        self.assertIsNone(self.read(HEADER + "1000, 1, 200, 1\n11000, 10001, 300, 1\n")["stall"])
        self.assertIsNone(self.read(HEADER + "1000, 1, 200, 1\n2000, 1001, 100, 1\n")["stall"])


if __name__ == "__main__":
    unittest.main()
