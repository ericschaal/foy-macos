"""Reproduce the installed post-processing stack, then build the optional AA policy."""
from hashlib import sha1
import json
from pathlib import Path
import struct
import subprocess
import tarfile
import tempfile

import dnfile

from paths import DATA_NAME, ROOT, get_game
import runtime
from postprocessing import verify
from text import script_data

HERE = Path(__file__).resolve().parent
BUILD = ROOT / ".build/postprocessing"
MANAGED = get_game() / DATA_NAME / "Managed"
DLL = "Unity.Postprocessing.Runtime.dll"
ORIGINAL = "0a41d4ecf8a7d47a2c3e97591bfb4bd91152c31f0cc8862c99ac8f00608da5ac"
UPSTREAM = "a005c573b4d0df8054f6289298bfd3f889fbcb7e3079348ff2a5272fd45053b7"
BASELINE = "16eef36e9592aa60b7164f29d2a96f49de423ddd8b4401b97b674be2da95f7de"
POLICY_SHA = "11f607652b65a156b721550887cd36e50d8ae5b3195f7ff330f2226479332c12"
MAC_SHA = "2a3a47861e958cf66db676938c8521577ff6388d45f8ae3741a026cf65638be8"
PACKAGE = "com.unity.postprocessing"
RELEASE = "3.0.1"
REVISION = "a6dfd0808db2b14acfc32417e8c5c037ff934a28"
ARCHIVE = f"{PACKAGE}-{RELEASE}.tgz"
URL = f"https://download.packages.unity.com/{PACKAGE}/-/{ARCHIVE}"
ARCHIVE_SHA = "15c7fbc933f14ebc1b04b3eb2e7c77f9089f92d5a01a7ce01a4a614950fa1fb1"
REGISTRY_SHA1 = "00396b87a5656de9c4cb96d87d54134a277089f9"
LICENSE_SHA = "140eb95f6cdd03ccc425333c094fb97f4d25019f058ff5021959c8743a5989c2"
PROJECT = HERE / "project.patch"
POLICY = HERE / "LayerPolicy.cs"
WARMUP = HERE / "Warmup.cs"
WARM_TESTS = HERE / "WarmupTests.cs"
PATCH = HERE / "layer.patch"
TARGET_PATCH = HERE / "targets.patch"
TARGETS = HERE / "TemporalTargets.cs"
TARGET_TESTS = HERE / "TemporalTargetTests.cs"
TESTS = HERE / "PolicyTests.cs"
COMPILER = ("dotnet", "--roll-forward", "Major", runtime.ROSLYN / "csc.dll")
SYMBOLS = (
    "UNITY_2017_3_OR_NEWER", "UNITY_2018_1_OR_NEWER", "UNITY_2018_2_OR_NEWER",
    "UNITY_2018_3_OR_NEWER", "UNITY_2019_1_OR_NEWER", "UNITY_2019_2_OR_NEWER",
    "UNITY_2019_3_OR_NEWER", "UNITY_2020_1_OR_NEWER", "UNITY_STANDALONE",
    "UNITY_STANDALONE_OSX", "ENABLE_VR", "ENABLE_VR_MODULE", "ENABLE_XR_MODULE",
)
PROJECT_SYMBOLS = ("EXTERNAL_AMBIENT_OCCLUSION", *SYMBOLS)


def extract(archive, directory):
    if sha1(archive.read_bytes()).hexdigest() != REGISTRY_SHA1:
        raise ValueError("Post Processing registry checksum mismatch")
    sources = directory / "src"
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar:
            path = Path(member.name)
            if not member.isfile() or ".." in path.parts:
                continue
            if path.is_relative_to("package/PostProcessing/Runtime") and path.suffix == ".cs":
                dest = sources / path.relative_to("package/PostProcessing/Runtime")
            elif member.name in ("package/package.json", "package/LICENSE.md"):
                dest = directory / path.name
            else:
                continue
            dest.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(member) as stream, dest.open("xb") as output:
                content = stream.read()
                output.write(content.replace(b"\r\n", b"\n") if dest.suffix == ".cs" else content)
    manifest = json.loads((directory / "package.json").read_bytes())
    if (manifest["name"], manifest["version"], manifest["repository"]["revision"]) != (PACKAGE, RELEASE, REVISION):
        raise ValueError("Unexpected post-processing package")
    return sources


def scripts(original, files, output):
    """The shipped package uses an embedded Packages path in its generated script table."""
    prefix = f"\\Packages\\{PACKAGE}@{RELEASE}\\PostProcessing\\Runtime\\"
    arrays = list(script_data.static_arrays(original))
    paths, = (data for data in arrays if prefix.encode() in data)
    types, = (data for data in arrays if b"UnityEngine.Rendering.PostProcessing|" in data)
    recorded = []
    i = j = total = 0
    while i < len(paths):
        count, = struct.unpack_from(">I", paths, i)
        path, i = script_data.string(paths, i + 4)
        if not path.startswith(prefix):
            raise ValueError("Unexpected post-processing source")
        recorded.append(path[len(prefix):].replace("\\", "/"))
        for _ in range(count):
            if types[j] not in (0, 1):
                raise ValueError("Invalid script type flag")
            name, j = script_data.string(types, j + 1)
            if "|" not in name:
                raise ValueError("Invalid script type name")
            total += 1
    # XRSettings.cs is compiled out on desktop.
    if (j != len(types) or i != len(paths) or
            recorded != sorted(files.keys() - {"Utils/XRSettings.cs"}, key=str.lower)):
        raise ValueError("Incompatible script manifest")
    script_data.write_manifest(output, paths, types, len(recorded), total)
    return dict(files=len(recorded), types=total)


def compile_sources(output, files, refs, symbols=None):
    output.parent.mkdir(exist_ok=True, parents=True)
    options = ["-nologo", "-noconfig", "-nostdlib+", "-langversion:9.0", "-optimize+",
               "-deterministic+", "-out:" + str(output), "-nowarn:0169,0618"]
    if symbols:
        options.extend(["-target:library", "-define:" + ",".join(symbols)])
    else:
        options.append("-target:exe")
    subprocess.run([*COMPILER, *options, *[f"-r:{p}" for p in refs], *files], check=True)


def test_policy(directory):
    """Exercise the shipped policy source directly with synthetic camera inputs."""
    rows = subprocess.check_output(["dotnet", "--list-runtimes"], text=True).splitlines()
    runtimes = [line.split(" ", 2) for line in rows if line.startswith("Microsoft.NETCore.App ")]
    _, version, base = max(runtimes, key=lambda row: tuple(map(int, row[1].split("-")[0].split("."))))
    libs = Path(base[1:-1]) / version
    names = ("System.Private.CoreLib", "System.Runtime", "System.Console", "System.Text.RegularExpressions",
             "System.IO.FileSystem", "System.Collections")
    refs = [libs / (name + ".dll") for name in names]
    framework = {"name": "Microsoft.NETCore.App", "version": version}
    cases = 0
    for label, files in [("Policy", [POLICY, WARMUP, TESTS, WARM_TESTS]), ("Targets", [TARGETS, TARGET_TESTS])]:
        fixture = directory / (label + ".dll")
        compile_sources(fixture, files, refs)
        config = json.dumps({"runtimeOptions": {"framework": framework}})
        fixture.with_suffix(".runtimeconfig.json").write_text(config)
        with tempfile.TemporaryDirectory(dir=directory, prefix="config with spaces ") as temp:
            cases += int(subprocess.check_output(["dotnet", fixture, temp, "-max-async-pso-job-count", "1"],
                                                 text=True, cwd=directory))
    return cases


def inputs():
    return dict(package=PACKAGE, release=RELEASE, revision=REVISION,
                registry=f"https://packages.unity.com/{PACKAGE}", archive=URL, archive_sha256=ARCHIVE_SHA,
                registry_sha1=REGISTRY_SHA1, compiler_sha256=runtime.COMPILER_FILES["csc.dll"],
                project_patch_sha256=runtime.digest(PROJECT), patch_sha256=runtime.digest(PATCH),
                targets_patch_sha256=runtime.digest(TARGET_PATCH), targets_sha256=runtime.digest(TARGETS),
                target_fixture_sha256=runtime.digest(TARGET_TESTS),
                policy_sha256=runtime.digest(POLICY), fixture_sha256=runtime.digest(TESTS),
                warmup_sha256=runtime.digest(WARMUP), warmup_fixture_sha256=runtime.digest(WARM_TESTS))


def verify_stage(directory=BUILD):
    report = json.loads((directory / "verification.json").read_bytes())
    expected = dict(**inputs(), original_sha256=ORIGINAL, upstream_sha256=UPSTREAM,
                    baseline_sha256=BASELINE, sha256=MAC_SHA, license_sha256=LICENSE_SHA,
                    policy_build_sha256=POLICY_SHA, target_methods=sorted(verify.TARGET_METHODS),
                    exact_baseline_bodies=591, policy_cases=315, changed_methods=sorted(verify.CHANGES),
                    field_reads=6, types=144, original_fields=770, attributes=452, method_signatures=603,
                    scripts={"files": 55, "types": 97}, symbols=list(PROJECT_SYMBOLS))
    if (any(report.get(k) != v for k, v in expected.items()) or runtime.digest(MANAGED / DLL) != ORIGINAL
            or runtime.digest(directory / DLL) != MAC_SHA or runtime.digest(directory / "LICENSE.md") != LICENSE_SHA):
        raise ValueError("Post-processing package changed. Run python -m postprocessing.build before assembling")
    return directory / DLL


def main():
    runtime.check_compiler()
    original = MANAGED / DLL
    if runtime.digest(original) != ORIGINAL:
        raise ValueError("Unsupported Windows post-processing assembly")
    archive = BUILD / ARCHIVE
    runtime.fetch(archive, URL, ARCHIVE_SHA)
    pe = dnfile.dnPE(data=original.read_bytes())
    names = [str(r.Name) for r in pe.net.mdtables.AssemblyRef] + ["netstandard"]
    refs = [MANAGED / (n + ".dll") for n in names]
    with tempfile.TemporaryDirectory(dir=BUILD) as temp:
        work = Path(temp)
        sources = extract(archive, work)
        files = {f.relative_to(sources).as_posix(): f for f in sources.rglob("*.cs")}
        metadata = work / "MonoScripts.g.cs"
        records = scripts(pe, files, metadata)
        ordered = [metadata, *[files[p] for p in sorted(files, key=str.lower)]]
        raw, project, result = work / "original" / DLL, work / "baseline" / DLL, work / DLL
        compile_sources(raw, ordered, refs, SYMBOLS)
        subprocess.run(["/usr/bin/patch", "-p1", "-F0", "-i", PROJECT], cwd=sources, check=True)
        compile_sources(project, ordered, refs, PROJECT_SYMBOLS)
        clean, count = verify.baseline(pe, project, MANAGED)
        verify.upstream(raw, clean)
        print(f"Matched {count} original executable IL bodies in the project baseline", flush=True)

        subprocess.run(["/usr/bin/patch", "-p1", "-F0", "-i", PATCH], cwd=sources, check=True)
        policy = work / "policy" / DLL
        compile_sources(policy, [*ordered, POLICY, WARMUP], refs, PROJECT_SYMBOLS)
        checks = verify.candidate(clean, policy)
        subprocess.run(["/usr/bin/patch", "-p1", "-F0", "-i", TARGET_PATCH], cwd=sources, check=True)
        compile_sources(result, [*ordered, POLICY, WARMUP, TARGETS], refs, PROJECT_SYMBOLS)
        targets = verify.targets(policy, result)
        cases = test_policy(work)
        report = dict(**inputs(), **checks, original_sha256=ORIGINAL, upstream_sha256=runtime.digest(raw),
                      policy_build_sha256=runtime.digest(policy), target_methods=targets,
                      baseline_sha256=runtime.digest(project), sha256=runtime.digest(result),
                      license_sha256=runtime.digest(work / "LICENSE.md"), symbols=PROJECT_SYMBOLS,
                      scripts=records, exact_baseline_bodies=count, policy_cases=cases)
        (work / "verification.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
        print(f"Rendering policy SHA-256 {report['policy_build_sha256']}", flush=True)
        print(f"Post-processing renderer, {cases} checks, SHA-256 {report['sha256']}", flush=True)
        verify_stage(work)
        for filename in ("LICENSE.md", DLL, "verification.json"):
            (work / filename).replace(BUILD / filename)
        print(f"Verified {cases} synthetic rendering policy checks and published {BUILD / DLL}")


if __name__ == "__main__":
    main()
