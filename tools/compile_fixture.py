"""Compile a local C# test fixture against a managed player. Imported only by developer tools."""
from pathlib import Path
import subprocess


def compile_library(managed, output, source, references, *extras):
    sdk = subprocess.check_output(["dotnet", "--version"], text=True).strip()
    versions = subprocess.check_output(["dotnet", "--list-sdks"], text=True)
    home = next(row.split("[", 1)[1][:-1] for row in versions.splitlines() if row.startswith(sdk + " ["))
    csc = Path(home) / sdk / "Roslyn/bincore/csc.dll"
    output.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["dotnet", csc, "-nologo", "-noconfig", "-nostdlib+", "-langversion:9.0",
                    "-target:library", "-optimize+", "-deterministic+", "-out:" + str(output),
                    *[f"-r:{managed / (name + '.dll')}" for name in references], source, *extras], check=True)
