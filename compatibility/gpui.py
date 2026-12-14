"""Use GPU Instancer's serialized custom dispatch settings in a private Mac copy."""
from collections import Counter
from hashlib import file_digest, sha256
from pathlib import Path
import struct

import UnityPy
from UnityPy.helpers import TypeTreeHelper
from UnityPy.streams import EndianBinaryWriter


ROOT = Path(__file__).resolve().parents[1]
SETTINGS = 77514
ORIGINAL = "1684207e593295e198ebfb80dd60784f7db39c4991f9aa0d9fe02d9575c77352"
PATCHED = "769a7b399cd5f229585e6b9a403a78295bcbe2787ea2809161e2c352c46e4318"
SHADERS = "49e58e7b376f16e0bfd6b9990bf9ce7cd465c2c719d0cdf871ffbf073dc9c17d"
ASSEMBLY = "c3476639aace7d1896ced78cbb549731f071cef914fa460477641bb50fb536ab"
# Unity serializes the bool with 4-byte alignment, followed by three enum fields.
# hasCustomRenderingSettings, platform Metal, default matrix mode, x512
OVERRIDE = struct.pack("<4i", 1, 2, 0, 3)
OFFSET = 0x110
GPUI_IDS = (8814, 8816, 8820, 8826, 8828, 8829, 8831, 8833, 8834, 8845, 8846, 8847)


def require(ok, message):
    if not ok:
        raise ValueError(f"GPU Instancer: {message}")


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def group_size(pid, name, threads):
    """Mirror SetPlatformDependentVariables and the dispatch axes used by the DLL."""
    side = {256: 16, 512: 16}[threads]
    if name == "CSInstancedComputeBufferSetDataSingleKernel":
        return (1, 1, 1)
    if pid in (8829, 8846):  # Billboard and texture utilities
        return (side, side, 1)
    if pid == 8816:  # Grass dispatches along X and Z
        return (side, 1, side)
    return (threads, 1, 1)


def inspect_shaders(file):
    """Reconstruct the original DXBC-only objects and verify every converted group."""
    original = sha256()
    sizes = Counter()
    mismatches = 0
    for pid in GPUI_IDS:
        obj = file.objects[pid]
        require(obj.type.name == "ComputeShader", f"missing compute object {pid}")
        tree = obj.read_typetree()
        require([v["targetRenderer"] for v in tree["variants"]] == [2, 16],
                f"expected D3D11 and Metal variants on {pid}")
        windows, mac = tree["variants"]
        writer = EndianBinaryWriter(endian=obj.reader.endian)
        TypeTreeHelper.write_typetree({**tree, "variants": [windows]},
                                      obj._get_typetree_node(), writer, file)
        original.update(struct.pack("<II", pid, len(writer.bytes)))
        original.update(writer.bytes)
        for src, dst in zip(windows["kernels"], mac["kernels"], strict=True):
            name = src["name"]
            require(dst["name"] == name, f"changed kernel on {pid}")
            expected = group_size(pid, name, 512)
            for dx, msl in zip(src["uniqueVariants"], dst["uniqueVariants"], strict=True):
                header = struct.unpack_from("<3I4H", bytes(msl["code"]))
                require(header[:3] == (0xDEADCAFE, 1, 20) and header[3:6] == expected
                        and tuple(dx["threadGroupSize"]) == tuple(msl["threadGroupSize"]) == expected,
                        f"wrong group size for {pid} {name}")
                sizes["x".join(map(str, expected))] += 1
                mismatches += group_size(pid, name, 256) != expected
    require(original.hexdigest() == SHADERS, "original shader hash mismatch")
    return {"original_shader_sha256": original.hexdigest(), "groups": dict(sizes),
            "stock_metal_mismatches": mismatches}


def settings(file):
    obj = file.objects[SETTINGS]
    raw = obj.get_raw_data()
    require(obj.type.name == "MonoBehaviour" and len(raw) == OFFSET + 16,
            "unexpected settings layout")
    digest = sha256(raw).hexdigest()
    require(digest in (ORIGINAL, PATCHED), "settings object hash mismatch")
    require(struct.unpack_from("<iq", raw, 16) == (1, 2150)
            and file.externals[0].name == "globalgamemanagers.assets", "wrong settings script")
    # Awake calls SetDefultBindings(), recreating the preset list. Only the
    # separate custom override survives and takes priority in both getters.
    require(struct.unpack_from("<3i", raw, 0xbc + 2 * 12) == (2, 0, 2), "unexpected Metal preset")
    enabled, platform, mode, count = struct.unpack_from("<4i", raw, OFFSET)
    return {"settings_id": SETTINGS, "settings_sha256": digest, "custom": bool(enabled),
            "metal_threads": (64 << count) if enabled else 256,
            "matrix_mode": mode, "platform": platform if enabled else 2}


def patch(path):
    """Patch one private resources.assets clone after all shader conversion."""
    path = Path(path)
    require(not path.is_symlink() and path.is_file() and path.stat().st_nlink == 1,
            "expected a private, regular file")
    for protected in (ROOT / "game", ROOT / ".build/graphics", ROOT / "out"):
        require(not path.resolve().is_relative_to(protected.resolve()), "expected a private assembly copy")
    assembly = path.parent / "Managed/GPUInstancer.dll"
    if assembly.exists():
        require(digest(assembly) == ASSEMBLY, "unexpected managed assembly")
    file = UnityPy.load(str(path)).file
    before = settings(file)
    require(not before["custom"], "settings already patched")
    report = inspect_shaders(file)
    obj = file.objects[SETTINGS]
    original = obj.get_raw_data()
    edited = original[:OFFSET] + OVERRIDE
    require(sha256(edited).hexdigest() == PATCHED, "unexpected edited object")
    with path.open("r+b") as stream:
        stream.seek(obj.byte_start)
        require(stream.read(obj.byte_size) == original, "object changed before update")
        stream.seek(obj.byte_start + OFFSET)
        stream.write(OVERRIDE)
        stream.seek(obj.byte_start)
        require(stream.read(obj.byte_size) == edited, "settings readback failed")
    after = settings(UnityPy.load(str(path)).file)
    require(after["custom"] and after["metal_threads"] == 512, "custom dispatch inactive")
    return {**report, **after, "original_settings_sha256": before["settings_sha256"],
            "sha256": digest(path)}
