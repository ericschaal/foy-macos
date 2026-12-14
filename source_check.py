"""Verify the supported local Windows build before loading any of its code or assets."""
import hashlib
import json
from pathlib import Path
import re
import stat

from paths import DATA_NAME, ROOT, STEAM_BUILD, STEAM_ID, WINDOWS_EXE, get_game


LOCK = ROOT / "checksums" / f"windows-{STEAM_BUILD}.json"


def inventory(lock=LOCK):
    payload = json.loads(lock.read_bytes())
    files = payload["files"]
    if payload["steam_build"] != STEAM_BUILD or WINDOWS_EXE not in files or DATA_NAME + "/globalgamemanagers" not in files:
        raise ValueError("Invalid Windows build inventory")
    for name, (size, digest) in files.items():
        path = Path(name)
        if (path.as_posix() != name or path.parts[0] not in (DATA_NAME, WINDOWS_EXE)
                or ".." in path.parts or type(size) is not int or size <= 0
                or not re.fullmatch("[0-9a-f]{64}", digest)):
            raise ValueError("Invalid Windows input record")
    return files


def verify(source=None, *, full=True, lock=LOCK):
    """Only accept the known files in the Data tree. Steam metadata is optional."""
    root = get_game(source)
    entries = inventory(lock)
    data = root / DATA_NAME
    if not (root.is_dir() and data.is_dir() and (root / WINDOWS_EXE).is_file()):
        raise ValueError(f"Select the Windows installation containing {WINDOWS_EXE} and {DATA_NAME}")
    if data.is_symlink() or (root / WINDOWS_EXE).is_symlink():
        raise ValueError("The game executable and Data directory must be local files")
    meta = root / "steamapps" / f"appmanifest_{STEAM_ID}.acf"
    if meta.exists() or meta.is_symlink():
        if meta.resolve() != meta or not meta.is_file() or meta.stat().st_size > 1_048_576:
            raise ValueError("Invalid Steam manifest")
        flags = re.findall(rb'"(appid|buildid)"\s+"([0-9]+)"', meta.read_bytes())
        if sorted(flags) != [(b"appid", STEAM_ID.encode()), (b"buildid", STEAM_BUILD.encode())]:
            raise ValueError(f"Expected Steam build {STEAM_BUILD}. Original files were left untouched.")
    for path in data.rglob("*"):
        if path.is_symlink():
            raise ValueError("Linked files inside the source Data directory are unsupported")
        if not path.is_dir() and path.name != ".DS_Store" and path.relative_to(root).as_posix() not in entries:
            raise ValueError("The Windows Data folder has unrecognized files. Use an unmodified installation.")
    total = 0
    for name, (expected_size, expected_hash) in entries.items():
        src = root / name
        try:
            info = src.lstat()
        except FileNotFoundError as ex:
            raise ValueError(f"Missing file in Windows build {STEAM_BUILD}: {name}") from ex
        if not stat.S_ISREG(info.st_mode) or info.st_size != expected_size:
            raise ValueError(f"Unexpected file or size in Windows build {STEAM_BUILD}: {name}")
        if full:
            with src.open("rb") as stream:
                if hashlib.file_digest(stream, "sha256").hexdigest() != expected_hash:
                    raise ValueError(f"Checksum mismatch for Windows build {STEAM_BUILD}: {name}")
        total += expected_size
    return dict(steam_build=STEAM_BUILD, files=len(entries), bytes=total, hashes=full,
                inventory_sha256=hashlib.sha256(lock.read_bytes()).hexdigest())
