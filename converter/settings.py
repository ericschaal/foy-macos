"""Shared configuration for the CLI, optional launcher and rendering policy."""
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
DEFAULTS = {"version": 1, "aa": "game"}
SHARED_TAA = "taa-shared"
AA = ("game", "taa", SHARED_TAA, "fxaa", "smaa", "off")
FLAGS = ("prewarm", "hang_reports")
PREPARE_ARGS = ("-foy-prepare-shaders", "-max-async-pso-job-count", "1")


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


def validate(value):
    if (type(value) is not dict or value.keys() - set(FLAGS) != DEFAULTS.keys()
            or type(value["version"]) is not int or value["version"] != 1
            or any(type(value.get(k, False)) is not bool for k in FLAGS)
            or value["aa"] not in AA):
        raise ValueError(f"Invalid or unsupported {FILE}. Preserve it before replacing it.")
    # Keep the original representation when optional flags are off.
    return {k: v for k, v in value.items() if k not in FLAGS or v}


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


def _decode(raw, legacy):
    value = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique)
    if legacy and type(value) is dict and value.keys() == {"version", "aa", "window", "resolution"}:
        # The first launcher also supplied screen arguments. Only the AA choice
        # migrates to a new app. Rollback retains the original file byte for byte.
        size = value["resolution"]
        if (value["window"] in ("game", "windowed", "fullscreen") and isinstance(size, str)
                and (size == "game" or re.fullmatch(r"[1-9][0-9]{2,4}x[1-9][0-9]{2,4}", size))):
            value = {"version": value["version"], "aa": value["aa"]}
    return validate(value)


def read(directory, *, legacy=False):
    raw = _read(directory)
    if raw is None:
        return DEFAULTS.copy()
    return _decode(raw, legacy)


def write(directory, value, *, legacy=False):
    """Call under locked(directory) when modifying an existing installation."""
    value = validate(value)
    if legacy and any(value.get(k) for k in FLAGS):
        raise ValueError("This launcher predates these settings. Run 'foy convert' to update it first.")
    before = _read(directory)
    if before is not None and _decode(before, legacy) == value:
        return
    # A rolled-back launcher needs both keys even when it follows the game.
    stored = dict(value, window="game", resolution="game") if legacy else value
    content = (json.dumps(stored, indent=2, sort_keys=True) + "\n").encode()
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
    if read(directory, legacy=legacy) != value:
        raise ValueError("Failed to verify saved launcher settings")


def update(old, *, aa=None, prewarm=None, hang_reports=None, reset=False):
    if reset:
        if aa is not None or prewarm is not None or hang_reports is not None:
            raise ValueError("Use --reset on its own")
        return DEFAULTS.copy()
    result = old.copy()
    if aa is not None:
        result["aa"] = aa
    if prewarm is not None:
        result["prewarm"] = prewarm
    if hang_reports is not None:
        result["hang_reports"] = hang_reports
    return validate(result)
