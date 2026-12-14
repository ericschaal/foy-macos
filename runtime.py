"""Provision the exact ARM64 Mono runtime locally without installing Unity.

Use --check for a read-only cache audit. To reproduce the tracked hashes,
run python runtime.py --write-checksums .build/runtime/review.json after
the initial download and compare that file with checksums/unity-runtime.json.
Regeneration reads both pinned archives into a clean temporary directory.
"""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import stat
import struct
import subprocess
import tempfile
import xml.etree.ElementTree as ET
import zlib

from paths import DATA_NAME, ROOT, get_game

RUNTIME = ROOT / ".build/runtime"
MANAGED = get_game() / DATA_NAME / "Managed"
CHECKSUMS = ROOT / "checksums/unity-runtime.json"
MODULE_ROOT = Path("module/TargetSupport.pkg.tmp/Payload")
PLAYER_ROOT = MODULE_ROOT / "Variations/macos_arm64_player_nondevelopment_mono/UnityPlayer.app/Contents"
PAYLOAD = RUNTIME / MODULE_ROOT
PLAYER = RUNTIME / PLAYER_ROOT
PATCHED = RUNTIME / "patched/UnityPlayer.dylib"
LIBS = RUNTIME / "monolibs"
ROSLYN = RUNTIME / "roslyn"
REFERENCE = RUNTIME / "unity-4.8-api/mscorlib.dll"
REFERENCE_SHA = "800371597a06660e3f20251785d44cdab5edc681b9aa4b09120ad4a7ab2f9478"
REFERENCE_MEMBER = Path("Unity/Unity.app/Contents/UnityReferenceAssemblies/unity-4.8-api/mscorlib.dll")
COMPILER_FILES = {
    "csc.dll": "278abd7cc65665656604a8696f3bc6b9ccd5fc24b84851006420e8646571c5f9",
    "csc.deps.json": "0c52966d0d522d9bc8d9b3e0a4c2d617ac9f4ae39eafab2617884ad6af3ab97a",
    "csc.runtimeconfig.json": "a59da5af541e89cc30f1fbfb92c5bced23c3730de81a14365b0eb6a7af4726b5",
    "Microsoft.CodeAnalysis.dll": "b95956665a36c289dc72bc096be900f35e9af74c0af689be12f9f9eb7c3ea93d",
    "Microsoft.CodeAnalysis.CSharp.dll": "9952efddd2dbc5499c40f1ce39bda357bf6c849e49929485e73f776e789fa223",
}
BASE = "https://download.unity3d.com/download_unity/b16b3b16c7a0/"
MODULE_URL = BASE + "MacEditorTargetInstaller/UnitySetup-Mac-Mono-Support-for-Editor-2022.3.7f1.pkg"
EDITOR_URL = BASE + "MacEditorInstallerArm64/Unity-2022.3.7f1.pkg"
# This URL and hash correspond to the output of Unity Application Patcher 1.3.3
# on the original 2022.3.7f1 nondevelopment arm64 player library.
PATCH_URL = ("https://security-patches.unity.com/bc0977e0-21a9-4f6e-9414-4f44b242110a/"
             "macplayers/c72217471719db74dc46ea69fee040489edf9345/UnityPlayerP.dylib")
PATCH_SHA = "666e719f1f1ec0389838ec611230f3f39bc534ed6a61d0d0f7880004955fdd0a"
MODULE_SHA = "0dbe184b7ac000148668e6e67b95a3567ca408243aaafb32fc50d3f6c7afb26e"
EDITOR_SHA = "6dc24c422f5213744bba0114fe7650cbae8bdf63da2925416dce0a1a56b36bd0"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fetch(path, url, expected):
    path.parent.mkdir(exist_ok=True, parents=True)
    target = path if path.exists() else path.with_suffix(".part")
    if path.is_symlink() or target.is_symlink():
        raise ValueError(f"Unexpected linked cache entry: {path.name}")
    if target != path:
        if os.environ.get("FOY_OFFLINE") == "1":
            raise ValueError(f"{path.name} is absent from the offline cache")
        subprocess.run(["curl", "--fail", "--location", "--retry", "3", "--continue-at", "-",
                        "--proto", "=https", "--output", target, url], check=True)
    if digest(target) != expected:
        raise ValueError(f"Unexpected SHA-256 for {target}. Check the Unity package before retrying.")
    if target != path:
        target.rename(path)


def check_compiler(directory=ROSLYN):
    for name, expected in COMPILER_FILES.items():
        path = directory / name
        if directory.is_symlink() or not path.is_file() or path.is_symlink() or digest(path) != expected:
            raise ValueError(f"Unexpected Unity compiler component {name}")


def extract_editor_components(pkg, directory=RUNTIME):
    """Read the editor's gzip-compressed cpio payload inside the signed XAR.

    Only copy regular class library and compiler files into the cache. No package
    scripts, installer plug-ins, symlinks or editor application are installed.
    """
    libraries = directory / "monolibs"
    roslyn = directory / "roslyn"
    reference_dll = directory / "unity-4.8-api/mscorlib.dll"
    with pkg.open("rb") as src, tempfile.TemporaryDirectory(dir=directory) as temp:
        magic, header_size, _, toc_size, _, _ = struct.unpack(">4sHHQQI", src.read(28))
        if magic != b"xar!":
            raise ValueError("Unexpected editor package")
        src.seek(header_size)
        toc = ET.fromstring(zlib.decompress(src.read(toc_size)))
        payload = next(f for f in toc.iter("file") if f.findtext("name") == "Payload")
        src.seek(header_size + toc_size + int(payload.findtext("data/offset")))
        dest = Path(temp) / "mono"
        compiler = Path(temp) / "roslyn"
        reference = Path(temp) / "reference"
        compiler.mkdir()
        with gzip.GzipFile(fileobj=src) as cpio:
            while True:
                header = cpio.read(76)
                if not header.startswith(b"070707"):
                    raise ValueError("Expected the Unity 2022.3 cpio layout")
                mode = int(header[18:24], 8)
                size = int(header[65:76], 8)
                name = cpio.read(int(header[59:65], 8)).rstrip(b"\0").decode()
                if name == "TRAILER!!!":
                    break
                relative = Path(name.partition("/lib/mono/")[2])
                tool = Path(name)
                if stat.S_ISREG(mode) and tool == REFERENCE_MEMBER:
                    with reference.open("xb") as target:
                        target.write(cpio.read(size))
                elif (stat.S_ISREG(mode) and tool.name in COMPILER_FILES and
                        tool.parent == Path("Unity/Unity.app/Contents/DotNetSdkRoslyn")):
                    with (compiler / tool.name).open("xb") as target:
                        target.write(cpio.read(size))
                elif (stat.S_ISREG(mode) and relative.parts and ".." not in relative.parts
                        and relative.parts[0] in ("unityjit-macos", "unityjit-win32")
                        and relative.suffix == ".dll"):
                    out = dest / relative
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_bytes(cpio.read(size))
                else:
                    cpio.seek(size, 1)
        for variant in ["unityjit-macos", "unityjit-win32"]:
            if not (dest / variant / "mscorlib.dll").is_file():
                raise ValueError(f"Missing {variant} libraries")
        check_compiler(compiler)
        if not reference.is_file() or digest(reference) != REFERENCE_SHA:
            raise ValueError("Missing or unexpected editor reference assembly")
        if reference_dll.is_symlink() or reference_dll.parent.is_symlink():
            raise ValueError("Linked editor references are not supported")
        if not reference_dll.exists():
            reference_dll.parent.mkdir(exist_ok=True)
            reference.rename(reference_dll)
        if not libraries.exists():
            dest.rename(libraries)
        if not roslyn.exists():
            compiler.rename(roslyn)


def editor_reference():
    """Compile against the editor API. The Mac player still uses its own Mono library."""
    if not REFERENCE.exists() and not REFERENCE.is_symlink():
        pkg = RUNTIME / "editor.pkg"
        fetch(pkg, EDITOR_URL, EDITOR_SHA)
        extract_editor_components(pkg)
    if (REFERENCE.is_symlink() or REFERENCE.parent.is_symlink() or not REFERENCE.is_file()
            or digest(REFERENCE) != REFERENCE_SHA):
        raise ValueError("Unexpected editor mscorlib reference")
    return REFERENCE


def _file_hash(directory, path):
    """Only hash ordinary files at the expected location inside this cache."""
    relative = path.relative_to(directory)
    if not path.is_file() or path.resolve() != directory.resolve() / relative:
        raise ValueError(f"Missing or linked Unity component: {relative}")
    return digest(path)


def _runtime_files(directory, names):
    """Follow the assembly's copy rules without hashing unrelated Unity modules."""
    player = directory / PLAYER_ROOT
    payload = directory / MODULE_ROOT
    template = payload / "Source/Player/MacPlayer/MacPlayerEntryPoint"
    files = [player / "MacOS/UnityPlayer", player / "Resources/unity default resources",
             template / "Info.plist", *(player / "Frameworks").glob("*.dylib")]
    for folder in (payload / "MonoBleedingEdge", template / "Resources/MainMenu.nib"):
        for path in folder.rglob("*"):
            if path.is_symlink():
                raise ValueError(f"Linked Unity resource: {path.relative_to(directory)}")
            if path.is_file():
                files.append(path)

    def selected(folder, needed):
        found = {}
        for path in folder.rglob("*.dll"):
            if path.name in needed:
                if path.name in found:
                    raise ValueError(f"Duplicate Unity assembly: {path.name}")
                found[path.name] = path
        return found

    engine = selected(payload / "Variations/mono/Managed", names | {"UnityEngine.CoreModule.dll"})
    win = selected(directory / "monolibs/unityjit-win32", names - engine.keys())
    mac = selected(directory / "monolibs/unityjit-macos", win.keys())
    if mac.keys() != win.keys():
        raise ValueError("Incomplete Mac Mono library set")
    files.extend([*engine.values(), *win.values(), *mac.values()])
    return {path.relative_to(directory).as_posix(): _file_hash(directory, path) for path in files}


def _managed_names(managed):
    return {path.name for path in managed.glob("*.dll")}


def check_runtime(directory=RUNTIME, managed=MANAGED, checksums=CHECKSUMS):
    """Validate all inputs reused from the cache, including on direct assembly."""
    manifest = json.loads(checksums.read_bytes())
    if manifest["module_sha256"] != MODULE_SHA or manifest["editor_sha256"] != EDITOR_SHA:
        raise ValueError("Runtime checksums are for different Unity archives")
    expected = manifest["files"]
    # Provisioning can also be run before a game is copied into the workspace.
    names = {Path(p).name for p in expected if p.endswith(".dll")} | _managed_names(managed)
    actual = _runtime_files(directory, names)
    for path in sorted(expected.keys() | actual.keys()):
        if expected.get(path) != actual.get(path):
            raise ValueError(f"Missing, extra or changed Unity runtime component: {path}")
    check_compiler(directory / "roslyn")
    for path, expected_hash in ((REFERENCE, REFERENCE_SHA), (PATCHED, PATCH_SHA)):
        component = directory / path.relative_to(RUNTIME)
        if _file_hash(directory, component) != expected_hash:
            raise ValueError(f"Unexpected Unity component: {component.name}")


def write_checksums(output, directory=RUNTIME, managed=MANAGED):
    """Rebuild the digest list from verified packages, never from the working cache."""
    names = _managed_names(managed)
    if not names:
        raise ValueError("The original Windows Managed folder is needed to select the runtime libraries")
    module, editor = directory / "module.pkg", directory / "editor.pkg"
    for pkg, expected in ((module, MODULE_SHA), (editor, EDITOR_SHA)):
        if _file_hash(directory, pkg) != expected:
            raise ValueError(f"Wrong Unity archive: {pkg.name}")
    with tempfile.TemporaryDirectory(dir=directory) as temp:
        clean = Path(temp)
        subprocess.run(["pkgutil", "--expand-full", module, clean / "module"], check=True)
        extract_editor_components(editor, clean)
        files = _runtime_files(clean, names)
    report = dict(module_sha256=MODULE_SHA, editor_sha256=EDITOR_SHA, files=files)
    output.parent.mkdir(exist_ok=True, parents=True)
    with output.open("x", encoding="utf-8") as f:
        json.dump(report, f, indent=2, sort_keys=True)
        f.write("\n")
    print(f"Wrote {len(files)} verified runtime digests to {output}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    options = parser.add_mutually_exclusive_group()
    options.add_argument("--check", action="store_true", help="Verify extracted inputs without downloading")
    options.add_argument("--write-checksums", type=Path, help="Re-extract pinned archives into a clean directory")
    args = parser.parse_args()
    if args.write_checksums:
        return write_checksums(args.write_checksums)
    if args.check:
        check_runtime()
        print("Verified cached Unity runtime and compiler inputs")
        return
    if not PLAYER.exists():
        pkg = RUNTIME / "module.pkg"
        fetch(pkg, MODULE_URL, MODULE_SHA)
        subprocess.run(["pkgutil", "--expand-full", pkg, RUNTIME / "module"], check=True)
    fetch(PATCHED, PATCH_URL, PATCH_SHA)
    if not LIBS.exists() or not ROSLYN.exists() or not REFERENCE.exists():
        pkg = RUNTIME / "editor.pkg"
        fetch(pkg, EDITOR_URL, EDITOR_SHA)
        extract_editor_components(pkg)
    check_runtime()
    print("Unity 2022.3.7f1 ARM64 player, security update, C# compiler and Mono libraries ready")


if __name__ == "__main__":
    main()
