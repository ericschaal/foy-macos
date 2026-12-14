"""Stage MetalPort compute conversion in memory. Run check_metal on the output separately."""
import argparse
import json
import re
import struct
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

import UnityPy
from UnityPy.helpers import TypeTreeHelper
from UnityPy.streams import EndianBinaryReader, EndianBinaryWriter


def round_trip(obj, tree):
    node = obj._get_typetree_node()
    writer = EndianBinaryWriter(endian=obj.reader.endian)
    TypeTreeHelper.write_typetree(tree, node, writer, obj.assets_file)
    reader = EndianBinaryReader(writer.bytes, endian=obj.reader.endian)
    return TypeTreeHelper.read_typetree(node, reader, byte_size=len(writer.bytes),
                                        assetsfile=obj.assets_file)


def recover_counters(dxbc, rdef):
    """Reclassify structured UAVs whose DXBC instructions use the hidden counter."""
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "kernel.dxbc"
        path.write_bytes(dxbc)
        asm = subprocess.check_output(["dxbc_disasm", path], text=True, timeout=15)
    counters = set()
    for line in asm.splitlines():
        if re.search(r"\bimm_atomic_(alloc|consume)\b", line):
            slot = re.search(r",\s*u(\d+)\s*$", line)
            if not slot:
                raise ValueError("unexpected counter operand")
            counters.add(int(slot[1]))
    if not counters:
        return dxbc
    data = bytearray(rdef.dxbc_info(dxbc)[3][b"RDEF"])
    count, start = struct.unpack_from("<II", data, 8)
    for i in range(count):
        offset = start + i * 32  # Shader Model 5.0 resource binding
        _, kind, _, _, _, slot, _, _ = struct.unpack_from("<8I", data, offset)
        if kind == 6 and slot in counters:  # RWStructuredBuffer with counter
            struct.pack_into("<I", data, offset + 4, 11)
            counters.remove(slot)
    if counters:
        raise ValueError(f"unmatched counter UAV slots {sorted(counters)}")
    return rdef.with_rdef(dxbc, data)


def stage(obj, source, converter, baseline):
    # Separate the external compiler from GPU access. Only the exact bytes
    # read back from serialized objects go to our independent Metal checker.
    pending = []
    original_dxbc = converter.C.fixed_dxbc

    def fixed(variant, descriptor):
        dxbc = original_dxbc(variant, descriptor)
        return dxbc if baseline else recover_counters(dxbc, converter.C.R)

    with patch.object(converter, "require_valid", pending.extend), patch.object(converter.C, "fixed_dxbc", fixed):
        converted = converter.convert(source)
    result = round_trip(obj, converted)
    converter.info(result)
    before = list(converter.descriptors(source))
    after = list(converter.descriptors(result, converter.C.METAL_RENDERER))
    rows = []
    for old, new, expected in zip(before, after, pending, strict=True):
        vi, ki, layout, index, original = old
        out_vi, out_ki, out_layout, out_index, metal = new
        src_kernel = source["variants"][vi]["kernels"][ki]
        dst_kernel = result["variants"][out_vi]["kernels"][out_ki]
        if (ki, layout, index) != (out_ki, out_layout, out_index) or any(
                src_kernel[k] != dst_kernel[k] for k in src_kernel if k != layout):
            raise ValueError("kernel mapping changed")
        if original["threadGroupSize"] != metal["threadGroupSize"] or bytes(metal["code"][20:]) != expected:
            raise ValueError("thread dimensions or packed source changed")
        counters = []
        for binding in metal["outBuffers"]:
            value = binding["bindPoint"]
            if value >> 16:
                slot = (value >> 16) - 1
                name = binding["name"]
                if not re.search(rf"\b{re.escape(name)}_counter\s*\[\[\s*buffer\({slot}\)", expected.decode()):
                    raise ValueError("counter metadata differs from Metal source")
                counters.append(dict(name=name, buffer=value & 65535, counter=slot))
        rows.append((dict(kernel=src_kernel["name"], kernel_index=ki, variant=index, counters=counters,
                          thread_group=metal["threadGroupSize"], entry="computeMain"), expected))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("metalport", type=Path, help="Local MetalPort checkout")
    parser.add_argument("out", type=Path, help="New directory for temporary output")
    parser.add_argument("--data", type=Path, default=Path("game/Survival Fountain of Youth_Data"))
    parser.add_argument("--baseline", action="store_true", help="Use upstream RDEF unchanged")
    args = parser.parse_args()
    sys.path.insert(0, str(args.metalport.resolve() / "tools"))
    import compute_support as converter

    args.out.mkdir(mode=0o700)
    rows, failures = [], []
    for path in sorted(args.data.glob("*.assets")):
        env = UnityPy.load(str(path))
        for obj in env.objects:
            if obj.type.name != "ComputeShader":
                continue
            tree = obj.read_typetree()
            name = tree["m_Name"]
            meta = dict(asset=name, file=path.name, path_id=obj.path_id)
            try:
                variants = stage(obj, tree, converter, args.baseline)
            except (ValueError, KeyError, TypeError, IndexError) as error:
                failures.append(dict(**meta, error=str(error)[:200]))
                continue
            for row, msl in variants:
                (args.out / f"{len(rows)}.metal").write_bytes(msl)
                rows.append(dict(**meta, **row))
    (args.out / "programs.json").write_text(json.dumps(rows, indent=2))
    (args.out / "issues.json").write_text(json.dumps(failures, indent=2))
    print(f"{len(rows)} records staged for compilation, {len(failures)} assets failed conversion")
    if not rows or failures:
        sys.exit(1)


if __name__ == "__main__":
    main()
