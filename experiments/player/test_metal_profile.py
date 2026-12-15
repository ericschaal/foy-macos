"""Synthetic Metal debugger output. These tests require no captured frames."""
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from . import metal_profile


def fixture():
    timeline = {"GPU time": "17.5 ms", "Cores": "3 sampled / 8 total", "Consistent state": "yes",
                "Commands": "14", "Encoders": "4", "Profiled state": "default", "Overlap": "yes"}
    counters = [dict(Name="GPU " + title + "Bandwidth", Scope="timeline", Value=f"{n} GiB / Second")
                for title, n in [("", 60), ("Read ", 40), ("Write ", 20)]]
    kinds = ("string", "string", "percentage", "string")
    rows = [dict(name=f"frag{i}", values=[dict(value=x, type=t) for t, x in zip(
                kinds, (f"f{i}", f'@rps{i} "Scene ({i})"', 20.25, "2"))])
            for i in range(2)]
    page = dict(children=rows[:1], totalCount=2)
    return [timeline, *counters, page, dict(children=rows, totalCount=2)]


def output(rows):
    return "\x1b[2Kloading\n" + "\r\n".join(json.dumps(r, indent=2) for r in rows)


class ProfileTests(unittest.TestCase):
    def test_group_variants_once_and_leave_unattributed_time_alone(self):
        rows = fixture()
        result = metal_profile.summarize(output([*rows, rows[-1]]))
        self.assertEqual(result["pipelines"], [dict(label="Scene", cost_pct=40.5)])
        self.assertEqual(result["shaders"], 2)
        self.assertEqual(result["gib_per_second"]["GPU Read Bandwidth"], 40)

    def test_shader_details_are_checked_in_table_order_before_sorting(self):
        rows = fixture()
        rows[-1]["children"][1]["values"][2]["value"] = 43.754
        counters = {field: "0" for field in metal_profile.COUNTERS}
        details = [dict(counters, Stage="fragment", Invocations="2", Cost=cost, ALU=str(i + 8))
                   for i, cost in enumerate(("20.25%", "43.75%"))]
        details[0]["Spilled bytes"] = "16"
        result = metal_profile.summarize(output(rows + details), shader_stats=True)
        self.assertEqual([r["counters"]["ALU"] for r in result["programs"]], [9, 8])
        self.assertEqual([r["program"] for r in result["spills"]], ["f0"])
        for bad in (details[:1], details[::-1], details * 2):
            with self.assertRaises(ValueError):
                metal_profile.summarize(output(rows + bad), shader_stats=True)
        for key, value in (("Stage", "compute"), ("Invocations", "1"), ("Cost", "20.26%"),
                           ("Spilled bytes", "-1"), ("Instructions", None)):
            with self.subTest(field=key), self.assertRaises(ValueError):
                metal_profile.summarize(output(rows + [details[0] | {key: value}, details[1]]), shader_stats=True)

    def test_duplicate_entries_or_bad_shader_fields_do_not_count_as_coverage(self):
        rows = fixture()
        with self.assertRaises(ValueError):
            metal_profile.summarize(output(rows + [rows[1]]))
        rows[-1]["children"][1]["name"] = "frag0"
        with self.assertRaises(ValueError):
            metal_profile.summarize(output(rows))
        for i, field in ((0, {"value": ""}), (1, {"value": None}), (2, {"type": "duration"}),
                         (2, {"value": False}), (3, {"value": "0"}), (3, {"value": 2.5})):
            rows = fixture()
            rows[-1]["children"][1]["values"][i].update(field)
            with self.subTest(index=i, field=field), self.assertRaises(ValueError):
                metal_profile.summarize(output(rows))

    def test_reject_incomplete_failed_or_inconsistent_counters(self):
        for index in (0, 1, 2, 3, 5):
            rows = fixture()
            del rows[index]
            with self.assertRaises(ValueError):
                metal_profile.summarize(output(rows))
        for bad in ({"Consistent state": "no"}, {"Overlap": "no"}, {"success": False}, {"GPU time": "0.0 ms"}):
            rows = fixture()
            rows[0].update(bad)
            with self.assertRaises(ValueError):
                metal_profile.summarize(output(rows))
        rows = fixture()
        rows[-1]["children"][1]["values"][2]["value"] = float("nan")
        with self.assertRaises(ValueError):
            metal_profile.summarize(output(rows))
        rows = fixture()
        rows[1]["Value"] = "0.00 GiB / Second"
        with self.assertRaises(ValueError):
            metal_profile.summarize(output(rows))

    def test_only_unique_shader_names_replace_anonymous_pipelines(self):
        rows = fixture()
        for i, row in enumerate(rows[-1]["children"]):
            row["values"][1]["value"] = f'@rps{i} "MTLRenderPipelineState {i}"'
        result = metal_profile.summarize(output(rows), {"f0": {"shaders": ["Ground"]},
                                                       "f1": {"shaders": ["Tree", "Sky"]}})
        self.assertEqual({row["label"] for row in result["pipelines"]}, {"Ground", "MTLRenderPipelineState 1"})

    @patch("experiments.player.metal_profile.time.sleep", lambda _: None)
    @patch("experiments.player.metal_profile.subprocess.run")
    def test_profile_only_a_local_package_in_a_dedicated_session(self, call):
        def result(text="", error=""):
            return SimpleNamespace(stdout=text, stderr=error, returncode=0)

        with tempfile.TemporaryDirectory() as folder:
            trace = Path(folder).resolve() / "two words.gputrace"
            trace.mkdir()
            with self.assertRaises(ValueError):
                metal_profile.replay(trace)
            self.assertFalse(call.called)
            capture = trace / "capture"
            capture.touch()
            with self.assertRaises(ValueError):
                metal_profile.replay(trace)
            capture.rename(trace / "external")
            capture.symlink_to(trace / "external")
            capture.write_bytes(b"fixture")
            with self.assertRaises(ValueError):
                metal_profile.replay(trace)
            capture.unlink()
            capture.write_bytes(b"fixture")
            created = result("Session 17 created.\n")
            loaded = result('{"state":"loaded"}')
            rows = fixture()
            rows[0]["Frame end"] = "17500000 ns"
            call.side_effect = [created, loaded, result("{}"), result(output(rows[:1])),
                                result(output(rows[1:])), result()]
            metal_profile.replay(trace, embedded=2)
            self.assertIn(trace, call.call_args_list[0].args[0])
            self.assertIn("profile load 2", call.call_args_list[1].args[0])
            self.assertEqual(call.call_args.args[0][1:], ["--terminate", "17"])

            info = {field: "0" for field in metal_profile.COUNTERS}
            info.update(Stage="fragment", Invocations="2", Cost="20.25%")
            call.side_effect = [created, loaded, result(output(rows[:1])), result(output(rows[1:])),
                                result(output([info, info])), result()]
            report = metal_profile.replay(trace, embedded=0, shader_stats=True)
            self.assertEqual(report["spills"], [])
            self.assertEqual(call.call_args_list[-2].args[0][-4:],
                             ["-c", "info frag0 --all", "-c", "info frag1 --all"])
            rows[-1]["children"][1]["name"] = "frag1 extra"
            call.side_effect = [created, loaded, result(output(rows[:1])), result(output(rows[1:])), result()]
            with self.assertRaises(ValueError):
                metal_profile.replay(trace, embedded=0, shader_stats=True)
            self.assertIn("list 0-32767", call.call_args_list[-2].args[0])
            self.assertEqual(call.call_args.args[0][1:], ["--terminate", "17"])

            call.side_effect = [result(), created, result(error="error: missing command"), result()]
            with self.assertRaises(RuntimeError):
                metal_profile.replay(trace)
            self.assertEqual(call.call_args_list[-4].args[0][:3], ["/bin/cp", "-cR", trace])
            self.assertNotIn(trace, call.call_args_list[-3].args[0])
            self.assertIn("profile run --gpu-state default --exec overlapping --embed",
                          call.call_args_list[-2].args[0])
            self.assertEqual(call.call_args.args[0][1:], ["--terminate", "17"])
            call.side_effect = [result("Session 2 active.\n")]
            with self.assertRaises(RuntimeError):
                metal_profile.replay(trace, embedded=0)
            self.assertNotIn("--terminate", call.call_args.args[0])


if __name__ == "__main__":
    unittest.main()
