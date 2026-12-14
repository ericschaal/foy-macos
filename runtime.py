"""Provision the exact ARM64 Mono runtime locally without installing Unity."""
import gzip
import hashlib
from pathlib import Path
import stat
import struct
import subprocess
import tempfile
import xml.etree.ElementTree as ET
import zlib

ROOT = Path(__file__).resolve().parent
RUNTIME = ROOT / ".build/runtime"
PAYLOAD = RUNTIME / "module/TargetSupport.pkg.tmp/Payload"
PLAYER = PAYLOAD / "Variations/macos_arm64_player_nondevelopment_mono/UnityPlayer.app/Contents"
PATCHED = RUNTIME / "patched/UnityPlayer.dylib"
LIBS = RUNTIME / "monolibs"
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
    if target != path:
        subprocess.run(["curl", "--fail", "--location", "--retry", "3", "--continue-at", "-",
                        "--proto", "=https", "--output", target, url], check=True)
    if digest(target) != expected:
        raise ValueError(f"Unexpected SHA-256 for {target}. Check the Unity package before retrying.")
    if target != path:
        target.rename(path)


def copy_mono_libraries(pkg):
    """Read the editor's gzip-compressed cpio payload inside the signed XAR.

    Only copy regular class library files into the build cache. No package
    scripts, installer plug-ins, symlinks or editor application are installed.
    """
    with pkg.open("rb") as src, tempfile.TemporaryDirectory(dir=RUNTIME) as temp:
        magic, header_size, _, toc_size, _, _ = struct.unpack(">4sHHQQI", src.read(28))
        if magic != b"xar!":
            raise ValueError("Unexpected editor package")
        src.seek(header_size)
        toc = ET.fromstring(zlib.decompress(src.read(toc_size)))
        payload = next(f for f in toc.iter("file") if f.findtext("name") == "Payload")
        src.seek(header_size + toc_size + int(payload.findtext("data/offset")))
        dest = Path(temp) / "mono"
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
                if (stat.S_ISREG(mode) and relative.parts and ".." not in relative.parts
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
        dest.rename(LIBS)


def main():
    if not PLAYER.exists():
        pkg = RUNTIME / "module.pkg"
        fetch(pkg, MODULE_URL, MODULE_SHA)
        subprocess.run(["pkgutil", "--expand-full", pkg, RUNTIME / "module"], check=True)
    if digest(PLAYER / "Frameworks/UnityPlayer.dylib") != "97e1c382586b3052c86d7b83c800391548e7d6783004127d6779a2454a4cc802":
        raise ValueError("The support module has the wrong UnityPlayer build")
    fetch(PATCHED, PATCH_URL, PATCH_SHA)
    if not LIBS.exists():
        pkg = RUNTIME / "editor.pkg"
        fetch(pkg, EDITOR_URL, EDITOR_SHA)
        copy_mono_libraries(pkg)
    print("Unity 2022.3.7f1 ARM64 player, security update and Mono libraries ready")


if __name__ == "__main__":
    main()
