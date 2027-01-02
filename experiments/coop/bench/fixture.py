"""Stage pinned managed inputs in a disposable directory. Never load a Unity player."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess as sp
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TITLE = "Survival Fountain of Youth"
MANAGED = ROOT / "game" / (TITLE + "_Data/Managed")
PATCH = ROOT / "out" / (TITLE + ".app/Contents/Resources/Data/Managed/FoyCoop.dll")
PATCH_SHA = "ad704aa0d399948f1db33ec30ae4bd79c73a266fcf831257af0e5591d110c277"
SERVER = ROOT / ".build/foy-lan-check-20261227/local/luxon_server"
SERVER_SHA = "95d66db9e053bc957193e2a4c9f08503c75638a878ec802f9e7d65ad0c184d04"
LIBRARIES = ("Global", "Assembly-CSharp", "Assembly-CSharp-firstpass", "Photon.Realtime", "PhotonClient")


def checked(source, digest):
    data = source.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Unexpected SHA-256 for {source.name}. Check the build and release.")
    return data


def prepare(work, managed, patch, digest):
    dotnet = shutil.which("dotnet")
    if not dotnet:
        raise RuntimeError("The .NET 11 SDK is required.")
    scratch = work / "scratch"
    scratch.mkdir(mode=0o700)
    env = dict(PATH="/usr/bin:/bin", HOME=str(scratch), TMPDIR=str(scratch), DOTNET_CLI_HOME=str(scratch),
               DOTNET_EnableDiagnostics="0", DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_NOLOGO="1")
    index = ROOT / "titles/foy/checksums/windows-27697416.json"
    files = json.loads(checked(index, "25e1ff463b9adab51319221683c33366fbb641671a657e8ad9df4048797e72f7"))["files"]
    libs = []
    for lib in LIBRARIES:
        name = lib + ".dll"
        _, sha = files[f"{TITLE}_Data/Managed/{name}"]
        (work / name).write_bytes(checked(managed / name, sha))
        libs.append(name)
    (work / "FoyCoop.dll").write_bytes(checked(patch, digest))
    libs.append("FoyCoop.dll")
    versions = sp.check_output([dotnet, "--list-sdks"], env=env, text=True).splitlines()
    sdks = [v.split(" [", 1) for v in versions if v.startswith("11.")]
    if not sdks:
        raise RuntimeError("The .NET 11 SDK is required.")
    version, base = sdks[-1]
    sdk = Path(base.rstrip("]")) / version
    refs = sdk.parent.parent / "packs/Microsoft.NETCore.App.Ref"
    ref = sorted(refs.glob("11.*/ref/net11.0"))[-1]
    compiler = [dotnet, sdk / "Roslyn/bincore/csc.dll", "-nologo", "-noconfig", "-nostdlib", "-optimize+"]
    compiler.extend("-r:" + str(path) for path in sorted(ref.glob("*.dll")))

    def build(target, files, references=(), kind="library"):
        args = [f"-target:{kind}", "-out:" + target] + ["-r:" + name for name in references]
        sp.run(compiler + args + files, cwd=work, env=env, check=True, stdout=sys.stderr, timeout=30)

    core = "UnityEngine.CoreModule.dll"
    build(core, [HERE / "UnityEngine.CoreModule.cs"])
    physics = "UnityEngine.PhysicsModule.dll"
    build(physics, [HERE / "UnityEngine.PhysicsModule.cs"], [core])
    unity = [core, physics]
    build("UnityEngine.dll", [HERE / "UnityEngine.cs"], unity)
    sources = ["Player", "FixtureClient", "Pacing", "SceneChecks", "Building", "Motion", "Inventory",
               "Ownership", "Removals", "World", "Snapshot"]
    build("Player.dll", [HERE / (name + ".cs") for name in sources], libs + unity + ["UnityEngine.dll"], "exe")
    coop = ROOT / "integrations/packages/coop"
    build("Checks.dll", [coop / "ReceivePump.cs", coop / "ReceivePumpTests.cs"], kind="exe")
    lights = ROOT / "integrations/packages/lights"
    build("Lights.dll", [lights / "AutoLights.cs", lights / "AutoLightsTests.cs"], kind="exe")
    options = {"tfm": "net11.0", "framework": {"name": "Microsoft.NETCore.App", "version": "11.0.0"}}
    (work / "Player.runtimeconfig.json").write_text(json.dumps({"runtimeOptions": options}))
    sandbox_check(work, env)
    client = client_command(work) + [dotnet]
    for checks in ("Checks.dll", "Lights.dll"):
        sp.run(client + ["exec", "--runtimeconfig", "Player.runtimeconfig.json", checks],
               cwd=work, env=env, check=True, stdout=sys.stderr, timeout=30)
    return client + [work / "Player.dll"], env


def client_command(work, home=Path.home().resolve()):
    return ["/usr/bin/sandbox-exec", "-D", f"HOME_DIR={home}", "-D", f"SCRATCH={work}/scratch",
            "-f", work / "client.sb"]


def server_command(work, binary, home=Path.home().resolve()):
    return ["/usr/bin/sandbox-exec", "-D", f"HOME_DIR={home}", "-D", f"BINARY={binary}",
            "-D", f"CONFIG={work}/config.yml", "-D", f"SERVER_LOG={work}/server.log", "-f", work / "server.sb", binary]


def sandbox_check(work, env):
    # Keep every child on the exact policy that passed preflight, even during long runs.
    for name in ("client.sb", "server.sb"):
        shutil.copyfile(HERE / name, work / name)
    # Give a decoy home the same policy as the user's home. Use no real profile paths.
    decoy = work.parent / "decoy"
    decoy.mkdir(mode=0o700)
    canary = decoy / "untouchable"
    canary.write_text("unchanged\n")
    staged = work / "protected"
    staged.write_text("unchanged\n")
    link = work / "scratch" / "link"
    link.symlink_to(canary)
    probe = """
        set -eu
        echo ok > "$1"
        shift
        if { read -r line < "$1"; } 2>/dev/null; then exit 10; fi
        for target in "$@"; do
            if { echo changed > "$target"; } 2>/dev/null; then exit 11; fi
        done
    """
    checks = [(client_command(work, decoy) + ["/bin/bash"], work / "scratch" / "probe"),
              (server_command(work, "/bin/bash", decoy), work / "server.log")]
    for cmd, allowed in checks:
        allowed.touch()
        sp.run(cmd + ["-c", probe, "guard", allowed, canary, link, staged], cwd="/", env=env, timeout=10, check=True)
        if allowed.read_text() != "ok\n" or any(p.read_text() != "unchanged\n" for p in (canary, staged)):
            raise RuntimeError("Sandbox failed the decoy write test")
        allowed.unlink()
    link.unlink()
