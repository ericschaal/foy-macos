"""Resolve a recorded Mono module ID and MethodDef row from verified local bytes."""
from bisect import bisect_right
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys

from paths import APP_NAME, DATA_NAME, ROOT, get_game
from source_check import inventory


GUID = re.compile(r"(?![0-]+$)[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}")
NAME = re.compile(r"[a-zA-Z0-9_.$+<>`|=,\[\]()-]{1,160}")


def _candidates():
    managed = Path(DATA_NAME) / "Managed"
    installed = ROOT / "out" / APP_NAME / "Contents/Resources/Data/Managed"
    source = get_game() / managed
    for relative, (size, digest) in inventory().items():
        path = Path(relative)
        if path.parent == managed and path.suffix == ".dll":
            yield (source, installed), path.name, size, digest

    # Unity's Mac class libraries have different MVIDs from the Windows
    # versions. The converter already pins them independently.
    lock = ROOT / "checksums/unity-runtime.json"
    if not lock.is_file():
        return
    for relative, digest in json.loads(lock.read_bytes())["files"].items():
        path = Path(relative)
        if (path.is_absolute() or ".." in path.parts or path.suffix != ".dll"
                or not (relative.startswith("monolibs/unityjit-macos/")
                        or relative.startswith("module/TargetSupport.pkg.tmp/Payload/Variations/mono/Managed/"))):
            continue
        yield (ROOT / ".build/runtime" / path.parent, installed), path.name, None, digest


def _verified_images():
    # All filenames come from the release inventory. Never load a path from
    # the sample or execute managed code, even when using the installed copy.
    seen = set()
    for roots, name, size, digest in _candidates():
        if digest in seen:
            continue
        for root in roots:
            try:
                if not root.is_dir() or root.resolve() != root:
                    continue
                fd = os.open(root / name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
                with os.fdopen(fd, "rb") as stream:
                    info = os.fstat(fd)
                    if (not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= 64 * 1024 * 1024
                            or size is not None and info.st_size != size):
                        continue
                    data = stream.read(info.st_size + 1)
            except OSError:
                continue
            if len(data) == info.st_size and hashlib.sha256(data).hexdigest() == digest:
                seen.add(digest)
                yield data
                break


def _tables(data):
    try:
        import dnfile
    except ImportError:
        # The CLI can run under the system interpreter. Use its existing
        # converter packages without provisioning the environment or reading .pth.
        packages = ROOT / ".build/venv/lib/python3.13/site-packages"
        if not packages.is_dir() or packages.resolve() != packages:
            raise
        sys.path.insert(0, str(packages))
        try:
            import dnfile
        finally:
            sys.path.remove(str(packages))
    image = dnfile.dnPE(data=data, clr_lazy_load=True, fast_load=True)
    image.parse_data_directories(directories=[14])  # CLR metadata only.
    return image.net.mdtables


def resolve(requested):
    """Omit unknown, ambiguous and unsupported frames from the returned label map."""
    wanted = defaultdict(set)
    for key in requested:
        if not isinstance(key, tuple) or len(key) != 2:
            continue
        guid, row = key
        if type(guid) is str and GUID.fullmatch(guid) and type(row) is int and 0 < row <= 0xffffff:
            wanted[guid].add(row)
    if not wanted:
        return {}
    matches = {}
    try:
        for data in _verified_images():
            tables = _tables(data)
            if len(tables.Module) == 1:
                mvid = str(tables.Module[0].Mvid).lower()
                if mvid in wanted:
                    matches[mvid] = None if mvid in matches else tables
    except (OSError, ImportError, ValueError, KeyError, TypeError, AttributeError):
        return {}

    result = {}
    for mvid, tables in matches.items():
        # A MethodPtr table (0x05) would make MethodList indirect.
        if (not tables or not tables.MethodDef or not tables.TypeDef or
                not tables.Assembly or len(tables.Assembly) != 1 or 5 in tables.tables):
            continue
        for row in wanted[mvid]:
            if row > len(tables.MethodDef):
                continue
            # Each TypeDef starts a contiguous run of one-based MethodDef
            # rows. Empty classes share their start with the following type.
            i = bisect_right(tables.TypeDef, row, key=lambda t: t.struct.MethodList_Index)
            if not i:
                continue
            parts = (str(tables.Assembly[0].Name), str(tables.TypeDef[i - 1].TypeName),
                     str(tables.MethodDef[row - 1].Name))
            if all(NAME.fullmatch(s) and "0x" not in s.lower() for s in parts):
                result[mvid, row] = f"{parts[0]}!{parts[1]}.{parts[2]}"
    return result
