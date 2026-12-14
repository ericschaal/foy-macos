"""Translate the game's compute programs or sampled graphics stages to MSL."""
import argparse
from collections import Counter
import hashlib
import json
import math
from pathlib import Path
import re
import struct
import subprocess

import lz4.block
import UnityPy


def check_group(spv, group):
    """Resolve the fixed SPIR-V LocalSizeId dimensions independently of Unity."""
    dis = subprocess.check_output(["spirv-dis", "--raw-id", spv], text=True)
    sizes = re.findall(r"OpExecutionModeId %\d+ LocalSizeId (%\d+) (%\d+) (%\d+)", dis)
    constants = dict(re.findall(r"(%\d+) = OpConstant %\d+ (\d+)\b", dis))
    if len(sizes) != 1 or [int(constants.get(i, 0)) for i in sizes[0]] != group:
        raise ValueError(f"{spv}: unexpected thread group, Unity reports {group}")


def graphics_samples(root):
    """First vertex and fragment entries for six named shaders in this build."""
    inventory = json.loads(Path(__file__).with_name("build-inventory.json").read_text())
    for name in ("UI/Default", "Nature/SpeedTree8", "GPUInstancer/Islander/Vegetation V2",
                 "Crest/Ocean", "MegaSplat/Terrain", "Standard (Specular setup)"):
        entry = next(s for s in inventory["shaders"] if s["name"] == name)
        obj = UnityPy.load(str(root / entry["file"])).file.objects[entry["path_id"]]
        tree = obj.read_typetree()
        if tree["m_ParsedForm"]["m_Name"] != name or tree["platforms"] != [4]:
            raise ValueError(f"Inventory mismatch for {name}")
        chunks = [lz4.block.decompress(bytes(tree["compressedBlob"][start:start+size]),
                                       uncompressed_size=full)
                  for start, size, full in zip(tree["offsets"][0], tree["compressedLengths"][0],
                                              tree["decompressedLengths"][0], strict=True)]
        for stage in ("Vertex", "Fragment"):
            index = next(item["m_BlobIndex"] for sub in tree["m_ParsedForm"]["m_SubShaders"]
                         for p in sub["m_Passes"] for group in p["prog"+stage]["m_PlayerSubPrograms"]
                         for item in group)
            offset, length, chunk = struct.unpack_from("<III", chunks[0], 4 + 12 * index)
            payload = chunks[chunk][offset:offset+length]
            start = payload.index(b"DXBC")
            size = struct.unpack_from("<I", payload, start + 24)[0]
            code = payload[start:start+size]
            if len(code) != size:
                raise ValueError(f"Truncated program for {name}")
            yield dict(file=entry["file"], path_id=obj.path_id, asset=name,
                       stage=stage, blob=index, sha256=hashlib.sha256(code).hexdigest()), code


def programs(root):
    for path in sorted(root.glob("*.assets")):
        env = UnityPy.load(str(path))
        for obj in env.objects:
            if obj.type.name != "ComputeShader":
                continue
            tree = obj.read_typetree()
            for target in tree["variants"]:
                if target["targetRenderer"] != 2:
                    continue
                for index, kernel in enumerate(target["kernels"]):
                    for variant, program in enumerate(kernel["uniqueVariants"]):
                        code = bytes(program["code"])
                        yield dict(file=path.name, path_id=obj.path_id, asset=tree["m_Name"],
                                   kernel=kernel["name"], kernel_index=index, variant=variant,
                                   thread_group=program["threadGroupSize"],
                                   sha256=hashlib.sha256(code).hexdigest()), code


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="New local scratch directory")
    parser.add_argument("--data", type=Path, default=Path("game/Survival Fountain of Youth_Data"))
    parser.add_argument("--baseline", action="store_true", help="Leave generated MSL unchanged")
    parser.add_argument("--graphics", action="store_true", help="Sample six graphics shaders instead")
    args = parser.parse_args()
    if not (args.data / "resources.assets").is_file():
        parser.error("Pass the game's Unity data folder with --data")
    args.out.mkdir(mode=0o700)
    rows = []
    inputs = graphics_samples if args.graphics else programs
    for row, code in inputs(args.data):
        prefix = args.out / str(len(rows))
        dxbc, spv, msl = (prefix.with_suffix(ext) for ext in (".dxbc", ".spv", ".metal"))
        dxbc.write_bytes(code)
        row["id"] = len(rows)
        rows.append(row)
        for step, cmd in [
                ("translate", ["dxbc_compiler", dxbc, "--spv", spv]),
                ("validate", ["spirv-val", spv]),
                ("msl", ["spirv-cross", spv, "--msl", "--msl-version", "20300", "--output", msl])]:
            result = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
            if result.returncode:
                row["failed"] = step
                prefix.with_suffix(".log").write_text(result.stderr + result.stdout)
                break
        else:
            if args.graphics:
                if row["stage"].lower() + " " not in msl.read_text():
                    row["failed"] = "missing stage"
                continue
            check_group(spv, row["thread_group"])
            source = msl.read_text()
            if "kernel void" not in source:
                row["failed"] = "missing kernel"
            # The pinned SPIRV-Cross emits this stride with no gl_WorkGroupSize
            # declaration when initializing shared memory in some kernels.
            stride = "gl_WorkGroupSize.x * gl_WorkGroupSize.y * gl_WorkGroupSize.z"
            if not args.baseline and stride in source and "uint3 gl_WorkGroupSize" not in source:
                row["stride_fixes"] = source.count(stride)
                msl.write_text(source.replace(stride, f"{math.prod(row['thread_group'])}u"))
    if not rows:
        parser.error("No D3D11 programs found")
    (args.out / "programs.json").write_text(json.dumps(rows, indent=2) + "\n")
    print(Counter(r.get("failed", "MSL generated") for r in rows))


if __name__ == "__main__":
    main()
