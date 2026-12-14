"""Reproducible local Python toolchain and preflight checks."""
from importlib.metadata import PackageNotFoundError, version
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys

from paths import ROOT


BUILD = ROOT / ".build"
VENV = BUILD / "venv"
PYTHON = VENV / "bin/python"
TOOLS = ("clang", "clang++", "cmake", "codesign", "curl", "dotnet", "git", "lipo", "make",
         "nm", "objdump", "otool", "patch", "pkgutil", "sips", "xcrun")
LOCK = ROOT / "checksums/python-macos-arm64.txt"
BUILD_LOCK = ROOT / "checksums/python-build.txt"


def pins(file=LOCK):
    rows = (line.split()[0].split("==") for line in file.read_text().splitlines()
            if line.strip() and not line.startswith("#"))
    return dict(rows)


def check_packages():
    missing = []
    for package, target in pins().items():
        try:
            if version(package) == target:
                continue
        except PackageNotFoundError:
            pass
        missing.append(f"{package}=={target}")
    return missing


def python_host():
    if BUILD.is_symlink() or VENV.is_symlink():
        raise ValueError("Unexpected linked converter environment")
    python = shutil.which(os.environ.get("PYTHON") or "python3.13")
    if not os.environ.get("PYTHON") and PYTHON.is_file():
        python = str(PYTHON)
    if python and not subprocess.run([python, "-B", "-c",
            "import platform,sys;sys.exit(not(platform.machine()=='arm64' and sys.version_info[:2]==(3,13)))"],
            capture_output=True).returncode:
        return str(Path(python).absolute())
    return None


def preflight():
    missing = [name for name in TOOLS if not shutil.which(name)]
    native = platform.system() == "Darwin" and platform.machine() == "arm64"
    sdk = None
    if "xcrun" not in missing:
        probe = subprocess.run(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True, capture_output=True)
        if not probe.returncode and probe.stdout.strip() and Path(probe.stdout.strip()).is_dir():
            sdk = probe.stdout.strip()
    python = python_host()
    dotnet = False
    if "dotnet" not in missing:
        result = subprocess.run(["dotnet", "--list-sdks"], capture_output=True, text=True)
        dotnet = result.returncode == 0 and bool(result.stdout.strip())
    return dict(ready=bool(native and sdk and not missing and python and dotnet), native_arm64=native,
                macos_sdk=sdk, python_313=python, dotnet_sdk=dotnet, missing_tools=missing,
                free_bytes=shutil.disk_usage(ROOT).free)


def _pip(python, *args):
    subprocess.run([python, "-B", "-m", "pip", "--isolated", "--disable-pip-version-check",
                    "--no-cache-dir", *args], cwd=ROOT, stdout=sys.stderr, check=True)


def prepare(*, offline=False):
    """Provision only the converter's virtualenv. Caller holds the workspace lock."""
    host = preflight()
    if not host["ready"]:
        raise RuntimeError(f"Conversion prerequisites missing. Run './foy doctor'. {host}")
    return prepare_python(offline=offline, interpreter=host["python_313"]), host["macos_sdk"]


def prepare_python(*, offline=False, interpreter=None):
    python = interpreter or python_host()
    if not python:
        raise RuntimeError("Install Apple silicon Python 3.13 or set PYTHON to its absolute path")
    python = Path(python)
    own = not os.environ.get("PYTHON")
    if own:
        if VENV.is_symlink():
            raise ValueError("Unexpected linked converter environment")
        if not PYTHON.is_file():
            subprocess.run([python, "-m", "venv", VENV], check=True)
        python = PYTHON
    def missing():
        return subprocess.check_output([python, "-B", "-c",
            "from converter.environment import check_packages; print(' '.join(check_packages()))"],
            cwd=ROOT, text=True).strip()
    absent = missing()
    if absent and not own:
        raise RuntimeError(f"Missing or mismatched packages in PYTHON: {absent}. Unset PYTHON to use the local venv.")
    if absent:
        cache = BUILD / "wheels"
        if cache.is_symlink():
            raise ValueError("Unexpected linked dependency cache")
        cache.mkdir(exist_ok=True)
        for lock in (BUILD_LOCK, LOCK):
            options = ["--no-build-isolation", "--require-hashes", "--no-deps", "-r", str(lock)]
            if not offline:
                _pip(python, "download", "--dest", str(cache), *options)
            _pip(python, "install", "--no-index", "--find-links", str(cache), *options)
        _pip(python, "check")
        if missing():
            raise RuntimeError("The installed Python packages differ from the lock file")
    return str(python)
