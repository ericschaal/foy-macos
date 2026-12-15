"""No game, GUI, account, network or GPU required."""
from contextlib import redirect_stdout, redirect_stderr
import hashlib
from io import StringIO
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from . import cli, environment, pipeline, publish, settings
from .test_publish import fixture
from paths import APP_NAME, WINDOWS_EXE, ROOT


class CommandTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name).resolve()
        self.game = self.root / "Game input"
        self.game.mkdir()
        self.out = self.root / "My local apps"
        self.args = ["-o", str(self.out)]
        for value in (patch.object(publish, "ensure_idle"), patch.object(pipeline, "BUILD", self.root / "cache"),
                      patch.object(environment, "BUILD", self.root / "cache")):
            value.start()
            self.addCleanup(value.stop)

    def invoke(self, *args, success=True):
        buf = StringIO()
        with redirect_stdout(buf), redirect_stderr(StringIO()):
            code = cli.main([*args, "--json"])
        self.assertEqual(code, int(not success), buf.getvalue())
        result = json.loads(buf.getvalue())
        self.assertIs(result["ok"], success)
        return result

    def test_hang_summary_does_not_launch_or_require_an_install(self):
        with patch("diagnostics.hangs.summarize", return_value={"main_delay_ms": 8500}) as summary:
            self.assertEqual(self.invoke("hangs")["main_delay_ms"], 8500)
            summary.assert_called_once_with(None)
            sample = self.root / "private sample.txt"
            self.invoke("hangs", str(sample))
            summary.assert_called_with(sample)
        self.assertNotIn(str(sample), self.invoke("hangs", str(sample), success=False)["error"])
        self.assertFalse(self.out.exists())

    def test_terminal_hang_summary_explains_partial_samples_and_keeps_paths_private(self):
        from diagnostics.test_hangs import HEADER, ROWS, STACK
        path = self.root / "private sample.txt"
        path.write_text(HEADER + ROWS + STACK.replace("Thread_4322   PrivateLabel", "Thread_4322: Job.worker 4"))
        with redirect_stdout(StringIO()) as stdout:
            self.assertEqual(cli.main(["hangs", str(path)]), 0)
        text = stdout.getvalue()
        self.assertIn("8.995 s", text)
        self.assertIn("5.00%", text)
        self.assertIn("125.00%", text)
        self.assertIn("1,050 MiB", text)
        self.assertIn("9/12", text)
        self.assertIn("nanosleep", text)
        self.assertIn("Job workers", text)
        self.assertIn("Partial", text)
        self.assertIn("footer", text)
        self.assertNotRegex(text, r"PrivateLabel|private sample|54321|20260512|Thread_|/Users|0x[0-9a-f]")
        self.assertFalse(self.invoke("hangs", str(path))["sample"]["complete"])
        path.write_text(HEADER)
        with redirect_stdout(StringIO()) as stdout:
            self.assertEqual(cli.main(["hangs", str(path)]), 0)
        self.assertIn("unavailable", stdout.getvalue())

    def test_outside_install_and_custom_output_are_independent(self):
        with patch.object(pipeline.source_check, "verify", return_value={"files": 228}), \
                patch.object(pipeline, "Pipeline") as job:
            def create(folder, *, launcher, memory):
                fixture(folder, launcher=launcher)
                self.assertEqual(memory, "compact")
                return 22
            job.return_value.build.side_effect = create
            job.return_value.verify.return_value = {"format": 1}
            result = self.invoke("convert", str(self.game / WINDOWS_EXE), *self.args, "--memory", "compact",
                                 "--offline", "--aa", "taa", "--launcher")
            job.assert_called_once_with(self.game, offline=True)
            self.assertTrue(result["verified"] and result["launcher"])
            self.assertIsNone(result["backup"])
            self.assertEqual(settings.read(self.out)["aa"], "taa")
            self.assertEqual(list(self.game.iterdir()), [])

    def test_hardware_rejection_never_replaces_existing_build(self):
        fixture(self.out, "working")
        previous = publish._inventory(self.out)
        with patch.object(pipeline.source_check, "verify", return_value={}), patch.object(pipeline, "Pipeline") as job:
            job.return_value.build.side_effect = lambda folder, **kw: fixture(folder)
            job.return_value.verify.side_effect = ValueError("Metal failed")
            error = self.invoke("convert", str(self.game), *self.args, success=False)
        self.assertIn("Metal failed", error["error"])
        self.assertEqual(publish._inventory(self.out), previous)
        self.assertFalse(any(self.out.glob(".foy-*")))

    def test_upgrades_preserve_opt_ins_and_allow_returning_to_the_game(self):
        with patch.object(pipeline.source_check, "verify", return_value={}), patch.object(pipeline, "Pipeline") as job:
            def create(folder, *, launcher, memory):
                fixture(folder, launcher=launcher)
                manifest = folder / publish.MANIFEST
                meta = json.loads(manifest.read_text())
                meta.update(memory=memory, fixes=dict(version=1, aa=True, controls=["aa", "prewarm", "hang-reports"]))
                manifest.write_text(json.dumps(meta))
                return 1
            job.return_value.build.side_effect = create
            job.return_value.verify.return_value = {"format": 1}
            args = ["convert", str(self.game), *self.args]
            first = self.invoke(*args)
            self.assertFalse(first["launcher"])
            self.assertEqual((first["memory"], first["fixes"]), ("game", settings.DEFAULTS))
            self.invoke(*args, "--launcher", "--memory", "compact", "--aa", "taa", "--prewarm", "--hang-reports")
            kept = self.invoke(*args)
            self.assertTrue(kept["launcher"])
            self.assertEqual((kept["memory"], kept["fixes"]),
                             ("compact", dict(settings.DEFAULTS, aa="taa", prewarm=True, hang_reports=True)))
            off = self.invoke(*args, "--no-prewarm")
            self.assertEqual(off["fixes"], dict(settings.DEFAULTS, aa="taa", hang_reports=True))
            self.invoke(*args, "--prewarm")
            reset = self.invoke(*args, "--reset", "--no-launcher", "--memory", "game")
            self.assertFalse(reset["launcher"])
            self.assertEqual((reset["memory"], reset["fixes"]), ("game", settings.DEFAULTS))
            with patch.object(publish.subprocess, "run"):
                self.invoke("rollback", *self.args)
            self.assertEqual(settings.read(self.out), kept["fixes"])

    def test_json_usage_errors_respect_stdout_contract(self):
        for args in (["fixes", "--aa", "unknown"], ["convert", "--resolution", "1920x1080"],
                     ["fixes", "--window", "windowed"], ["fixes", "--reset", "--aa", "taa"],
                     ["fixes", "--reset", "--no-prewarm"], ["convert", "--prewarm", "--reset"],
                     ["fixes", "--reset", "--hang-reports"], ["convert", "--no-hang-reports", "--reset"],
                     ["play", "--prepare-shaders", "--launcher"], ["unsupported"]):
            output = StringIO()
            with redirect_stdout(output):
                self.assertEqual(cli.main([*args, "--json"]), 2)
            self.assertFalse(json.loads(output.getvalue())["ok"])

    def test_release_build_keeps_production_checks_without_the_observer_or_viewer(self):
        with patch.object(environment, "prepare", return_value=("python", "/sdk")):
            job = pipeline.Pipeline(self.game, offline=True)
        with patch.object(job, "run") as run, patch.object(pipeline, "_links", return_value=1), \
                patch.object(pipeline, "progress"):
            job.build(self.out, launcher=True, memory="game")

        args = {str(arg) for call in run.call_args_list for arg in call.args}
        self.assertTrue({"test_assembly", "diagnostics.test_crossplay", "diagnostics.test_hangs",
                         "diagnostics.test_managed_symbols", "graphics.test_warmup"} <= args)
        self.assertFalse({"--diagnostic", "diagnostics/install.py"} & args)
        for arg in args:
            self.assertFalse(arg.startswith(("experiments.", "experiments/", "renderer.", "renderer/")), arg)

    def test_incomplete_steam_copy_names_the_file_before_launch(self):
        fixture(self.out)
        app_id = self.out / publish.ID_FILE
        app_id.unlink()
        with patch.object(cli.subprocess, "run") as run:
            for value in (None, "", "0", "private-value"):
                with self.subTest(value=value):
                    if value is not None:
                        app_id.write_text(value)
                    result = self.invoke("play", *self.args, success=False)
                    self.assertIn(app_id.name, result["error"])
                    self.assertNotIn("private-value", result["error"])
                    self.assertEqual(app_id.read_text() if app_id.exists() else None, value)
            run.assert_not_called()

    def test_coop_failure_reports_the_check(self):
        fixture(self.out)
        report = {"ok": False, "failures": ["scene_order"]}
        with patch.object(environment, "prepare", return_value=("python", "/sdk")):
            job = pipeline.Pipeline(self.game, offline=True)
        with patch.object(job, "run", side_effect=subprocess.CalledProcessError(1, "audit", json.dumps(report))):
            with self.assertRaisesRegex(RuntimeError, "scene_order"):
                job.verify(self.out, gpu=False, source={})

    def test_concurrent_settings_change_during_build_is_not_discarded(self):
        fixture(self.out, "working")
        with patch.object(pipeline.source_check, "verify", return_value={}), patch.object(pipeline, "Pipeline") as job:
            def edit(folder, **kwargs):
                fixture(folder)
                settings.write(self.out, dict(settings.DEFAULTS, aa="smaa"))
                return 1
            job.return_value.build.side_effect = edit
            job.return_value.verify.return_value = {"format": 1}
            result = self.invoke("convert", str(self.game), *self.args, success=False)
        self.assertIn("changed", result["error"])
        self.assertEqual(publish.installed(self.out)["version"], "working")
        self.assertEqual(settings.read(self.out)["aa"], "smaa")

    def test_fixes_require_capable_app_and_do_not_launch_implicitly(self):
        fixture(self.out)
        self.invoke("fixes", *self.args, "--aa", "taa", success=False)
        manifest = self.out / publish.MANIFEST
        meta = json.loads(manifest.read_text())
        meta["fixes"] = {"version": 1, "aa": True, "controls": ["aa"]}
        manifest.write_text(json.dumps(meta))
        with patch.object(cli.subprocess, "run") as run:
            self.invoke("fixes", *self.args, "--aa", "taa")
            self.assertEqual(self.invoke("fixes", *self.args)["fixes"]["aa"], "taa")
            self.invoke("play", *self.args, "--launcher", success=False)
            run.assert_not_called()
            self.invoke("play", *self.args)
            run.assert_called_once_with(["/usr/bin/open", self.out / APP_NAME], check=True)
        self.assertEqual(self.invoke("fixes", *self.args, "--reset")["fixes"], settings.DEFAULTS)

    def test_shader_warmup_is_capability_gated_and_preserves_aa(self):
        fixture(self.out)
        manifest = self.out / publish.MANIFEST
        meta = json.loads(manifest.read_text())
        settings.write(self.out, dict(settings.DEFAULTS, aa="taa"))
        prior = (self.out / settings.FILE).read_bytes()
        for controls in (None, ["aa"], "prewarm"):
            meta["fixes"] = dict(version=1, aa=True)
            if controls is not None:
                meta["fixes"]["controls"] = controls
            manifest.write_text(json.dumps(meta))
            self.invoke("fixes", *self.args, "--prewarm", success=False)
            self.assertEqual((self.out / settings.FILE).read_bytes(), prior)
        meta["fixes"]["controls"] = ["aa", "prewarm"]
        manifest.write_text(json.dumps(meta))
        with patch.object(cli.subprocess, "run") as run:
            on = self.invoke("fixes", *self.args, "--prewarm")
            self.assertEqual(on["fixes"], dict(settings.DEFAULTS, aa="taa", prewarm=True))
            self.assertFalse(self.invoke("fixes", *self.args, "--prewarm")["changed"])
            self.invoke("fixes", *self.args, "--aa", "game")
            self.assertEqual(settings.read(self.out), dict(settings.DEFAULTS, prewarm=True))
            self.invoke("fixes", *self.args, "--aa", "fxaa", "--no-prewarm")
            self.assertEqual(settings.read(self.out), dict(settings.DEFAULTS, aa="fxaa"))
            self.invoke("fixes", *self.args, "--aa", "taa", "--prewarm")
            run.assert_not_called()
            self.invoke("play", *self.args)
            run.assert_called_once_with(["/usr/bin/open", self.out / APP_NAME], check=True)
        self.assertEqual(self.invoke("fixes", *self.args, "--reset")["fixes"], settings.DEFAULTS)

    def test_shared_taa_requires_a_capable_app_and_preserves_other_fixes(self):
        fixture(self.out)
        manifest = self.out / publish.MANIFEST
        meta = json.loads(manifest.read_text())
        meta["fixes"] = dict(version=1, aa=True, controls=["aa", "prewarm", "hang-reports"])
        manifest.write_text(json.dumps(meta))
        flags = ["fixes", *self.args, "--aa", "taa-shared"]
        self.invoke(*flags, success=False)
        self.assertEqual(settings.read(self.out), settings.DEFAULTS)
        self.invoke("fixes", *self.args, "--aa", "taa", "--prewarm", "--hang-reports")
        meta["fixes"]["controls"].append("taa-shared")
        manifest.write_text(json.dumps(meta))
        enabled = self.invoke(*flags)["fixes"]
        self.assertEqual(enabled, dict(settings.DEFAULTS, aa="taa-shared", prewarm=True, hang_reports=True))
        self.assertEqual(settings.read(self.out), enabled)
        meta["fixes"]["controls"].remove("taa-shared")
        manifest.write_text(json.dumps(meta))
        with patch("converter.cli.subprocess.run") as run:
            self.invoke("play", *self.args, success=False)
            run.assert_not_called()
        self.invoke("fixes", *self.args, "--aa", "taa")
        self.assertEqual(settings.read(self.out), dict(enabled, aa="taa"))

    def test_hang_report_toggle_needs_new_app(self):
        fixture(self.out)
        manifest = self.out / publish.MANIFEST
        meta = json.loads(manifest.read_text())
        meta["fixes"] = dict(version=1, aa=True, controls=["aa", "prewarm"])
        manifest.write_text(json.dumps(meta))
        self.invoke("fixes", *self.args, "--hang-reports", success=False)
        self.assertEqual(settings.read(self.out), settings.DEFAULTS)
        meta["fixes"]["controls"].append("hang-reports")
        manifest.write_text(json.dumps(meta))
        on = self.invoke("fixes", *self.args, "--hang-reports", "--prewarm", "--aa", "taa")
        self.assertEqual(on["fixes"], dict(settings.DEFAULTS, aa="taa", prewarm=True, hang_reports=True))
        off = self.invoke("fixes", *self.args, "--no-hang-reports")
        self.assertEqual(off["fixes"], dict(settings.DEFAULTS, aa="taa", prewarm=True))

    def test_no_display_arguments_and_launcher_can_acquire_the_lock_immediately(self):
        fixture(self.out, launcher=True)
        def start(command, **kwargs):
            with settings.locked(self.out):
                self.assertEqual(command, ["/usr/bin/open", self.out / publish.LAUNCHER])
        with patch.object(cli.subprocess, "run", side_effect=start) as run:
            self.invoke("play", *self.args, "--launcher")
            run.assert_called_once()

    def test_one_launch_preparation_is_explicit_and_never_rewrites_the_sidecar(self):
        fixture(self.out, launcher=True)
        manifest = self.out / publish.MANIFEST
        meta = json.loads(manifest.read_bytes())
        settings.write(self.out, dict(settings.DEFAULTS, aa="taa"))
        raw = (self.out / settings.FILE).read_bytes()
        with patch.object(cli.subprocess, "run") as run:
            self.invoke("play", *self.args, "--prepare-shaders", success=False)
            run.assert_not_called()
            meta["fixes"] = dict(version=1, aa=True, controls=["aa", "prewarm", "prepare-shaders"])
            manifest.write_text(json.dumps(meta))
            result = self.invoke("play", *self.args, "--prepare-shaders")
            self.assertTrue(result["prepare_shaders"])
            run.assert_called_once_with(["/usr/bin/open", self.out / APP_NAME, "--args",
                                         "-foy-prepare-shaders", "-max-async-pso-job-count", "1"], check=True)
            self.assertEqual((self.out / settings.FILE).read_bytes(), raw)
            self.assertFalse(self.invoke("play", *self.args)["prepare_shaders"])
            run.assert_called_with(["/usr/bin/open", self.out / APP_NAME], check=True)

    def test_update_carries_only_aa_and_keeps_old_display_choices_in_backup(self):
        fixture(self.out, launcher=True)
        manifest = self.out / publish.MANIFEST
        meta = json.loads(manifest.read_text())
        meta["fixes"] = {"version": 1, "aa": True}
        manifest.write_text(json.dumps(meta))
        previous = json.dumps(dict(settings.DEFAULTS, aa="taa", window="windowed", resolution="1600x900"))
        (self.out / settings.FILE).write_text(previous)
        with patch.object(pipeline.source_check, "verify", return_value={}), patch.object(pipeline, "Pipeline") as job:
            def create(folder, *, launcher, memory):
                fixture(folder, launcher=launcher)
                return 1
            job.return_value.build.side_effect = create
            job.return_value.verify.return_value = {"format": 1}
            result = self.invoke("convert", str(self.game), *self.args)
        self.assertEqual(settings.read(self.out), {"version": 1, "aa": "taa"})
        self.assertEqual((Path(result["backup"]) / settings.FILE).read_text(), previous)

    def test_reject_unsafe_destinations(self):
        link = self.root / "alias"
        link.symlink_to(self.game)
        for dest in (link, self.game, self.game / "nested", ROOT / ".git", ROOT, self.root / "old.app",
                     self.root / "old.app/Contents", ROOT / "out/.foy-backup-old", ROOT / "game"):
            with self.subTest(dest=dest), self.assertRaises(ValueError):
                pipeline.output_directory(dest, self.game)

    def test_all_direct_requirements_are_in_the_arm64_lock(self):
        versions = {k.lower(): v for k, v in environment.pins().items()}
        for name, value in environment.pins(ROOT / "requirements.txt").items():
            self.assertEqual(versions[name.lower()], value)

    def test_reject_empty_missing_duplicate_and_failed_pipeline_reports(self):
        path = self.root / "cache/graphics"
        path.mkdir(parents=True)
        requests = path / "link-requests.json"
        requests.write_text(json.dumps([["a", "shader1"], ["b", "shader2"]]))
        digest = hashlib.sha256(requests.read_bytes()).hexdigest()
        ok = [dict(job=i, name=letter, error="", requests_sha256=digest) for i, letter in enumerate("ab")]
        def verify(rows):
            (path / "link-report.ndjson").write_text("".join(json.dumps(r)+"\n" for r in rows))
            return pipeline._links()
        self.assertEqual(verify(ok[::-1]), 2)
        for bad in ([], ok[:1], ok + [ok[0]], [ok[0], dict(ok[1], error="failed")],
                    [dict(ok[0], error=None), ok[1]], [dict(ok[1], job=0)],
                    [dict(ok[0], requests_sha256="0"*64), ok[1]]):
            with self.assertRaises(ValueError):
                verify(bad)
        requests.write_text(json.dumps([["a", "shader2"], ["b", "shader1"]]))
        with self.assertRaises(ValueError):
            verify(ok)

    def test_shader_plan_must_match_declared_capability_and_receipt(self):
        resources = self.out / APP_NAME / "Contents/Resources"
        resources.mkdir(parents=True)
        path = resources / "FOYWarmup.tsv"
        old = dict(fixes=dict(controls=["aa"]))
        self.assertIsNone(pipeline._warmup(self.out, old, scenes=2))
        payload = b"1\t4\tExample\t00000300\tLIGHT\n"
        meta = dict(backend="metal-async", rows=1, scenes=2, scene_rows=[1, 0], sha256=hashlib.sha256(payload).hexdigest(),
                    bytes=len(payload), covered_references=3, references=4)
        executable = resources.parent / "MacOS/FountainOfYouth"
        executable.parent.mkdir()
        executable.write_bytes(b"fixture")
        entry = dict(option="-max-async-pso-job-count", value="1", sha256=hashlib.sha256(b"fixture").hexdigest())
        current = dict(fixes=dict(controls=["aa", "prewarm"]), warmup=meta, entry=entry)
        with self.assertRaises(ValueError):
            pipeline._warmup(self.out, current, scenes=2)
        path.write_bytes(payload)
        self.assertEqual(pipeline._warmup(self.out, current, scenes=2)["rows"], 1)
        indexed = dict(current, fixes=dict(controls=["aa", "prewarm", "prepare-shaders"]),
                       settings=dict(ResourceManager=dict(shader_references=1)),
                       warmup=dict(meta, shader_names=1, shader_resources=[dict(m_FileID=1, m_PathID=10)]))
        self.assertEqual(pipeline._warmup(self.out, indexed, scenes=2)["shader_names"], 1)
        for bad in (dict(indexed, settings={}), dict(indexed, warmup=meta),
                    dict(indexed, warmup=dict(indexed["warmup"], shader_names=2))):
            with self.assertRaisesRegex(ValueError, "catalog"):
                pipeline._warmup(self.out, bad, scenes=2)
        for manifest in (old, dict(current, warmup=dict(meta, rows=2)), dict(current, warmup=dict(meta, scenes=1)),
                         dict(current, entry=None), dict(current, entry=dict(entry, value="0")),
                         dict(current, entry=dict(entry, sha256="stale")),
                         dict(current, warmup=dict(meta, backend="legacy")),
                         dict(current, warmup=dict(meta, covered_references=5)), dict(current, warmup=None)):
            with self.assertRaises(ValueError):
                pipeline._warmup(self.out, manifest, scenes=2)
        path.write_bytes(payload.replace(b"LIGHT", b"OTHER"))
        with self.assertRaises(ValueError):
            pipeline._warmup(self.out, current, scenes=2)
        for unsafe in (payload.replace(b"LIGHT", b"PROCEDURAL_INSTANCING_ON"),
                       payload.replace(b"LIGHT", b"DOTS_INSTANCING_ON"),
                       payload.replace(b"00000300", b"0000030004000201"),
                       payload.replace(b"00000300", b"000x0300")):
            path.write_bytes(unsafe)
            updated = dict(meta, bytes=len(unsafe), sha256=hashlib.sha256(unsafe).hexdigest())
            with self.assertRaisesRegex(ValueError, "Unsupported"):
                pipeline._warmup(self.out, dict(current, warmup=updated), scenes=2)

    def test_exact_shader_catalog_distinguishes_same_name_resources(self):
        fixture(self.out, "fixture")
        path = self.out / APP_NAME / "Contents/Resources/FOYWarmup.tsv"
        path.parent.mkdir()
        payload = (b"1\t4\tA\t00000300\tLIGHT\t0001\n"
                   b"1\t4\tA\t00000300\tLIGHT\t0000\n"
                   b"1\t8\tA\t00000300\t\t0001\n"
                   b"1\t0\tB\t00000300\t\t0002\n")
        a, b, c = [dict(m_FileID=i, m_PathID=j) for i, j in ((1, 7), (1, 9), (2, 7))]
        metadata = dict(format=2, backend="metal-async", rows=4, scenes=1, scene_rows=[4],
                        covered_references=3, references=4, shader_names=2, shader_resources=[a, b, c])
        manifest = dict(fixes=dict(controls=["aa", "prewarm", "prepare-shaders"]),
                        entry=dict(option="-max-async-pso-job-count", value="1",
                                   sha256=hashlib.sha256(b"fixture").hexdigest()),
                        settings=dict(ResourceManager=dict(shader_references=3)))

        def verify(raw=payload, meta=metadata, **changes):
            path.write_bytes(raw)
            warmup = dict(meta, bytes=len(raw), sha256=hashlib.sha256(raw).hexdigest())
            return pipeline._warmup(self.out, dict(manifest, warmup=warmup, **changes), scenes=1)

        self.assertEqual(verify()["shader_names"], 2)
        with self.assertRaises(ValueError):
            verify(fixes=dict(controls=["aa", "prewarm"]))
        for slot in (b"000", b"00000", b"+000", b"000A", b"0003", b"0001", b"00\xc2\xb2"):
            with self.subTest(slot=slot), self.assertRaises(ValueError):
                verify(payload.replace(b"0000\n", slot + b"\n"))
        with self.assertRaisesRegex(ValueError, "inconsistent shader name"):
            verify(payload.replace(b"8\tA", b"8\tB"))
        for refs in ([a, a, c], [b, a, c], [a, b, None], [a, b, {}],
                     [a, b, dict(c, m_PathID=0)], [a, b, dict(c, m_FileID=True)]):
            with self.subTest(refs=refs), self.assertRaises(ValueError):
                verify(meta=dict(metadata, shader_resources=refs))
        for version in (None, 1, 2.0, "2", 3):
            with self.subTest(version=version), self.assertRaises(ValueError):
                verify(meta=dict(metadata, format=version))
        legacy = metadata.copy()
        del legacy["format"]
        with self.assertRaisesRegex(ValueError, "column"):
            verify(meta=legacy)
        with self.assertRaisesRegex(ValueError, "column"):
            verify(payload.replace(b"\t0001\n", b"\n"))
