#!/usr/bin/env python3
"""M1 preflight for the prototype. Never launch, re-sign or modify the app."""
import argparse
from collections import Counter, defaultdict
from hashlib import sha256
import json
import math
from pathlib import Path
import plistlib
import re
import struct
import subprocess
import sys


MACOS_BASELINE = (11, 0, 0)


def _check_version(value, label, issues):
    if not isinstance(value, str) or not re.fullmatch(r"[1-9][0-9]*(?:\.[0-9]+){0,2}", value):
        issues.append(f"{label} has an unknown macOS deployment target")
        return
    version = tuple(map(int, value.split(".")))
    if version > MACOS_BASELINE:
        issues.append(f"{label} requires macOS {value}, above the 11.0 baseline")


def _deployment(loads, label, issues):
    """Only accept version commands for native macOS in the selected ARM64 slice."""
    versions = []
    for block in re.split(r"^Load command \d+\s*$", loads, flags=re.M):
        cmd = re.search(r"^\s*cmd\s+(LC_BUILD_VERSION|LC_VERSION_MIN_\w+)$", block, re.M)
        if not cmd:
            continue
        if cmd[1] == "LC_BUILD_VERSION":
            target = re.search(r"^\s*platform\s+(\S+)", block, re.M)
            platform = target[1].lower() if target else "unknown"
            version = re.search(r"^\s*minos\s+(\S+)", block, re.M)
        else:
            platform = cmd[1].removeprefix("LC_VERSION_MIN_").lower()
            version = re.search(r"^\s*version\s+(\S+)", block, re.M)
        if platform not in ("1", "macos", "macosx"):
            issues.append(f"{label} has ARM64 platform {platform!r}, expected macOS")
        value = version[1] if version else "unknown"
        _check_version(value, label, issues)
        versions.append(value)
    if not versions:
        issues.append(f"{label} has no ARM64 platform or deployment target")
    elif len(versions) > 1:
        issues.append(f"{label} has ambiguous ARM64 deployment targets")
    return versions[0] if len(versions) == 1 else "unknown"


def binary_audit(bundle, issues):
    root = bundle / "Contents"
    info = plistlib.loads((root / "Info.plist").read_bytes())
    main = root / "MacOS" / info["CFBundleExecutable"]
    minimum = info.get("LSMinimumSystemVersionByArchitecture", {}).get("arm64", info.get("LSMinimumSystemVersion"))
    _check_version(minimum, "Bundle", issues)
    files = []
    for sub in ("MacOS", "Frameworks", "PlugIns", "Helpers"):
        for path in sorted((root / sub).rglob("*")):
            if not path.is_file():
                continue
            with path.open("rb") as stream:
                magic = stream.read(4).hex()
            if magic not in {"cffaedfe", "cefaedfe", "cafebabe", "cafebabf",
                             "feedfacf", "feedface", "bebafeca", "bfbafeca"}:
                continue
            rel = str(path.relative_to(root))
            archs = subprocess.check_output(["lipo", "-archs", path], text=True).split()
            entry = {"path": rel, "slices": archs}
            files.append(entry)
            if "arm64" not in archs:
                issues.append(f"{rel} lacks an arm64 slice")
                continue
            loads = subprocess.check_output(["otool", "-arch", "arm64", "-l", path], text=True)
            entry["deploymentTarget"] = _deployment(loads, rel, issues)
            for dep in re.findall(r"^\s*(?:name|path)\s+(/.*) \(offset [0-9]+\)", loads, re.M):
                if not dep.startswith(("/usr/lib/", "/System/Library/")):
                    issues.append(f"{rel} references a non-system absolute library {dep}")
    if main.parent != root / "MacOS" or not any(root / f["path"] == main for f in files):
        issues.append("Bundle executable is missing or is not a Mach-O file")
    return {"minimumSystemVersion": minimum, "main": main.name, "native": files}


# Direct slots in generated MSL. A full Metal compiler check runs separately.
SLOTS = re.compile(rb"\[\[\s*(buffer|texture|sampler|attribute)\s*\(\s*(\d+)\s*\)")
LIMIT = {"buffer": 31, "texture": 128, "sampler": 16, "attribute": 31}
REVIEW = re.compile(rb"\b(?:atomic_(?:u?long|u?int64_t)|calculate_(?:clamped|unclamped)_lod|"
                    rb"simd_shuffle_(?:up|down)_fill|intersection_function_table|imageblock)\b")


class MetalSources:
    def __init__(self, issues):
        self.issues = issues
        self.peaks = defaultdict(Counter)
        self.review = Counter()
        self.seen = {}

    def add(self, source, stage):
        digest = sha256(source).hexdigest()
        if digest in self.seen:
            return
        self.seen[digest] = stage
        usage = Counter()
        for raw, slot in SLOTS.findall(source):
            kind = raw.decode()
            usage[kind] = max(usage[kind], int(slot) + 1)
        usage["sampler"] += len(re.findall(rb"\bconstexpr\s+sampler\s+", source))
        for kind, span in usage.items():
            self.peaks[stage][kind] = max(self.peaks[stage][kind], span)
            if span > LIMIT[kind]:
                self.issues.append(f"{digest} {kind} span {span} exceeds {LIMIT[kind]}")
        self.review.update(k.decode() for k in set(REVIEW.findall(source)))

    def graphics(self, tree):
        import lz4.block

        platform = tree["platforms"].index(14)
        blob = bytes(tree["compressedBlob"])
        chunks = [lz4.block.decompress(blob[start:start + size], uncompressed_size=full)
                  for start, size, full in zip(tree["offsets"][platform],
                                               tree["compressedLengths"][platform],
                                               tree["decompressedLengths"][platform], strict=True)]
        for i in range(struct.unpack_from("<I", chunks[0])[0]):
            offset, length, chunk = struct.unpack_from("<3I", chunks[0], 4 + 12 * i)
            sub = chunks[chunk][offset:offset+length]
            if len(sub) < 8:
                continue
            program_type = struct.unpack_from("<I", sub, 4)[0]
            if program_type not in (23, 24):
                continue
            # Unity 2022 MSL payload. Offset 48 points to the entry name.
            header = sub.find(struct.pack("<II", 0xF00DCAFE, 48))
            if header < 4:
                raise ValueError("Invalid Metal subprogram header")
            end = header + struct.unpack_from("<I", sub, header-4)[0]
            start = sub.index(b"\0", header+48, end) + 1
            self.add(sub[start:end].rstrip(b"\0"), "vertex" if program_type == 23 else "fragment")

    def report(self):
        return {"distinctSources": Counter(self.seen.values()), "slotSpans": self.peaks,
                "featureReviewCounts": self.review, "apple7Ceilings": LIMIT}


def source_audit(folder, issues):
    mapping = json.loads((folder / "sources.json").read_text())
    scan = MetalSources(issues)
    for digest, stage in mapping.items():
        if not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError(f"Invalid digest {digest}")
        source = (folder / f"{digest}.metal").read_bytes()
        if sha256(source).hexdigest() != digest:
            raise ValueError(f"Stale MSL source for {digest}")
        scan.add(source, stage)
    if not mapping:
        issues.append("Empty source manifest")
    return scan.report()


def kernel_record(obj, tree, variant, name, dest, rows, scan):
    code = bytes(variant["code"])
    header = struct.unpack_from("<3I4H", code)
    dims = variant["threadGroupSize"]
    if (header[:3] != (0xDEADCAFE, 1, 20) or list(header[3:6]) != dims or
            min(dims) <= 0 or math.prod(dims) > 1024):
        raise ValueError(f"Invalid compute metadata on {tree['m_Name']}")
    bindings = {key: {b["name"]: b["bindPoint"] for b in variant[key]}
                for key in ("cbs", "inBuffers", "textures", "outBuffers")}
    bindings["samplers"] = {b["name"]: b["samplerBindPoint"] for b in variant["textures"]
                            if b["samplerBindPoint"] >= 0}
    if dest:
        (dest / f"{len(rows)}.metal").write_bytes(code[20:])
    scan.add(code[20:], "compute")
    rows.append(dict(asset=tree["m_Name"], path_id=obj.path_id, kernel=name,
                     thread_group=dims, entry="computeMain", bindings=bindings,
                     sha256=sha256(code[20:]).hexdigest()))


def extract_kernel(obj, tree, dest, rows, scan):
    native = [v for v in tree["variants"] if v["targetRenderer"] == 16]
    d3d = [v for v in tree["variants"] if v["targetRenderer"] == 2]
    if not native:
        raise ValueError(f"{tree['m_Name']} has no Metal variant")
    for src, dst in zip(d3d, native, strict=True):
        for a, b in zip(src["kernels"], dst["kernels"], strict=True):
            if any(a[k] != b[k] for k in a if k != "uniqueVariants"):
                raise ValueError(f"Changed kernel map on {tree['m_Name']}")
            for original, compiled in zip(a["uniqueVariants"], b["uniqueVariants"], strict=True):
                if compiled["threadGroupSize"] != original["threadGroupSize"]:
                    raise ValueError(f"Changed thread group on {tree['m_Name']}")
                kernel_record(obj, tree, compiled, b["name"], dest, rows, scan)


def engine_audit(resources, dest, issues):
    """macOS looks for the default resource file outside the game's Data directory."""
    import UnityPy
    path = resources / "unity default resources"
    if not path.is_file():
        issues.append(f"Missing Mac player resource file {path}")
        return None
    env = UnityPy.load(str(path))
    if env.file.target_platform != 2:
        issues.append("Expected the macOS player default resources")
    shaders, rows = {}, []
    scan = MetalSources(issues)
    if dest:
        dest.mkdir(mode=0o700)
    for obj in env.objects:
        if obj.type.name == "Shader":
            tree = obj.read_typetree()
            scan.graphics(tree)
            shaders[obj.path_id] = tree["m_ParsedForm"]["m_Name"]
        if obj.type.name == "ComputeShader":
            tree = obj.read_typetree()
            for variant in tree["variants"]:
                if variant["targetRenderer"] == 16:
                    for kernel in variant["kernels"]:
                        for item in kernel["uniqueVariants"]:
                            kernel_record(obj, tree, item, kernel["name"], dest, rows, scan)
    if not shaders or not rows:
        issues.append("Incomplete Mac player default shaders")
    if dest:
        (dest / "programs.json").write_text(json.dumps(rows, indent=2))
    return {"unityVersion": env.file.unity_version, "shaders": shaders,
            "packedMSL": scan.report(), "metalComputePrograms": len(rows)}


def asset_audit(root, dest, issues, native=True):
    import UnityPy
    from UnityPy.enums import TextureFormat
    from UnityPy.enums.GraphicsFormat import GraphicsFormat
    if __package__:
        from . import gpui
    else:
        import gpui

    if dest:
        dest.mkdir(mode=0o700, parents=True)
    rows = []
    kinds, maxima, formats = Counter(), defaultdict(Counter), Counter()
    streamable, nonstreamable = 0, 0
    quality = {}
    instancer = gpui.inspect(root, native=native)
    if native and not instancer["compatible"]:
        issues.append("GPU Instancer dispatch does not match the compiled thread groups")
    scan = MetalSources(issues)
    unconverted = []
    paths = [root / "globalgamemanagers", *sorted(root.glob("*.assets")),
             *sorted(p for p in root.glob("level*") if p.name[5:].isdigit())]
    if native:
        paths.append(root / "Resources" / "unity_builtin_extra")
    for path in paths:
        env = UnityPy.load(str(path))
        for obj in env.objects:
            kind = obj.type.name
            if kind == "QualitySettings":
                for setting in obj.read_typetree()["m_QualitySettings"]:
                    quality[setting["name"]] = {key: setting[key] for key in (
                        "streamingMipmapsActive", "streamingMipmapsMemoryBudget",
                        "asyncUploadBufferSize", "asyncUploadPersistentBuffer")}
            if kind == "Shader" and native:
                tree = obj.read_typetree()
                if 14 in tree["platforms"]:
                    scan.graphics(tree)
                else:
                    name = tree["m_ParsedForm"]["m_Name"]
                    unconverted.append(name)
                    issues.append(f"Shader without a Metal platform table: {name}")
            if kind == "ComputeShader" and native:
                extract_kernel(obj, obj.read_typetree(), dest, rows, scan)
            if kind not in {"Texture2D", "Texture2DArray", "Cubemap", "Texture3D", "CubemapArray", "RenderTexture"}:
                continue
            t = obj.read_typetree()
            kinds[kind] += 1
            width, height = t["m_Width"], t["m_Height"]
            depth = t.get("m_Depth", t.get("m_VolumeDepth", 1))
            for axis, value in (("width", width), ("height", height), ("depth", depth)):
                maxima[kind][axis] = max(maxima[kind][axis], value)
            limit = 2048 if kind == "Texture3D" or t.get("m_Dimension") == 3 else 16384
            if width > limit or height > limit or depth > 2048:
                issues.append(f"{path.name} {obj.path_id} oversized {kind} {width}x{height}x{depth}")
            code = t.get("m_TextureFormat", t.get("m_Format", t.get("m_ColorFormat")))
            enum = TextureFormat if "m_TextureFormat" in t else GraphicsFormat
            try:
                name = enum(code).name
            except ValueError:
                name = f"{enum.__name__}({code})"
            formats[name] += 1
            if kind == "Texture2D":
                if t.get("m_StreamingMipmaps"):
                    streamable += 1
                else:
                    nonstreamable += 1
    if native and not rows:
        issues.append("No Metal compute records in app")
    if dest:
        (dest / "programs.json").write_text(json.dumps(rows, indent=2))
    return {"quality": quality, "gpuInstancer": instancer, "textureCount": kinds, "textureMaxima": maxima,
            "packedMSL": scan.report() if native else None, "graphicsWithoutMetal": unconverted,
            "textureFormats": formats, "mipStreaming2D": {"enabled": streamable, "disabled": nonstreamable},
            "metalComputePrograms": len(rows) if native else None}


def check_result(folder, hardware):
    """Keep the release receipt small and distinguish static from device evidence."""
    def load(name):
        return json.loads((folder / f"{name}.json").read_text())

    app = load("app")
    if app["issues"]:
        raise ValueError("Bundle preflight failed")
    assets = app["assets"]
    counts = {"pipelines": assets["metalComputePrograms"], "engine": app["engine"]["metalComputePrograms"]}
    result = dict(passed=True, mode="hardware" if hardware else "static", bundle=app["bundle"],
                  assets=dict(metalComputePrograms=counts["pipelines"], engineComputePrograms=counts["engine"],
                              packedMSL=assets["packedMSL"], metalThreads=assets["gpuInstancer"]["metal_threads"]),
                  hardware=None)
    if not hardware:
        return result
    gpu = load("pipelines")
    device = {k: gpu[k] for k in ("device", "physicalM1", "msl", "apple7OrLater", "bcCompression",
                                  "unifiedMemory", "systemMemoryBytes")}
    if not gpu["apple7OrLater"] or not gpu["bcCompression"] or gpu["msl"] != "2.3":
        raise ValueError("Expected Apple GPU family 7 or later with BC texture support and MSL 2.3")
    for name in (*counts, "dispatch", "crest", "fft"):
        report = gpu if name == "pipelines" else load(name)
        if report["device"] != gpu["device"] or report["msl"] != gpu["msl"] or not report["passed"]:
            raise ValueError(f"{name} did not run on the expected Metal device")
        if name in counts:
            if report["passed"] != report["total"] or report["total"] != counts[name]:
                raise ValueError(f"Incomplete {name} compute check")
            device[name] = dict(passed=report["passed"], observedMaxima=report["observedMaxima"])
        elif name == "dispatch":
            device["dispatchTests"] = len(report["passed"])
        else:
            rows = report["passed"]
            device[name] = dict(vectors=sum(row["vectors"] for row in rows),
                                maxAbsError=max(row["maxAbsError"] for row in rows))
    result["hardware"] = device
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--app", type=Path, help="macOS prototype")
    group.add_argument("--windows", type=Path, help="Original Windows data directory, metadata only")
    parser.add_argument("--sources", type=Path, help="graphics/stage.py's MSL directory")
    parser.add_argument("--extract", type=Path, help="New directory for --app compute test files")
    args = parser.parse_args()
    if not (args.app or args.windows or args.sources) or args.extract and not args.app:
        parser.error("Choose --app, --windows or --sources. --extract needs --app.")
    if args.app and args.extract and args.extract.resolve().is_relative_to(args.app.resolve()):
        parser.error("Use a scratch directory outside the signed app")
    issues = []
    report = {"issues": issues}
    if args.app:
        report["bundle"] = binary_audit(args.app, issues)
        resources = args.app / "Contents/Resources"
        report["assets"] = asset_audit(resources / "Data", args.extract, issues)
        report["engine"] = engine_audit(resources, args.extract / "engine" if args.extract else None, issues)
    if args.windows:
        report["assets"] = asset_audit(args.windows, None, issues, native=False)
    if args.sources:
        report["msl"] = source_audit(args.sources, issues)
    print(json.dumps(report, indent=2, sort_keys=True))
    for issue in issues:
        print(issue, file=sys.stderr)
    return bool(issues)


if __name__ == "__main__":
    raise SystemExit(main())
