"""Read-only inventory of the Windows Unity build. Run with Python 3.13,
UnityPy==1.25.4 and dnfile==0.18.0. Only inventory metadata goes to stdout.
"""
import argparse
import hashlib
import json
import re
import struct
import subprocess
from collections import Counter
from pathlib import Path

import dnfile
import pefile
import UnityPy


def steam_symbols(data, mac_library):
    wrapper = dnfile.dnPE(str(data / "Managed/com.rlabrecque.steamworks.net.dll"),
                          clr_lazy_load=True)
    imports = {str(row.ImportName) for row in wrapper.net.mdtables.ImplMap
               if str(row.ImportScope.row.Name) == "steam_api64"}
    wrapper.close()
    with pefile.PE(str(data / "Plugins/x86_64/steam_api64.dll")) as win:
        windows = {s.name.decode() for s in win.DIRECTORY_ENTRY_EXPORT.symbols if s.name}
    output = subprocess.check_output(["nm", "-arch", "arm64", "-gjU", str(mac_library.resolve())],
                                     text=True)
    mac = {s.removeprefix("_") for s in output.splitlines()}
    return dict(wrapper_imports=len(imports), windows_matches=len(imports & windows),
                mac_matches=len(imports & mac), missing_on_mac=sorted((imports & windows) - mac),
                mac_sha256=hashlib.sha256(mac_library.read_bytes()).hexdigest())


def managed(path):
    pe = dnfile.dnPE(str(path), clr_lazy_load=True)
    if not pe.net:
        raise ValueError(f"{path} is not a managed assembly")
    imports = Counter(str(row.ImportScope.row.Name)
                      for row in pe.net.mdtables.ImplMap or ())
    flags = pe.net.struct.Flags
    pe.close()
    return {"clr_flags": flags, "native_imports": imports,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}


def shader(tree):
    form = tree["m_ParsedForm"]
    stages = Counter()
    for sub in form["m_SubShaders"]:
        for render_pass in sub["m_Passes"]:
            for stage, program in render_pass.items():
                if stage.startswith("prog"):
                    count = len(program["m_SubPrograms"]) + sum(
                        len(group) for group in program["m_PlayerSubPrograms"])
                    if count:
                        stages[stage[4:]] += count
    return dict(name=form["m_Name"], platforms=tree["platforms"], stage_entries=stages)


def compute(tree):
    kernels = []
    formats = Counter()
    groups = set()
    for variant in tree["variants"]:
        for kernel in variant["kernels"]:
            kernels.append(kernel["name"])
            for program in kernel["uniqueVariants"]:
                groups.add(tuple(program["threadGroupSize"]))
                code = bytes(program["code"])
                if code[:4] != b"DXBC":
                    formats["other"] += 1
                    continue
                chunks = [code[offset:offset+4] for (offset,) in struct.iter_unpack(
                    "<I", code[32:32 + 4 * struct.unpack_from("<I", code, 28)[0]])]
                formats["DXBC with RDEF" if b"RDEF" in chunks else "DXBC without RDEF"] += 1
    return dict(name=tree["m_Name"], renderers=[v["targetRenderer"] for v in tree["variants"]],
                kernels=kernels, programs=formats, thread_groups=sorted(groups))


def summarize(report):
    result = {}
    for builtin, label in [(False, "game"), (True, "unity_resources")]:
        shaders = [s for s in report["shaders"] if s["file"].startswith("Resources/") == builtin]
        compute_assets = [s for s in report["compute"] if s["file"].startswith("Resources/") == builtin]
        result[label] = dict(
            shaders=len(shaders), shader_platforms=Counter(str(s["platforms"]) for s in shaders),
            stage_entries=sum((s["stage_entries"] for s in shaders), Counter()),
            compute_assets=len(compute_assets),
            compute_renderers=Counter(str(s["renderers"]) for s in compute_assets),
            compute_kernel_entries=sum(len(s["kernels"]) for s in compute_assets),
            compute_programs=sum((s["programs"] for s in compute_assets), Counter()))
    return result


def inspect(root, steam_library=None):
    data = root / "Survival Fountain of Youth_Data"
    manifest = (root / "steamapps/appmanifest_1967630.acf").read_text()
    report = dict(steam=dict(re.findall(r'"(appid|buildid)"\s+"(\d+)"', manifest)),
                  managed={}, plugins=[], files={}, shaders=[], compute=[])
    for path in sorted((data / "Managed").glob("*.dll")):
        if path.name.startswith(("System.", "UnityEngine.", "Mono.", "mscorlib.", "netstandard.")):
            continue
        meta = managed(path)
        if meta["native_imports"] or path.name.startswith(("Assembly-CSharp", "Photon")):
            report["managed"][path.name] = meta
    report["plugins"] = sorted(str(p.relative_to(data)) for p in (data / "Plugins").rglob("*.dll"))
    if steam_library:
        report["steam"]["symbols"] = steam_symbols(data, steam_library)
    paths = [data / "globalgamemanagers", *sorted(data.glob("*.assets")),
             *sorted(p for p in data.glob("level*") if p.name[5:].isdigit()),
             *sorted(p for p in (data / "Resources").iterdir() if not p.name.startswith("."))]
    scripts = {}
    for path in paths:
        env = UnityPy.load(str(path))
        name = str(path.relative_to(data))
        report["files"][name] = dict(unity=env.file.unity_version, target=int(env.file.target_platform),
                                     objects=Counter(o.type.name for o in env.objects))
        external = {i + 1: ref.name for i, ref in enumerate(env.file.externals)}
        components = Counter()
        for obj in env.objects:
            kind = obj.type.name
            if kind == "MonoScript" and name == "globalgamemanagers.assets":
                scripts[obj.path_id] = obj.read_typetree()["m_ClassName"]
            elif kind == "MonoBehaviour" and scripts:
                # Unity 2022 Windows player MonoBehaviour header after GameObject and enabled.
                obj.reset()
                obj.reader.read(16)
                file_id, path_id = struct.unpack("<iq", obj.reader.read(12))
                if external.get(file_id) == "globalgamemanagers.assets":
                    script = scripts.get(path_id, "")
                    if script.startswith(("GPUInstancer", "Alembic")) or script in (
                            "SteamPlatform", "PhotonNetworkManager", "OceanRenderer",
                            "OceanWaterProbe", "SimSettingsAnimatedWaves", "FloatingBody",
                            "ComplexFloatingBody", "RaftSyncer"):
                        components[script] += 1
            elif kind == "GraphicsSettings":
                gfx = obj.read_typetree()
                report["shader_compilers"] = [s["shaderPlatform"] for s in
                                              gfx["m_ShaderDefinesPerShaderCompiler"]]
                report["custom_pipeline"] = gfx["m_CustomRenderPipeline"]
            elif kind == "BuildSettings":
                settings = obj.read_typetree()
                report.update(scenes=settings["scenes"], graphics_apis=settings["m_GraphicsAPIs"],
                              preloaded_plugins=settings["preloadedPlugins"])
            elif kind == "TextAsset" and path.name == "resources.assets":
                asset = obj.read_typetree()
                if asset["m_Name"] == "build_name":
                    report["build_name"] = asset["m_Script"].strip()
            elif kind in ("Shader", "ComputeShader"):
                key, parser = ("shaders", shader) if kind == "Shader" else ("compute", compute)
                report[key].append(dict(file=name, path_id=obj.path_id, **parser(obj.read_typetree())))
        if components:
            report["files"][name]["selected_script_references"] = components
    report["summary"] = summarize(report)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("game", type=Path, nargs="?", default=Path("game"))
    parser.add_argument("--steam-library", type=Path, help="Compare ARM64 exports with nm on macOS")
    args = parser.parse_args()
    print(json.dumps(inspect(args.game, args.steam_library), indent=2, sort_keys=True))
