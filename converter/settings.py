"""Shared configuration for the CLI, optional launcher and camera policy."""
from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path
import re
import stat
import tempfile

from .files import move_exclusive


FILE = "foy-fixes.json"
DEFAULTS = {"version": 1, "aa": "game", "resolution": "game", "window": "game"}
AA = ("game", "taa", "fxaa", "smaa", "off")
WINDOW = ("game", "windowed", "fullscreen")


@contextmanager
def locked(directory):
    """The launcher and converter coordinate using an advisory directory lock."""
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as ex:
            raise RuntimeError(f"Another converter or launcher is using {directory}") from ex
        yield
    finally:
        os.close(fd)


def resolution(value):
    if value == "game":
        return value
    if type(value) is str and re.fullmatch(r"[1-9][0-9]{2,4}x[1-9][0-9]{2,4}", value):
        w, h = map(int, value.split("x"))
        if 640 <= w <= 16384 and 360 <= h <= 16384:
            return value
    raise ValueError("Expected game or WIDTHxHEIGHT from 640x360 through 16384x16384")


def validate(value):
    if (type(value) is not dict or value.keys() != DEFAULTS.keys()
            or type(value["version"]) is not int or value["version"] != 1
            or value["aa"] not in AA or value["window"] not in WINDOW):
        raise ValueError(f"Invalid or unsupported {FILE}. Preserve it before replacing it.")
    resolution(value["resolution"])
    return value


def _unique(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError(f"Duplicate key in {FILE}")
    return result


def _read(directory):
    file = directory / FILE
    try:
        fd = os.open(file, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > 4096:
            raise ValueError(f"Expected an ordinary, unlinked {FILE} of at most 4 KiB")
        return stream.read()


def read(directory):
    raw = _read(directory)
    if raw is None:
        return DEFAULTS.copy()
    return validate(json.loads(raw.decode("utf-8"), object_pairs_hook=_unique))


def write(directory, value):
    """Call under locked(directory) when modifying an existing installation."""
    value = validate(value)
    before = _read(directory)
    if before is not None and validate(json.loads(before, object_pairs_hook=_unique)) == value:
        return
    content = (json.dumps(value, indent=2, sort_keys=True) + "\n").encode()
    name = directory / FILE
    with tempfile.NamedTemporaryFile(dir=directory, prefix=".foy-settings-", delete=False) as tmp:
        path = Path(tmp.name)
        try:
            tmp.write(content)
            tmp.flush()
            os.fsync(tmp.fileno())
            if _read(directory) != before:
                raise RuntimeError("The launcher settings changed while being saved")
            if before is None:
                move_exclusive(path, name)
            else:
                os.replace(path, name)
        finally:
            path.unlink(missing_ok=True)
    if read(directory) != value:
        raise ValueError("Failed to verify saved launcher settings")


def update(old, *, aa=None, window=None, resolution=None, reset=False):
    changes = {k: v for k, v in (("aa", aa), ("window", window), ("resolution", resolution)) if v is not None}
    if reset and changes:
        raise ValueError("Choose --reset or individual settings")
    return validate(DEFAULTS.copy() if reset else {**old, **changes})


def launch_args(value):
    validate(value)
    args = []
    if value["resolution"] != "game":
        w, h = value["resolution"].split("x")
        args.extend(("-screen-width", w, "-screen-height", h))
    if value["window"] != "game":
        args.extend(("-screen-fullscreen", "1" if value["window"] == "fullscreen" else "0"))
    return args
