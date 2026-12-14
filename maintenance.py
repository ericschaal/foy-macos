"""Inventory disposable local builds and completed diagnostic readbacks."""
from collections import Counter
import json
import os
from pathlib import Path
import plistlib
import re
import stat

from paths import APP_NAME, NAME, STEAM_BUILD, STEAM_ID


_BUILD = re.compile(r"(diag-previous|candidate)-[a-z0-9_]{8}")
_RUN = re.compile(r"reload-[a-z0-9_]{8}")
_CASES = {
    "flicker": "aa-0 aa-1 aa-2",
    "temporal": "aa-1 aa-3 pan-1 pan-3",
    "lighting": "reference scattering lighting ambient shadow filter shadowless volume-off ambient-off repeat",
    "shadow_study": "reference hard near near-fixed projection two-cascades probes-off clouds-off shadowless repeat",
    "shadow_trace": "reference geometric balanced projection repeat",
}


def _file(path):
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise ValueError("Expected an unlinked regular file")
    return info


def _read(path):
    if _file(path).st_size > 1024 * 1024:
        raise ValueError("Unexpected metadata size")
    return path.read_bytes()


def _directory(path):
    if path.is_symlink() or not path.is_dir():
        raise ValueError("Expected a local directory")


def _references(build):
    """Include links in old render labs and links to individual files in a build."""
    lab = build / "renderlab"
    links = [p for p in build.iterdir() if p.is_symlink()]
    for location in (build.parent / "out", build / "test", build / "working", build / "current"):
        if location.is_symlink():
            links.append(location)
        elif (location / APP_NAME).is_symlink():
            links.append(location / APP_NAME)
    if lab.exists() or lab.is_symlink():
        _directory(lab)
        pending = [lab]
        while pending:
            for entry in pending.pop().iterdir():
                if entry.is_symlink():
                    links.append(entry)
                elif entry.is_dir():
                    pending.append(entry)
    held = set()
    for link in links:
        target = link.resolve()
        for path in (target, *target.parents):
            if path.exists() and path.parent.samefile(build):
                held.add(path.stat().st_ino)
    return held


def _obsolete(path, diagnostic):
    """Recognize assembler output and refuse the entire tree if it contains extra files."""
    _directory(path)
    inventory = {path: path.lstat()}
    pending = [path]
    while pending:
        for entry in pending.pop().iterdir():
            info = entry.lstat()
            if info.st_dev != inventory[path].st_dev or entry.is_symlink():
                raise ValueError("Linked build entry")
            if stat.S_ISDIR(info.st_mode):
                pending.append(entry)
            elif not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise ValueError("Unexpected build entry")
            inventory[entry] = info
    app = path / APP_NAME
    contents = app / "Contents"
    data = contents / "Resources/Data"
    manifest = path / "manifest.json"
    steam = path / "steam_appid.txt"
    report = json.loads(_read(manifest))
    info = plistlib.loads(_read(contents / "Info.plist"))
    identity = r"local\.foy\.prototype" + (r"\.test(?:\.[0-9a-f]{12})?" if diagnostic else "")
    identity_data = ["FOY Diagnostics", "FOY Network Test"] if diagnostic else ["Odinsoft", NAME]
    if (report["game"] != NAME or report["arch"] != "arm64" or report["diagnostic"] is not diagnostic
            or report["steam_build"] != STEAM_BUILD or info["CFBundleVersion"] != STEAM_BUILD
            or info["CFBundleName"] != NAME or info["CFBundleExecutable"] != "FountainOfYouth"
            or not re.fullmatch(identity, info["CFBundleIdentifier"])
            or info["CFBundleIdentifier"] != report["bundle_identifier"]
            or contents / "MacOS/FountainOfYouth" not in inventory or data / "globalgamemanagers" not in inventory
            or (data / "Managed/FoyDiagnostics.dll" in inventory) != diagnostic
            or _read(data / "app.info").decode().splitlines() != identity_data
            or ((not diagnostic or steam in inventory) and _read(steam).decode().strip() != STEAM_ID)):
        raise ValueError("Unrecognized local build")
    # Use the signed inventory as an allowlist only. Never delete a path obtained from a plist.
    seal = plistlib.loads(_read(contents / "_CodeSignature/CodeResources"))
    allowed = set(seal["files2"]) | {"Info.plist", "MacOS/FountainOfYouth", "_CodeSignature/CodeResources"}
    plugin = "PlugIns/steam_api.bundle"
    if plugin in allowed:
        allowed.update(f"{plugin}/Contents/{rel}" for rel in
                       ("Info.plist", "MacOS/libsteam_api.dylib", "_CodeSignature/CodeResources"))
    for entry, meta in inventory.items():
        if stat.S_ISDIR(meta.st_mode):
            if not any(entry.iterdir()):
                raise ValueError("Unexpected empty directory")
        elif entry not in (manifest, steam) and (
                entry.relative_to(contents).as_posix() not in allowed
                or entry.suffix.lower() in {".sav", ".log", ".png", ".html"}):
            raise ValueError("Unexpected build file")
    return inventory


def _underwater(run, report):
    """Only a complete set from the isolated camera probe. Screenshot files stay in place."""
    from diagnostics.underwater import PHASES, PLANES, PIXEL

    study = report["underwater"]
    views = study["views"]
    if (study["ok"] is not True or set(views) != set(PHASES)
            or type(report["return_code"]) is not int):
        raise ValueError("Incomplete underwater summary")
    log = run / "events.jsonl"
    finished = _file(log).st_mtime_ns
    if finished > _file(run / "summary.json").st_mtime_ns:
        raise ValueError("Changed capture events")
    expected = ["profile", "started"] + ["dive", "water_pass"] * len(PHASES) + [
        "display", "playable", "host_stop", "quitting"]
    events = [json.loads(row) for row in _read(log).splitlines()]
    rows = [e for e in events if e["event"] in expected or e["event"] == "probe_error"]
    if ([e["event"] for e in rows] != expected or rows[0]["isolated"] is not True
            or rows[0]["host_test"] is not True or rows[1]["renderer"] != "Metal"
            or rows[-3]["restored"] is not True or rows[-2]["reason"] != "complete"):
        raise ValueError("Not a finished underwater reload")
    display, = report["display"]
    size = display["width"], display["height"]
    if (size not in ((1280, 720), (1920, 1080)) or not all(type(v) is int for v in size)
            or size != (rows[-4]["width"], rows[-4]["height"])):
        raise ValueError("Unexpected capture display")
    pixels = size[0] * size[1]
    files = {}
    present = {p.name for p in run.iterdir()}
    for phase, dive, span in zip(PHASES, rows[2:-4:2], rows[3:-4:2], strict=True):
        view = views[phase]
        wet = phase not in ("air", "return")
        if (dive["phase"] != phase or span["phase"] != phase or span["spans"] is not wet
                or dive["camera"] is not True or dive["active"] is not wet
                or (dive["width"], dive["height_px"]) != size
                or type(dive["width"]) is not int or type(dive["height_px"]) is not int
                or view["ok"] is not True or view["pixels"] != pixels):
            raise ValueError("Unexpected underwater phase")
        for plane in PLANES:
            target = run / f"{phase}-{plane}.rgba16f"
            if target.name not in present:
                continue
            meta = _file(target)
            if (view[plane]["ok"] is not True or meta.st_size != pixels * PIXEL.size
                    or max(meta.st_mtime_ns, meta.st_ctime_ns) > finished):
                raise ValueError("Changed underwater capture")
            files[target] = meta
    if files and len(files) != len(PHASES) * len(PLANES):
        raise ValueError("Incomplete underwater capture")
    return files


def _captures(run):
    _directory(run)
    summary = run / "summary.json"
    report = json.loads(_read(summary))
    checks = report["checks"]
    if (report["reload"] is not True or report["return_code"] != 0 or not isinstance(checks, dict)
            or any(checks.get(k) is not True for k in ("isolated", "completed", "closed"))):
        raise ValueError("Not a finished diagnostic run")
    modes = [name for name in _CASES if checks.get(name) is True]
    if "underwater" in checks:
        return _underwater(run, report) if not modes and checks["underwater"] is True else {}
    if len(modes) != 1:
        return {}
    mode, = modes
    files = {}
    for name in _CASES[mode].split():
        folder = run / name
        _directory(folder)
        events = [json.loads(row) for row in _read(folder / "events.jsonl").splitlines()]
        count = 120 if mode == "temporal" and name.startswith("aa-") else 90
        if len(events) != count:
            raise ValueError("Incomplete frame sequence")
        size = events[0]["width"], events[0]["height"]
        if size not in ((1280, 720), (1920, 1080)) or any(
                row["event"] != "flicker_frame" or row["i"] != i or (row["width"], row["height"]) != size
                for i, row in enumerate(events)):
            raise ValueError("Unexpected frame sequence")
        sizes = {"flicker.rgba": count*4}
        if mode == "shadow_trace":
            sizes.update({"mask.r8": count, "depth.f32": 4})
        for filename, stride in sizes.items():
            target = folder / filename
            if not target.exists() and not target.is_symlink():
                continue
            meta = _file(target)
            if meta.st_size != size[0]*size[1]*stride or meta.st_mtime_ns > summary.stat().st_mtime_ns:
                raise ValueError("Changed capture")
            files[target] = meta
    return files


def _remove(build, inventory):
    """Delete only the entries inspected above, without following a swapped parent link."""
    flags = os.O_DIRECTORY | os.O_NOFOLLOW
    for path in sorted(inventory, key=lambda p: len(p.parts), reverse=True):
        fd = os.open(build, flags)
        try:
            for part in path.parent.relative_to(build).parts:
                child = os.open(part, flags, dir_fd=fd)
                os.close(fd)
                fd = child
            before = inventory[path]
            now = os.stat(path.name, dir_fd=fd, follow_symlinks=False)
            if not os.path.samestat(before, now):
                raise RuntimeError("Cache entry replaced during cleanup")
            if stat.S_ISDIR(now.st_mode):
                os.rmdir(path.name, dir_fd=fd)
            elif now.st_nlink == 1 and now.st_size == before.st_size and now.st_mtime_ns == before.st_mtime_ns:
                os.unlink(path.name, dir_fd=fd)
            else:
                raise RuntimeError("Cache file changed during cleanup")
        finally:
            os.close(fd)


def clean(root: Path, *, apply=False, captures=False):
    """The CLI holds the shared build lock and checks for active players before applying."""
    if type(apply) is not bool or type(captures) is not bool:
        raise ValueError("Expected explicit boolean cleanup options")
    _directory(root)
    if any(not (root / marker).is_file() or (root / marker).is_symlink() for marker in ("assemble.py", "build.sh")):
        raise ValueError("Expected the converter checkout")
    build = root.resolve() / ".build"
    groups = {name: dict(items=0, files=0, logical_bytes=0) for name in ("diagnostics", "candidates", "captures")}
    skipped = Counter()
    plan = {}
    if build.exists() or build.is_symlink():
        _directory(build)
        held = _references(build)
        targets = [(p, "diagnostics" if m[1] == "diag-previous" else "candidates")
                   for p in build.iterdir() if (m := _BUILD.fullmatch(p.name))]
        logs = build / "logs"
        if captures and (logs.exists() or logs.is_symlink()):
            _directory(logs)
            targets.extend((p, "captures") for p in logs.iterdir() if _RUN.fullmatch(p.name))
        for path, group in targets:
            if path.lstat().st_ino in held:
                skipped["referenced"] += 1
                continue
            try:
                entries = _captures(path) if group == "captures" else _obsolete(path, group == "diagnostics")
            except (OSError, ValueError, KeyError, TypeError, plistlib.InvalidFileException):
                skipped["unverified"] += 1
                continue
            if entries:
                files = [s for s in entries.values() if stat.S_ISREG(s.st_mode)]
                groups[group]["items"] += 1
                groups[group]["files"] += len(files)
                groups[group]["logical_bytes"] += sum(s.st_size for s in files)
                plan.update(entries)
    if apply:
        _remove(build, plan)
    return dict(apply=apply, captures=captures, groups=groups, skipped=dict(skipped),
                files=sum(g["files"] for g in groups.values()),
                logical_bytes=sum(g["logical_bytes"] for g in groups.values()),
                caveats=["Logical size can exceed reclaimed space on APFS clones and sparse files.",
                         "Rollback and referenced builds are retained. Captures require explicit opt-in."])
