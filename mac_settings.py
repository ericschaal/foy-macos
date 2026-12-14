#!/usr/bin/env python3
"""Read or change anti-aliasing for the local Mac player while it is closed."""
import argparse
from contextlib import contextmanager
import json
import math
import os
from pathlib import Path
import plistlib
import secrets
import stat
import subprocess


GAME = "Survival Fountain of Youth"
COMPANY = "Odinsoft"
IDENTIFIER = "local.foy.prototype"
EXE = "FountainOfYouth"
PREFS = "GraphicsSettings.json"
BACKUP = ".foy-previous-aa.json"
KEY = "Antialiasing"
MODES = {"off": 0, "fxaa": 1, "smaa": 2, "taa": 3}
MAX_CONFIG = 64 * 1024
MAX_BACKUP = 4096


@contextmanager
def _directory(path, create=False):
    """Keep the directory pinned and refuse links at every path component."""
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    path = path.absolute()
    fd = os.open(path.anchor, flags)
    try:
        for part in path.parts[1:]:
            if part == "..":
                raise ValueError("Unexpected parent directory")
            try:
                child = os.open(part, flags, dir_fd=fd)
            except FileNotFoundError:
                if not create:
                    raise
                os.mkdir(part, 0o700, dir_fd=fd)
                child = os.open(part, flags, dir_fd=fd)
            os.close(fd)
            fd = child
        yield fd
    finally:
        os.close(fd)


def _read(directory, name, private=False):
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
    except FileNotFoundError:
        return None
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise ValueError(f"Expected a regular file without links for {name}")
        if private and (info.st_uid != os.geteuid() or info.st_mode & 0o077):
            raise ValueError("The AA backup must be private to this user")
        limit = {PREFS: MAX_CONFIG, PREFS + ".tmp": MAX_CONFIG, BACKUP: MAX_BACKUP}.get(name, 2 * 1024 * 1024)
        raw = stream.read(limit + 1)
        if len(raw) > limit:
            raise ValueError(f"Unexpectedly large {name}")
        return raw


def _bundle(repo):
    out = repo / "out"
    contents = out / (GAME + ".app") / "Contents"
    with _directory(out) as directory:
        manifest = json.loads(_read(directory, "manifest.json") or b"null")
    with _directory(contents) as directory:
        info = plistlib.loads(_read(directory, "Info.plist") or b"")
    with _directory(contents / "Resources/Data") as directory:
        identity = (_read(directory, "app.info") or b"").decode("utf-8-sig").splitlines()
    with _directory(contents / "MacOS") as directory:
        executable = os.stat(EXE, dir_fd=directory, follow_symlinks=False)
    if (not isinstance(info, dict) or not isinstance(manifest, dict)
            or info.get("CFBundleIdentifier") != IDENTIFIER or info.get("CFBundleExecutable") != EXE
            or info.get("CFBundleName") != GAME or identity != [COMPANY, GAME]
            or manifest.get("bundle_identifier") != IDENTIFIER or manifest.get("game") != GAME
            or manifest.get("diagnostic") is not False or manifest.get("arch") != "arm64"
            or not stat.S_ISREG(executable.st_mode) or not executable.st_mode & 0o111):
        raise ValueError("Expected the matching playable Mac bundle and manifest under out/")


def _profile(home):
    # This player first tries an existing company/product directory, then
    # the bundle ID. Never create a legacy path that would hide the live one.
    support = home / "Library/Application Support"
    legacy = support / COMPANY / GAME
    current = support / IDENTIFIER
    try:
        with _directory(legacy):
            pass
    except FileNotFoundError:
        return current
    try:
        with _directory(current) as directory:
            if any(_read(directory, key) is not None for key in (PREFS, BACKUP, PREFS + ".tmp")):
                raise ValueError("Ambiguous Mac preferences in the legacy and bundle ID folders")
    except FileNotFoundError:
        pass
    return legacy


def _pgrep():
    return subprocess.run(["/usr/bin/pgrep", "-x", EXE], stdout=subprocess.DEVNULL).returncode


def _require_closed(pgrep):
    status = pgrep()
    if status == 0:
        raise ValueError("Quit the game before changing anti-aliasing")
    if status != 1:
        raise ValueError("Could not verify whether the game is running")


def _unique(pairs):
    result = {}
    seen = set()
    for key, value in pairs:
        folded = key.casefold()
        if folded in seen or (folded == KEY.casefold() and key != KEY):
            raise ValueError("Duplicate or ambiguous graphics setting")
        seen.add(folded)
        result[key] = value
    return result


def _finite(value):
    number = float(value)
    if not math.isfinite(number):
        raise ValueError("Invalid numeric setting")
    return number


def _parse(raw, backup=False):
    obj = json.loads(raw.decode("utf-8-sig"), object_pairs_hook=_unique,
                     parse_float=_finite, parse_constant=_finite)
    if not isinstance(obj, dict):
        raise ValueError("Expected a JSON settings object")
    if backup:
        if (set(obj) != {"version", "existed", KEY} or type(obj["version"]) is not int
                or obj["version"] != 1 or type(obj["existed"]) is not bool
                or not obj["existed"] and obj[KEY] is not None):
            raise ValueError("Invalid AA backup")
    if KEY in obj and not (backup and obj[KEY] is None):
        if type(obj[KEY]) is not int or obj[KEY] not in MODES.values():
            raise ValueError("Invalid Antialiasing setting")
    return obj


def _edit(raw, obj, value):
    """Use the JSON decoder to locate the top-level value. Preserve all unrelated bytes."""
    if raw is None:
        return json.dumps({KEY: value}).encode() + b"\n"
    text = raw.decode("utf-8")
    cursor = text.index("{") + 1
    if KEY not in obj:
        if value is None:
            return raw
        entry = f'"{KEY}": {value}' + ("," if obj else "")
        return (text[:cursor] + entry + text[cursor:]).encode()
    decoder = json.JSONDecoder()
    previous = None
    for _ in obj:
        while text[cursor].isspace():
            cursor += 1
        name, end = decoder.raw_decode(text, cursor)
        start = text.index(":", end) + 1
        while text[start].isspace():
            start += 1
        _, end = decoder.raw_decode(text, start)
        if name == KEY:
            if value is not None:
                return (text[:start] + str(value) + text[end:]).encode()
            if previous is not None:
                cursor = previous
            elif len(obj) > 1:
                end = text.index(",", end) + 1
            return (text[:cursor] + text[end:]).encode()
        previous = end
        cursor = text.index(",", end) + 1
    raise ValueError("Missing AA setting")


def _write(directory, name, data, original):
    """Publish a complete private file, refusing to clobber a changed preference."""
    temporary = ".foy-aa-" + secrets.token_hex(12)
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=directory)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        if original is None:
            os.link(temporary, name, src_dir_fd=directory, dst_dir_fd=directory, follow_symlinks=False)
        else:
            if _read(directory, name) != original:
                raise ValueError("Settings changed during the operation")
            os.replace(temporary, name, src_dir_fd=directory, dst_dir_fd=directory)
            temporary = None
    finally:
        if temporary is not None:
            os.unlink(temporary, dir_fd=directory)
    if _read(directory, name) != data:
        raise ValueError("Settings verification failed")


def _label(value):
    return next((name.upper() for name, mode in MODES.items() if mode == value), "preset default")


def configure(repo, home, *, aa=None, restore=False, pgrep=_pgrep):
    """Status is read only. The first override owns the backup until restore."""
    if aa is not None and (aa not in MODES or restore):
        raise ValueError("Choose one AA mode or restore")
    _bundle(repo)
    folder = _profile(home)
    change = aa is not None or restore
    if change:
        _require_closed(pgrep)
    try:
        with _directory(folder, create=aa is not None) as directory:
            if _read(directory, PREFS + ".tmp") is not None:
                raise ValueError("An unfinished game preferences write exists")
            raw = _read(directory, PREFS)
            saved = _read(directory, BACKUP, private=True)
            obj = _parse(raw) if raw is not None else {}
            backup = _parse(saved, backup=True) if saved is not None else None
            current = obj.get(KEY)
            if not change:
                previous = f"  Restore available for {_label(backup[KEY])}." if backup else ""
                return f"Saved AA is {_label(current)}.{previous}"
            if restore and not backup:
                raise ValueError("No previous AA setting to restore")
            if raw is None and backup:
                raise ValueError("The backed-up profile no longer has graphics settings")
            target = backup[KEY] if restore else MODES[aa]
            if current == target and not restore:
                return f"AA is already {_label(target)}."
            updated = _edit(raw, obj, target)
            _require_closed(pgrep)
            if (_read(directory, PREFS) != raw or _read(directory, BACKUP, private=True) != saved
                    or _read(directory, PREFS + ".tmp") is not None):
                raise ValueError("Settings changed during the operation")
            if not backup:
                record = {"version": 1, "existed": raw is not None, KEY: current}
                _write(directory, BACKUP, json.dumps(record).encode() + b"\n", None)
            if restore and not backup["existed"] and raw == _edit(None, {}, current):
                if _read(directory, PREFS) != raw:
                    raise ValueError("Settings changed during the operation")
                os.unlink(PREFS, dir_fd=directory)
            elif updated != raw:
                _write(directory, PREFS, updated, raw)
            if restore:
                os.unlink(BACKUP, dir_fd=directory)
            return f"AA {'restored' if restore else 'set'} to {_label(target)} for the next launch."
    except FileNotFoundError:
        if change:
            raise
        return "Saved AA is preset default."


def main():
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        "TAA is hidden in the game's graphics menu. Applying menu changes there can reset it. "
        "Restore returns to the AA choice before the first override, keeping other settings."))
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--status", action="store_true", help="show the saved choice (default)")
    actions.add_argument("--aa", choices=MODES, help="set anti-aliasing for the next launch")
    actions.add_argument("--restore", action="store_true", help="restore the previous AA setting")
    args = parser.parse_args()
    try:
        print(configure(Path(__file__).absolute().parent, Path.home(), aa=args.aa, restore=args.restore))
    except (OSError, ValueError, plistlib.InvalidFileException) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
