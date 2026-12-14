#!/usr/bin/env python3
"""Rebuild TextMesh Pro from verified source and submit only generated quads."""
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
from text import script_data, verify

BUILD = ROOT / ".build/text"
MANAGED = ROOT / "game/Survival Fountain of Youth_Data/Managed"
DLL = "Unity.TextMeshPro.dll"
ORIGINAL = "0ad11f1aace6c067aec59b299a917e9551e057dd955acb69ec07457ff6ad5932"
PACKAGE = "com.unity.textmeshpro"
RELEASE = "3.0.6"
REGISTRY = f"https://packages.unity.com/{PACKAGE}"
ARCHIVE = f"{PACKAGE}-{RELEASE}.tgz"
URL = f"https://download.packages.unity.com/{PACKAGE}/-/{ARCHIVE}"
ARCHIVE_SHA = "1ce172027b906a30be33cefe7b2ee46e1c8d35f729359b8b9785fc120d57b637"
REGISTRY_SHA1 = "9ca25bf0911887317d54264000b2e4a2bc6a08c8"
COMPILER = ("dotnet", "--roll-forward", "Major", runtime.ROSLYN / "csc.dll")
REFERENCES = (
    "mscorlib", "System", "System.Core", "UnityEngine.CoreModule", "UnityEngine.UI",
    "UnityEngine.TextCoreFontEngineModule", "UnityEngine.UIModule", "UnityEngine.TextRenderingModule",
    "UnityEngine.IMGUIModule", "UnityEngine.InputLegacyModule", "UnityEngine.SharedInternalsModule",
    "netstandard",
)
# Only the conditions used by this package in the installed non-development player.
SYMBOLS = (
    "UNITY_2018_2_OR_NEWER", "UNITY_2018_3_OR_NEWER", "UNITY_2018_4_OR_NEWER",
    "UNITY_2019_1_OR_NEWER", "UNITY_2019_3_OR_NEWER", "UNITY_2019_4_OR_NEWER",
    "UNITY_2020_2_OR_NEWER", "ENABLE_INPUT_SYSTEM",
)


def extract(archive, directory):
    """Unpack the runtime C# sources, package manifest and license only."""
    if sha1(archive.read_bytes()).hexdigest() != REGISTRY_SHA1:
        raise ValueError("TextMesh Pro registry checksum mismatch")
    sources = directory / "src"
    sources.mkdir()
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar:
            path = Path(member.name)
            if not member.isfile():
                continue
            if path.parent == Path("package/Scripts/Runtime") and path.suffix == ".cs":
                dest = sources / path.name
            elif member.name in ("package/package.json", "package/LICENSE.md"):
                dest = directory / path.name
            else:
                continue
            with tar.extractfile(member) as stream, dest.open("xb") as target:
                shutil.copyfileobj(stream, target)
    manifest = json.loads((directory / "package.json").read_bytes())
    if (manifest["name"], manifest["version"]) != (PACKAGE, RELEASE):
        raise ValueError("Unexpected TextMesh Pro release")
    return sources, manifest["repository"]["revision"]


def compile_sources(output, files, references, *, library=True):
    args = ["-nologo", "-noconfig", "-nostdlib+", "-langversion:9.0", "-optimize+", "-deterministic+",
            "-target:library" if library else "-target:exe", "-out:" + str(output)]
    if library:
        args.append("-define:" + ",".join(SYMBOLS))
    subprocess.run([*COMPILER, *args, *[f"-r:{path}" for path in references], *files], check=True)


def test_geometry(directory, sources):
    """Exercise the patched mesh struct with a recording stand-in for Unity's native Mesh."""
    runtimes = subprocess.check_output(["dotnet", "--list-runtimes"], text=True).splitlines()
    versions = [line.split(" ", 2) for line in runtimes if line.startswith("Microsoft.NETCore.App ")]
    _, version, base = max(versions, key=lambda row: tuple(map(int, row[1].split("-")[0].split("."))))
    libs = Path(base[1:-1]) / version
    names = ("System.Private.CoreLib", "System.Runtime", "System.Linq", "System.Console", "System.Collections")
    fixture = directory / "IndexTests.dll"
    compile_sources(fixture, [HERE / "IndexTests.cs", sources / "TMP_MeshInfo.cs", HERE / "ActiveQuadIndices.cs"],
                    [libs / (name + ".dll") for name in names], library=False)
    framework = {"name": "Microsoft.NETCore.App", "version": version}
    fixture.with_suffix(".runtimeconfig.json").write_text(json.dumps({"runtimeOptions": {"framework": framework}}))
    return int(subprocess.check_output(["dotnet", fixture], text=True))


def main():
    runtime.check_compiler()
    original = MANAGED / DLL
    if runtime.digest(original) != ORIGINAL:
        raise ValueError("Unsupported Windows TextMesh Pro assembly. Review its source and symbols first.")
    archive = BUILD / ARCHIVE
    runtime.fetch(archive, URL, ARCHIVE_SHA)
    pe = dnfile.dnPE(data=original.read_bytes())
    references = [MANAGED / (name + ".dll") for name in REFERENCES]
    with tempfile.TemporaryDirectory(dir=BUILD) as temp:
        work = Path(temp)
        sources, revision = extract(archive, work)
        metadata = work / "MonoScripts.g.cs"
        order, scripts = script_data.emit(pe, f"{PACKAGE}@{RELEASE}",
                                         {f.name for f in sources.glob("*.cs")}, metadata)
        files = [metadata, *[sources / name for name in order]]
        baseline = work / "clean" / DLL
        baseline.parent.mkdir()
        compile_sources(baseline, files, references)
        comparison = verify.Comparison(pe, MANAGED)
        exact = comparison.baseline(baseline)
        print(f"Matched all {exact} original TextMesh Pro method bodies")

        patch = HERE / "active-quads.patch"
        subprocess.run(["/usr/bin/patch", "-p1", "-F0", "-i", patch], cwd=sources, check=True)
        candidate = work / DLL
        helper = HERE / "ActiveQuadIndices.cs"
        compile_sources(candidate, [*files, helper], references)
        checks = comparison.candidate(candidate)
        cases = test_geometry(work, sources)
        report = {
            "original_sha256": ORIGINAL, "sha256": runtime.digest(candidate),
            "package": PACKAGE, "release": RELEASE, "registry": REGISTRY, "archive": URL,
            "archive_sha256": ARCHIVE_SHA, "registry_sha1": REGISTRY_SHA1, "revision": revision,
            "compiler": subprocess.check_output([*COMPILER, "-version"], text=True).strip(),
            "compiler_sha256": runtime.digest(COMPILER[-1]), "symbols": SYMBOLS,
            "patch_sha256": runtime.digest(patch), "helper_sha256": runtime.digest(helper),
            "license_sha256": runtime.digest(work / "LICENSE.md"),
            "scripts": scripts, "exact_baseline_bodies": exact, "geometry_cases": cases, **checks,
        }
        (work / "verification.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
        for name in ("LICENSE.md", DLL, "verification.json"):
            (work / name).replace(BUILD / name)
        print(f"Verified {cases} text index cases and published {BUILD / DLL}")


if __name__ == "__main__":
    main()
