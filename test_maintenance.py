"""Use only synthetic builds and sparse frame streams in fresh temporary roots."""
import json
import os
from pathlib import Path
import plistlib
import tempfile
import unittest

import maintenance
from paths import APP_NAME, NAME, STEAM_BUILD, STEAM_ID


class MaintenanceTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="cache fixtures ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        for marker in ("build.sh", "assemble.py"):
            (self.root / marker).touch()
        self.build = self.root / ".build"
        self.build.mkdir()

    def bundle(self, name):
        diagnostic = name.startswith("diag-previous-")
        identifier = "local.foy.prototype" + (".test.123456abcdef" if diagnostic else "")
        folder = self.build / name
        contents = folder / APP_NAME / "Contents"
        data = contents / "Resources/Data"
        (data / "Managed").mkdir(parents=True)
        (contents / "MacOS").mkdir()
        (contents / "MacOS/FountainOfYouth").write_bytes(b"fixture")
        (data / "globalgamemanagers").write_bytes(b"asset")
        if diagnostic:
            (data / "app.info").write_text("FOY Diagnostics\nFOY Network Test")
            (data / "Managed/FoyDiagnostics.dll").write_bytes(b"test")
        else:
            (folder / "steam_appid.txt").write_text(STEAM_ID)
            (data / "app.info").write_text("Odinsoft\n" + NAME)
        (data / "Managed/Assembly-CSharp.dll").write_bytes(b"game")
        (contents / "Info.plist").write_bytes(plistlib.dumps(dict(
            CFBundleIdentifier=identifier, CFBundleExecutable="FountainOfYouth",
            CFBundleName=NAME, CFBundleVersion=STEAM_BUILD)))
        (folder / "manifest.json").write_text(json.dumps(dict(
            game=NAME, arch="arm64", diagnostic=diagnostic, steam_build=STEAM_BUILD,
            bundle_identifier=identifier)))
        (contents / "_CodeSignature").mkdir()
        sealed = {p.relative_to(contents).as_posix(): {} for p in data.rglob("*") if p.is_file()}
        (contents / "_CodeSignature/CodeResources").write_bytes(plistlib.dumps({"files2": sealed}))
        return folder

    def capture(self, name, mode="flicker"):
        run = self.build / "logs" / name
        targets = []
        for case in maintenance._CASES[mode].split():
            path = run / case
            path.mkdir(parents=True)
            count = 120 if mode == "temporal" and case.startswith("aa-") else 90
            frames = [dict(event="flicker_frame", width=1280, height=720, i=i) for i in range(count)]
            (path / "events.jsonl").write_text("".join(json.dumps(f)+"\n" for f in frames))
            names = {"flicker.rgba": 4*count}
            if mode == "shadow_trace":
                names.update({"mask.r8": count, "depth.f32": 4})
            for file, stride in names.items():
                targets.append(path / file)
                with targets[-1].open("wb") as stream:
                    stream.truncate(1280*720*stride)
        summary = dict(reload=True, return_code=0, checks=dict(closed=True, isolated=True, completed=True))
        summary["checks"][mode] = True
        (run / "summary.json").write_text(json.dumps(summary))
        return run, targets

    def dive(self, name, size=(1280, 720)):
        run = self.build / "logs" / name
        run.mkdir(parents=True)
        width, height = size
        rows = [dict(event="profile", isolated=True, host_test=True), dict(event="started", renderer="Metal")]
        targets, views = [], {}
        for phase in ("air", "shallow", "deep", "seabed", "volume-off", "repeat", "up", "return"):
            wet = phase not in ("air", "return")
            rows.extend([dict(event="dive", phase=phase, camera=True, active=wet, width=width, height_px=height),
                         dict(event="water_pass", phase=phase, spans=wet)])
            views[phase] = dict(ok=True, pixels=width*height)
            for plane in ("opaque", "filtered", "before", "after"):
                views[phase][plane] = dict(ok=True)
                targets.append(run / f"{phase}-{plane}.rgba16f")
                with targets[-1].open("wb") as stream:
                    stream.truncate(width*height*8)
        display = dict(width=width, height=height)
        rows.extend([dict(event="display", **display), dict(event="playable", restored=True),
                     dict(event="host_stop", reason="complete"), dict(event="quitting")])
        rows.insert(6, dict(event="frames"))
        (run / "events.jsonl").write_text("".join(json.dumps(row)+"\n" for row in rows))
        checks = dict(isolated=True, completed=True, closed=True, underwater=True)
        summary = dict(reload=True, return_code=0, checks=checks, display=[display],
                       underwater=dict(ok=True, views=views))
        (run / "summary.json").write_text(json.dumps(summary))
        return run, targets

    def test_preview_and_apply_only_verified_obsolete_builds(self):
        old = [self.bundle("diag-previous-abc01_23"), self.bundle("candidate-abcdef12")]
        protected = [self.bundle(name) for name in ("play-previous-abcd1234", "test", "working", "current",
                                                     "candidate-not-a-temp", "candidate-abcd1234.old")]
        expected = [p for d in old for p in d.rglob("*") if p.is_file()]
        preview = maintenance.clean(self.root)
        self.assertEqual(preview["logical_bytes"], sum(p.stat().st_size for p in expected))
        self.assertEqual(preview["files"], len(expected))
        self.assertFalse(preview["apply"])
        self.assertEqual(preview["groups"]["diagnostics"]["items"], 1)
        self.assertEqual(preview["groups"]["candidates"]["items"], 1)
        self.assertEqual(maintenance.clean(self.root, apply=True), preview | {"apply": True})
        self.assertTrue(all(not p.exists() for p in old))
        self.assertTrue(all((p / "manifest.json").is_file() for p in protected))
        self.assertEqual(maintenance.clean(self.root, apply=True)["files"], 0)

    def test_nested_renderlab_and_current_references_protect_candidates(self):
        lab = self.build / "renderlab/old lab/Contents"
        lab.mkdir(parents=True)
        for i in range(4):
            folder = self.bundle(f"candidate-{i:08d}")
            target = folder / APP_NAME / "Contents/Resources/Data/globalgamemanagers"
            if i == 0:
                (lab / "asset").symlink_to(os.path.relpath(target, lab))
            elif i == 1:
                (lab / "missing asset").symlink_to(target.with_name("already removed"))
            elif i == 2:
                (self.build / "current").symlink_to(folder)
            else:
                (self.root / "out").mkdir()
                (self.root / "out" / APP_NAME).symlink_to(folder / APP_NAME)
        report = maintenance.clean(self.root, apply=True)
        self.assertEqual(report["files"], 0)
        self.assertEqual(report["skipped"]["referenced"], 4)

    def test_extra_files_and_links_protect_whole_trees(self):
        keep = self.root / "private.txt"
        keep.write_text("untouched")
        for i, leaf in enumerate(["readme.txt", "save.sav", "link", "hardlink", "manifest"]):
            folder = self.bundle(f"diag-previous-{i:08d}")
            target = folder / APP_NAME / "Contents" / leaf
            if leaf == "link":
                target.symlink_to(keep)
            elif leaf == "hardlink":
                target.hardlink_to(keep)
            elif leaf == "manifest":
                (folder / "manifest.json").write_text('{"game":"other"}')
            else:
                target.touch()
        (self.build / "candidate-abcd1234").symlink_to(self.root)
        self.assertEqual(maintenance.clean(self.root, apply=True)["files"], 0)
        self.assertEqual(keep.read_text(), "untouched")

    def test_native_helper_requires_the_signed_inventory(self):
        accepted = self.bundle("diag-previous-abcdef12")
        protected = self.bundle("candidate-abcdef12")
        for folder in (accepted, protected):
            contents = folder / APP_NAME / "Contents"
            seal = contents / "_CodeSignature/CodeResources"
            data = plistlib.loads(seal.read_bytes())
            for rel in ("Frameworks/UnityPlayer.dylib", "Helpers/FOYShaderProgress"):
                target = contents / rel
                target.parent.mkdir()
                target.write_bytes(b"fixture")
                if folder == accepted or rel.startswith("Frameworks/"):
                    data["files2"][rel] = dict(cdhash=bytes(20))
            seal.write_bytes(plistlib.dumps(data))
        result = maintenance.clean(self.root, apply=True)
        self.assertEqual(result["groups"]["diagnostics"]["items"], 1)
        self.assertFalse(accepted.exists())
        self.assertTrue((protected / APP_NAME / "Contents/Helpers/FOYShaderProgress").is_file())

    def test_opt_in_only_removes_generated_streams(self):
        run, targets = self.capture("reload-abc12_34", "shadow_trace")
        _, temporal = self.capture("reload-aaa22222", "temporal")
        targets.extend(temporal)
        keep = [run / name for name in ("summary.json", "reference/events.jsonl", "Player.log",
                                        "reference/test.png", "reference/frame.rgba", "compare.html",
                                        "custom/flicker.rgba", "reference/save.sav")]
        for p in keep[2:]:
            p.parent.mkdir(exist_ok=True)
            p.write_text("private")
        self.assertEqual(maintenance.clean(self.root, apply=True)["files"], 0)
        preview = maintenance.clean(self.root, captures=True)
        self.assertEqual(preview["logical_bytes"], sum(p.stat().st_size for p in targets))
        self.assertEqual(preview["files"], 19)
        maintenance.clean(self.root, captures=True, apply=True)
        self.assertTrue(all(p.is_file() for p in keep))
        self.assertTrue(all(not p.exists() for p in targets))

    def test_incomplete_changed_and_unrelated_runs_are_not_disposable(self):
        run, _ = self.capture("reload-00000001")
        summary = run / "summary.json"
        info = json.loads(summary.read_text())
        info["checks"]["closed"] = False
        summary.write_text(json.dumps(info))
        run, _ = self.capture("reload-00000002")
        (run / "summary.json").unlink()
        _, files = self.capture("reload-00000003")
        files[1].write_text("unknown")
        run, _ = self.capture("reload-00000004")
        (run / "aa-1/events.jsonl").write_text("[]")
        self.capture("host-00000005")
        (self.build / "logs/reload-00000006").symlink_to(self.root)
        self.assertEqual(maintenance.clean(self.root, captures=True, apply=True)["files"], 0)

    def test_underwater_only_removes_the_complete_opted_in_raw_set(self):
        run, targets = self.dive("reload-abc12_34")
        _, high = self.dive("reload-aaa22222", (1920, 1080))
        targets.extend(high)
        keep = [run / name for name in ("summary.json", "events.jsonl", "Player.log", "console.log",
                                        "seabed.png", "untouched.png", "compare.html",
                                        "untouched-before.rgba16f", "air-extra.rgba16f", "other.rgba16f")]
        for path in keep[2:]:
            path.write_text("untouched")
        self.assertEqual(maintenance.clean(self.root, apply=True)["files"], 0)
        preview = maintenance.clean(self.root, captures=True)
        self.assertEqual(preview["groups"]["captures"], dict(items=2, files=64,
                         logical_bytes=(1280*720 + 1920*1080)*32*8))
        self.assertTrue(all(path.exists() for path in targets))
        self.assertEqual(maintenance.clean(self.root, captures=True, apply=True), preview | {"apply": True})
        self.assertTrue(all(path.is_file() for path in keep))
        self.assertFalse(any(path.exists() for path in targets))
        self.assertEqual(maintenance.clean(self.root, captures=True)["skipped"], {})

    def test_underwater_requires_matching_summary_events_and_app_lifecycle(self):
        run, targets = self.dive("reload-oooooooo")
        events = run / "events.jsonl"
        summary = run / "summary.json"
        lines, text = events.read_text().splitlines(), summary.read_text()
        for key in ("isolated", "renderer", "duplicate", "phase", "spans", "width", "display",
                    "restored", "stop", "quitting", "failed", "pixels", "plane", "mixed"):
            with self.subTest(key=key):
                rows = list(map(json.loads, lines))
                report = json.loads(text)
                view = report["underwater"]["views"]["air"]
                if key == "isolated":
                    rows[0][key] = False
                elif key == "renderer":
                    rows[1][key] = "other"
                elif key == "duplicate":
                    rows.insert(4, rows[2])
                elif key == "phase":
                    rows[2][key] = "../other"
                elif key == "spans":
                    rows[3][key] = True
                elif key == "width":
                    rows[4]["width"], rows[4]["height_px"] = 720, 1280
                elif key == "display":
                    report[key][0]["width"] = 1920
                elif key == "restored":
                    rows[-3][key] = False
                elif key == "stop":
                    rows[-2]["reason"] = "timeout"
                elif key == "quitting":
                    rows.pop()
                elif key == "failed":
                    report["checks"]["underwater"] = False
                elif key == "pixels":
                    view["pixels"] = 1
                elif key == "plane":
                    del view["before"]
                elif key == "mixed":
                    report["checks"]["flicker"] = True
                events.write_text("".join(json.dumps(r)+"\n" for r in rows))
                summary.write_text(json.dumps(report))
                self.assertEqual(maintenance.clean(self.root, captures=True, apply=True)["files"], 0)
                self.assertTrue(all(file.exists() for file in targets))

    def test_underwater_rejects_missing_changed_or_linked_sets(self):
        for i, why in enumerate(("missing", "resized", "newer", "hardlink", "symlink", "events")):
            run, targets = self.dive(f"reload-{i:08d}")
            target = targets[-1]
            if why == "missing":
                target.unlink()
            elif why == "resized":
                target.write_bytes(b"x")
            elif why == "newer":
                t = (run / "summary.json").stat().st_mtime_ns + 1_000_000_000
                os.utime(target, ns=(t, t))
            elif why == "hardlink":
                (self.root / "private").hardlink_to(target)
            elif why == "symlink":
                target.unlink()
                target.symlink_to(targets[0])
            else:
                (run / "events.jsonl").unlink()
            self.assertEqual(maintenance.clean(self.root, captures=True, apply=True)["files"], 0)
            self.assertTrue(targets[0].is_file())

    def test_unsafe_roots_and_subdirectories_are_rejected(self):
        alias = self.root / "alias"
        alias.symlink_to(self.root)
        for path in (alias, self.build):
            with self.assertRaises(ValueError):
                maintenance.clean(path, apply=True)
        for name in ("logs", "renderlab"):
            link = self.build / name
            link.symlink_to(self.root)
            with self.assertRaises(ValueError):
                maintenance.clean(self.root, apply=True, captures=True)
            link.unlink()
        self.build.rmdir()
        self.build.symlink_to(self.root)
        with self.assertRaises(ValueError):
            maintenance.clean(self.root, apply=True)

    def test_swapped_parent_cannot_redirect_a_planned_deletion(self):
        directory = self.build / "captures"
        directory.mkdir()
        target = directory / "flicker.rgba"
        target.touch()
        inventory = {target: target.lstat()}
        outside = self.root / "outside"
        directory.rename(outside)
        directory.symlink_to(outside)
        with self.assertRaises(OSError):
            maintenance._remove(self.build, inventory)
        self.assertTrue((outside / target.name).exists())
