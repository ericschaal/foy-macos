"""Publish verified builds on one volume and preserve a recoverable predecessor."""
import json
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
import tempfile
import time

from paths import APP_NAME, NAME, STEAM_ID
from . import settings
from .files import move_exclusive


LAUNCHER = "FOY Launcher.app"
MANIFEST = "manifest.json"
ID_FILE = "steam_appid.txt"
RECEIPT = "foy-checks.json"
JOURNAL = ".foy-transaction.json"
REQUIRED = (APP_NAME, MANIFEST, ID_FILE)
MEMBERS = (APP_NAME, LAUNCHER, MANIFEST, ID_FILE, RECEIPT, settings.FILE)
STAGE = ".foy-stage-"
BACKUP = ".foy-backup-"
IDENTIFIER = "local.foy.prototype"  # Keep the existing macOS preferences and save root.


def ensure_idle(*names):
    for name in names or ("FountainOfYouth", "FOYLauncher", "IslandView"):
        status = subprocess.run(["/usr/bin/pgrep", "-x", name], stdout=subprocess.DEVNULL).returncode
        if status != 1:
            raise RuntimeError(f"Close {name} first" if status == 0 else f"Cannot verify that {name} is closed")


def _regular(path, limit):
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > limit:
        raise ValueError(f"Unexpected output file: {path.name}")
    return path.read_bytes()


def _bundle(path, identifier, executable):
    if path.is_symlink() or not path.is_dir():
        raise ValueError(f"Invalid application: {path.name}")
    contents = path / "Contents"
    if contents.is_symlink() or (contents / "MacOS").is_symlink():
        raise ValueError("Unexpected link in bundle")
    plist = plistlib.loads(_regular(contents / "Info.plist", 1024 * 1024))
    binary = contents / "MacOS" / executable
    if (plist.get("CFBundleIdentifier") != identifier or plist.get("CFBundleExecutable") != executable
            or not binary.is_file() or binary.is_symlink() or not os.access(binary, os.X_OK)):
        raise ValueError(f"Unrecognized local application: {path.name}")


def legacy_settings(report):
    """Only the first launcher release accepted startup display preferences."""
    return (report or {}).get("fixes") == {"version": 1, "aa": True}


def installed(directory, *, allow_empty=False, signed=False):
    """Only take ownership of files identified as products of this converter."""
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError("Expected an output directory")
    if os.path.lexists(directory / JOURNAL):
        raise ValueError("Unfinished installation. Use 'foy recover' on this output directory.")
    names = {name for name in MEMBERS if os.path.lexists(directory / name)}
    if not names and allow_empty:
        return None
    if APP_NAME in names and (ID_FILE not in names or _regular(directory / ID_FILE, 64).strip() != STEAM_ID.encode()):
        raise ValueError(f"Restore {ID_FILE} from the original conversion folder beside the game")
    if not set(REQUIRED) <= names:
        raise ValueError(f"Expected a complete local conversion under {directory}")
    _bundle(directory / APP_NAME, IDENTIFIER, "FountainOfYouth")
    report = json.loads(_regular(directory / MANIFEST, 2 * 1024 * 1024))
    if (not isinstance(report, dict) or report.get("game") != NAME or report.get("diagnostic") is not False
            or report.get("bundle_identifier") != IDENTIFIER or report.get("arch") != "arm64"):
        raise ValueError(f"Refusing to replace an unrelated game in {directory}")
    if LAUNCHER in names:
        _bundle(directory / LAUNCHER, "local.foy.launcher", "FOYLauncher")
    if RECEIPT in names:
        receipt = json.loads(_regular(directory / RECEIPT, 2 * 1024 * 1024))
        if not isinstance(receipt, dict) or receipt.get("format") != 1:
            raise ValueError("Unrecognized verification report")
    if settings.FILE in names:
        settings.read(directory, legacy=legacy_settings(report))
    if signed:
        for name in (APP_NAME, LAUNCHER):
            if name in names:
                subprocess.run(["codesign", "--verify", "--deep", "--strict", directory / name], check=True)
    return report


def _stamp(path):
    info = path.lstat()
    if not (stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode)):
        raise ValueError(f"Unexpected file type: {path.name}")
    return [info.st_dev, info.st_ino]


def _inventory(folder):
    return {key: _stamp(folder / key) for key in MEMBERS if os.path.lexists(folder / key)}


def _private_folder(root, name):
    if not isinstance(name, str) or not re.fullmatch(r"\.foy-(?:stage|backup)-[a-z0-9_\-]+", name):
        raise ValueError("Invalid transaction directory")
    folder = root / name
    if folder.is_symlink() or not folder.is_dir() or folder.stat().st_dev != root.stat().st_dev:
        raise ValueError("Missing or linked transaction directory")
    return folder


def _move(source, target, expected):
    if _stamp(source) != expected or os.path.lexists(target):
        raise ValueError(f"Output changed during installation: {target.name}")
    move_exclusive(source, target)


def _remove_empty(folder):
    """A Finder metadata file must never turn a completed install into a failure."""
    try:
        folder.rmdir()
    except OSError:
        # Leave any extra files alone. The transaction has already committed.
        pass


def _journal(path, record):
    # The recovery command should see a complete record or no record, even on
    # failure while the JSON is being written.
    with tempfile.NamedTemporaryFile("w", dir=path.parent, prefix=".foy-record-", delete=False) as stream:
        temporary = Path(stream.name)
        try:
            json.dump(record, stream)
            stream.flush()
            os.fsync(stream.fileno())
            move_exclusive(temporary, path)
        finally:
            temporary.unlink(missing_ok=True)


def recover(root):
    """Undo an interrupted commit under the output lock. Only move recorded inodes."""
    path = root / JOURNAL
    info = json.loads(_regular(path, 16384))
    source = _private_folder(root, info["source"])
    backup = _private_folder(root, info["backup"])
    old, new = info["old"], info["new"]
    if (info["version"] != 1 or source == backup or not backup.name.startswith(BACKUP)
            or not isinstance(old, dict) or not isinstance(new, dict)
            or not (old.keys() | new.keys()) <= set(MEMBERS) or not set(REQUIRED) <= new.keys()
            or (old and not set(REQUIRED) <= old.keys())
            or any(not isinstance(stamp, list) or len(stamp) != 2 or any(type(i) is not int for i in stamp)
                   for stamp in (*old.values(), *new.values()))):
        raise ValueError("Invalid transaction record")
    for name in MEMBERS:
        if name in new and not os.path.lexists(source / name):
            _move(root / name, source / name, new[name])
    for name in reversed(MEMBERS):
        if name in old and os.path.lexists(backup / name):
            _move(backup / name, root / name, old[name])
    if _inventory(root) != old or _inventory(source) != new:
        raise ValueError("Recovery incomplete. The transaction files have been retained.")
    path.unlink()
    _remove_empty(backup)
    return source


def promote(root, source):
    """Under both locks, replace only the managed files. Install the executable last."""
    if source.parent != root or _private_folder(root, source.name) != source:
        raise ValueError("Expected a candidate staged under the output directory")
    installed(source)
    installed(root, allow_empty=True)
    old, new = _inventory(root), _inventory(source)
    if {p.name for p in source.iterdir() if p.name != ".DS_Store"} != new.keys():
        raise ValueError("Unexpected files in the release candidate")
    ensure_idle()
    backup = Path(tempfile.mkdtemp(prefix=BACKUP + str(time.time_ns()) + "-", dir=root))
    record = dict(version=1, source=source.name, backup=backup.name, old=old, new=new)
    journal = root / JOURNAL
    try:
        _journal(journal, record)
    except BaseException:
        if not os.path.lexists(journal):
            _remove_empty(backup)
        raise
    try:
        for name in old:
            _move(root / name, backup / name, old[name])
        for name in reversed(MEMBERS):
            if name in new:
                _move(source / name, root / name, new[name])
        if _inventory(root) != new:
            raise RuntimeError("The installed files differ from the staged candidate")
        journal.unlink()
    except BaseException:
        if os.path.lexists(journal):
            recover(root)
        raise
    _remove_empty(source)
    if not old:
        _remove_empty(backup)
        return None
    return backup


def rollback(root):
    """Restore the most recent prior app and its own launcher and preferences."""
    candidates = sorted((p for p in root.glob(BACKUP + "*")
                         if p.is_symlink() or not p.is_dir() or any(q.name != ".DS_Store" for q in p.iterdir())),
                        reverse=True)
    if not candidates:
        raise ValueError("No previous conversion is available for this directory")
    previous = _private_folder(root, candidates[0].name)
    installed(previous, signed=True)
    return promote(root, previous)
