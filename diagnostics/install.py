"""Install the optional startup observer into a disposable Mac app copy before signing."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / ".build/diagnostics"
ASSEMBLY = "FoyDiagnostics"
DLL = ASSEMBLY + ".dll"
ENTRY = dict(assemblyName=ASSEMBLY, nameSpace=ASSEMBLY, className="StartupProbe",
             methodName="Boot", loadTypes=1, isUnityClass=False)
REFS = ("mscorlib", "System", "System.Core", "netstandard", "UnityEngine.CoreModule",
        "UnityEngine.ScreenCaptureModule", "UnityEngine.ImageConversionModule", "UnityEngine.UI",
        "UnityEngine.IMGUIModule", "UnityEngine.TextRenderingModule",
        "UnityEngine.PhysicsModule", "UnityEngine.VideoModule", "Unity.Mathematics", "Unity.Postprocessing.Runtime",
        "Assembly-CSharp", "Crest", "Newtonsoft.Json", "HBAO_Trial", "Unity.InputSystem", "Photon.Realtime", "PhotonClient",
        "com.rlabrecque.steamworks.net")


def compile_library(managed, output, source, references, *extras):
    sdk = subprocess.check_output(["dotnet", "--version"], text=True).strip()
    versions = subprocess.check_output(["dotnet", "--list-sdks"], text=True)
    home = next(row.split("[", 1)[1][:-1] for row in versions.splitlines() if row.startswith(sdk + " ["))
    csc = Path(home) / sdk / "Roslyn/bincore/csc.dll"
    output.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["dotnet", csc, "-nologo", "-noconfig", "-nostdlib+", "-langversion:9.0",
                    "-target:library", "-optimize+", "-deterministic+", "-out:" + str(output),
                    *[f"-r:{managed / (name + '.dll')}" for name in references], source, *extras], check=True)


def build(managed):
    compile_library(managed, BUILD / DLL, ROOT / "diagnostics/StartupProbe.cs", REFS,
                    ROOT / "diagnostics/PrivateHost.cs", ROOT / "diagnostics/ShadowChecks.cs",
                    ROOT / "diagnostics/ControllerChecks.cs", ROOT / "diagnostics/ShadowTrace.cs",
                    ROOT / "diagnostics/FlickerCapture.cs", ROOT / "diagnostics/LightingCapture.cs",
                    ROOT / "diagnostics/FramePerformance.cs", ROOT / "diagnostics/OverrideChecks.cs",
                    ROOT / "diagnostics/ErrorTrace.cs", ROOT / "diagnostics/CrestObservation.cs",
                    ROOT / "diagnostics/EntityChecks.cs", ROOT / "diagnostics/WarmTiming.cs",
                    ROOT / "diagnostics/UnderwaterChecks.cs", ROOT / "diagnostics/Walking.cs")
    return (BUILD / DLL).read_bytes()


def metadata(data):
    scripts = json.loads((data / "ScriptingAssemblies.json").read_bytes())
    hooks = json.loads((data / "RuntimeInitializeOnLoads.json").read_bytes())
    if len(scripts["names"]) != len(scripts["types"]):
        raise ValueError("Inconsistent managed assembly metadata")
    if DLL not in scripts["names"]:
        scripts["names"].append(DLL)
        scripts["types"].append(16)  # user assembly, matching Assembly-CSharp
    elif scripts["types"][scripts["names"].index(DLL)] != 16:
        raise ValueError("Unexpected existing probe assembly type")
    hooks["root"] = [row for row in hooks["root"] if row["assemblyName"] != ASSEMBLY] + [ENTRY]
    return {name: json.dumps(payload, separators=(",", ":")).encode() for name, payload in (
        ("ScriptingAssemblies.json", scripts), ("RuntimeInitializeOnLoads.json", hooks))}


def install(app):
    data = app / "Contents/Resources/Data"
    if app.suffix != ".app" or not (data / "Managed").is_dir():
        raise ValueError("Expected a disposable .app containing Contents/Resources/Data/Managed")
    if (data / "Managed").resolve() != app.resolve() / "Contents/Resources/Data/Managed":
        raise ValueError("Use a self-contained app copy without linked data or Managed directories")
    pending = metadata(data)
    files = {f"Managed/{DLL}": build(data / "Managed"), **pending}
    for relative, content in files.items():
        dest = data / relative
        # Replace individual files so cloned or hard-linked inputs remain untouched.
        with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as temp:
            temp.write(content)
        os.chmod(temp.name, 0o644)
        os.replace(temp.name, dest)
    if metadata(data) != pending or (data / "Managed" / DLL).read_bytes() != files[f"Managed/{DLL}"]:
        raise RuntimeError("Probe installation failed read-back")
    print("Probe installed. Sign the app, then set FOY_PROBE_DIR at launch.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path, nargs="?")
    parser.add_argument("--check", action="store_true", help="Compile and test manifests without editing any app")
    args = parser.parse_args()
    if args.check and not args.app:
        sys.path.insert(0, str(ROOT))
        from paths import DATA_NAME, get_game
        source = get_game() / DATA_NAME
        build(source / "Managed")
        manifests = metadata(source)
        for name, content in manifests.items():
            (BUILD / name).write_bytes(content)
        if metadata(BUILD) != manifests:
            raise RuntimeError("Non-idempotent startup metadata")
        print("Compile and manifest checks passed")
    elif args.app and not args.check:
        install(args.app)
    else:
        parser.error("Pass either --check or a disposable .app path")


if __name__ == "__main__":
    main()
