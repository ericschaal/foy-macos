"""Stage MetalPort compute conversion in memory. Run check_metal on the output separately."""
import argparse
import json
import re
import sys
from pathlib import Path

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


def stage(obj, source, converter):
    # Collect the exact serialized payloads through the fork's validation interface.
    pending = []
    converted = converter.convert(source, validate=pending.extend)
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
    parser.add_argument("out", type=Path, help="New directory for temporary output")
    parser.add_argument("--data", type=Path, default=Path("game/Survival Fountain of Youth_Data"))
    args = parser.parse_args()
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "vendor/metalport/tools"))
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
                variants = stage(obj, tree, converter)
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
