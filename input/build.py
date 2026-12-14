#!/usr/bin/env python3
"""Reproduce the Windows Input System build, then compile its native Mac layouts."""
from hashlib import sha1
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

import dnfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(ROOT))
import runtime
from input import script_data, verify
from text.verify import Comparison

BUILD = ROOT / ".build/input"
MANAGED = ROOT / "game/Survival Fountain of Youth_Data/Managed"
DLL = "Unity.InputSystem.dll"
ORIGINAL = "ea919fe48b3645605ecfde34b8aeeae7b5d3b17d5742c70eda3aa35afcec2ada"
MAC_SHA = "88f7c0252e39b6e42f255f693f5a27e6d7be7018d542d2797618925b87853c66"
LICENSE_SHA = "39278f06d0c05588dc6b81c38a1bfcfbb24d535d8fd4c2d84eb4c10f317c916f"
PACKAGE = "com.unity.inputsystem"
RELEASE = "1.6.3"
ARCHIVE = f"{PACKAGE}-{RELEASE}.tgz"
URL = f"https://download.packages.unity.com/{PACKAGE}/-/{ARCHIVE}"
ARCHIVE_SHA = "dede58a7e193961117c84eb7a8a2cd159723dfac353289fb80a59f07275d3f3a"
REGISTRY_SHA1 = "69bf537b86b5ba90b7a2c42574da93822a46a17e"
COMPILER = ("dotnet", "--roll-forward", "Major", runtime.ROSLYN / "csc.dll")
SYMBOLS = (
    "UNITY_2020_2_OR_NEWER", "UNITY_2021_1_OR_NEWER", "UNITY_2021_2_OR_NEWER", "UNITY_2022_3_OR_NEWER",
    "UNITY_64", "UNITY_STANDALONE", "ENABLE_INPUT_SYSTEM", "ENABLE_VR", "UNITY_INPUT_SYSTEM_ENABLE_VR",
    "UNITY_INPUT_SYSTEM_ENABLE_XR", "UNITY_INPUT_SYSTEM_ENABLE_PHYSICS", "UNITY_INPUT_SYSTEM_ENABLE_PHYSICS2D",
    "UNITY_INPUT_SYSTEM_ENABLE_UI",
)
PATCH = HERE / "xbox-paths.patch"
TESTS = HERE / "PathTests.cs"


def extract(archive, directory):
    """Extract regular files from this assembly only. InputForUI has its own asmdef."""
    if sha1(archive.read_bytes()).hexdigest() != REGISTRY_SHA1:
        raise ValueError("Input System registry checksum mismatch")
    sources = directory / "src"
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar:
            path = Path(member.name)
            if not member.isfile() or ".." in path.parts:
                continue
            if (path.is_relative_to("package/InputSystem") and path.suffix == ".cs"
                    and not path.is_relative_to("package/InputSystem/Plugins/InputForUI")):
                dest = sources / path.relative_to("package/InputSystem")
            elif member.name in ("package/package.json", "package/LICENSE.md"):
                dest = directory / path.name
            else:
                continue
            dest.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(member) as stream, dest.open("xb") as target:
                shutil.copyfileobj(stream, target)
    manifest = json.loads((directory / "package.json").read_bytes())
    if (manifest["name"], manifest["version"]) != (PACKAGE, RELEASE):
        raise ValueError("Unexpected Input System release")
    return sources, manifest["repository"]["revision"]


def compile_sources(output, files, references, *, platform=None):
    output.parent.mkdir(exist_ok=True, parents=True)
    opts = ["-nologo", "-noconfig", "-nostdlib+", "-langversion:9.0", "-unsafe+", "-optimize+",
            "-deterministic+", "-out:" + str(output)]
    if platform:
        opts.extend(["-target:library", "-define:" + ",".join((*SYMBOLS, "UNITY_STANDALONE_" + platform))])
    else:
        opts.append("-target:exe")
    subprocess.run([*COMPILER, *opts, *[f"-r:{p}" for p in references], *files], check=True)


def test_paths(directory, references):
    """Use only the rebuilt input package and the managed engine base types."""
    fixture = directory / "PathTests.dll"
    compile_sources(fixture, [TESTS], [*references, directory / DLL])
    shutil.copyfile(MANAGED / "UnityEngine.CoreModule.dll", directory / "UnityEngine.CoreModule.dll")
    runtimes = subprocess.check_output(["dotnet", "--list-runtimes"], text=True).splitlines()
    versions = [line.split()[1] for line in runtimes if line.startswith("Microsoft.NETCore.App ")]
    version = max(versions, key=lambda v: tuple(map(int, v.split("-")[0].split("."))))
    framework = {"name": "Microsoft.NETCore.App", "version": version}
    fixture.with_suffix(".runtimeconfig.json").write_text(json.dumps({"runtimeOptions": {"framework": framework}}))
    return int(subprocess.check_output(["dotnet", fixture, *verify.LAYOUTS], cwd=directory, text=True))


def verify_stage(directory=BUILD):
    """Fail closed if a published package, its inputs or its evidence changed."""
    meta = json.loads((directory / "verification.json").read_bytes())
    expected = {
        "package": PACKAGE, "release": RELEASE, "original_sha256": ORIGINAL,
        "sha256": MAC_SHA, "license_sha256": LICENSE_SHA,
        "archive_sha256": ARCHIVE_SHA, "registry_sha1": REGISTRY_SHA1,
        "compiler_sha256": runtime.COMPILER_FILES["csc.dll"], "reference_sha256": runtime.REFERENCE_SHA,
        "patch_sha256": runtime.digest(PATCH), "fixture_sha256": runtime.digest(TESTS),
        "exact_baseline_bodies": 5589, "path_cases": 100, "changed_methods": [verify.REGISTER],
        "layout_names": list(verify.LAYOUTS), "startup_hooks": 2,
    }
    if (any(meta.get(k) != v for k, v in expected.items()) or runtime.digest(MANAGED / DLL) != ORIGINAL
            or runtime.digest(directory / DLL) != meta.get("sha256")
            or runtime.digest(directory / "LICENSE.md") != meta.get("license_sha256")):
        raise ValueError("Input System build changed. Run python -m input.build before assembling")
    return directory / DLL


def main():
    runtime.check_compiler()
    reference = runtime.editor_reference()
    original = MANAGED / DLL
    if runtime.digest(original) != ORIGINAL:
        raise ValueError("Unexpected Windows Unity.InputSystem.dll. Review its release and platform flags.")
    archive = BUILD / ARCHIVE
    runtime.fetch(archive, URL, ARCHIVE_SHA)
    pe = dnfile.dnPE(data=original.read_bytes())
    names = [str(row.Name) for row in pe.net.mdtables.AssemblyRef] + ["netstandard"]
    references = [reference if name == "mscorlib" else MANAGED / (name + ".dll") for name in names]
    with tempfile.TemporaryDirectory(dir=BUILD) as temp:
        work = Path(temp)
        sources, revision = extract(archive, work)
        files = {f.relative_to(sources).as_posix(): f for f in sources.rglob("*.cs")}
        metadata = work / "MonoScripts.g.cs"
        # Source order includes enum-only files absent from the script tables.
        inputs = [files[n] for n in sorted(files, key=str.lower)] + [metadata]
        package = f"{PACKAGE}@{RELEASE}"
        baseline = work / "windows" / DLL
        windows = script_data.emit(pe, package, files, metadata, mac=False)
        compile_sources(baseline, inputs, references, platform="WIN")
        exact = Comparison(pe, MANAGED).baseline(baseline)
        print(f"Matched all {exact} original Input System method bodies", flush=True)

        clean = work / "stock-mac" / DLL
        mac = script_data.emit(pe, package, files, metadata, mac=True)
        compile_sources(clean, inputs, references, platform="OSX")
        subprocess.run(["/usr/bin/patch", "-p1", "-F0", "-i", PATCH], cwd=sources, check=True)
        output = work / DLL
        compile_sources(output, inputs, references, platform="OSX")
        checks = verify.candidate(pe, clean, output, MANAGED)
        cases = test_paths(work, references)
        report = {
            "package": PACKAGE, "release": RELEASE, "revision": revision, "archive": URL,
            "archive_sha256": ARCHIVE_SHA, "registry_sha1": REGISTRY_SHA1, "original_sha256": ORIGINAL,
            "sha256": runtime.digest(output), "stock_mac_sha256": runtime.digest(clean),
            "compiler_sha256": runtime.digest(COMPILER[-1]), "reference_sha256": runtime.digest(reference),
            "symbols": [*SYMBOLS, "UNITY_STANDALONE_OSX"], "patch_sha256": runtime.digest(PATCH),
            "fixture_sha256": runtime.digest(TESTS), "license_sha256": runtime.digest(work / "LICENSE.md"),
            "scripts": {"windows": windows, "mac": mac}, "exact_baseline_bodies": exact,
            "path_cases": cases, **checks,
        }
        (work / "verification.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
        verify_stage(work)
        for name in ("LICENSE.md", DLL, "verification.json"):
            (work / name).replace(BUILD / name)
        print(f"Verified {cases} synthetic controller checks and published {BUILD / DLL}")


if __name__ == "__main__":
    main()
