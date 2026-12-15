"""Keep generated graphics writes inside the converter's own directories."""
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import stat
import subprocess
import tempfile


BUILD = Path(__file__).resolve().parents[1] / ".build/graphics"


def asset_name(name):
    """Only loose shader assets and Unity's extra resources are indexed."""
    if name != "Resources/unity_builtin_extra" and not (
            Path(name).name == name and Path(name).suffix == ".assets"
            and not name.startswith(".") and "\\" not in name and "\0" not in name):
        raise ValueError(f"Unexpected shader asset path: {name}")
    return name


def _check(path, directory=False):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return False
    valid = stat.S_ISDIR(info.st_mode) if directory else stat.S_ISREG(info.st_mode) and info.st_nlink == 1
    if not valid:
        raise ValueError(f"Linked or unexpected graphics cache entry: {path}")
    return True


def matches(path, data, digest):
    """Compare a freshly generated payload with an unlinked local cache file."""
    if not _check(path):
        return False
    with path.open("rb") as stream:
        if os.fstat(stream.fileno()).st_size != len(data):
            return False
        # Compare small programs directly. Stream large asset files to avoid
        # allocating another copy of a potentially hundreds-of-MiB payload.
        if len(data) <= 1024 * 1024:
            return stream.read(len(data) + 1) == data
        return hashlib.file_digest(stream, "sha256").hexdigest() == digest


def check_cache(build, trees=()):
    """Check before invoking a writer, including tools that maintain their own caches."""
    _check(build.parent, directory=True)
    _check(build, directory=True)
    for name in ("index.json", "staging.json", "symbols.json", "coverage.json", "validation.ndjson",
                 "link-requests.json", "link-report.ndjson", "check-links"):
        _check(build / name)
    pending = [build / name for name in trees if _check(build / name, directory=True)]
    while pending:
        with os.scandir(pending.pop()) as entries:
            for entry in entries:
                if entry.is_dir(follow_symlinks=False):
                    pending.append(Path(entry.path))
                else:
                    _check(Path(entry.path))


@contextmanager
def temporary_output(path):
    """Use a fresh name on the destination volume, including for APFS clone copies."""
    if path.parent.resolve() != path.parent.absolute():
        raise ValueError(f"Linked graphics output directory: {path.parent}")
    _check(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent, prefix=".foy-graphics-") as directory:
        temp = Path(directory) / path.name
        yield temp
        _check(temp)
        _check(path)
        os.replace(temp, path)


def run_report(exe, cwd, path):
    # Keep compiler error rows for inspection, even if the command fails.
    with temporary_output(path) as temp:
        with temp.open("xb") as stream:
            result = subprocess.run([exe], cwd=cwd, stdout=stream)
    result.check_returncode()


if __name__ == "__main__":
    check_cache(BUILD, ("native", "bin", "cache", "msl", "staged", "overlay"))
    # The venv's own interpreter symlinks are intentional.
    for folder in (BUILD / "venv", BUILD / "venv/bin"):
        _check(folder, directory=True)
