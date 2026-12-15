"""Run offline regressions from a checkout or an unpacked git archive.

Use CPython 3.13 with the dependencies in checksums/python-macos-arm64.txt
already installed. Run `python -B tools/test_source.py [-v]`. The suite needs
a writable temporary directory, symlinks and hard links, /bin/sh and dirname. It uses no
game installation, build cache, Git, compiler, GPU, Steam or network.
"""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]

# The package tests require compiled assemblies. Other mixed suites have
# fixture-only classes alongside checks of a supplied game or converted app.
SUBSETS = {
    "test_assembly": (),
    "input.test_build": (),
    "text.test_build": (),
    "postprocessing.test_build": (),
    "compatibility.test_gpui": ("DispatchPlanning",),
    "compatibility.test_managed_mesh": ("StartupCalls", "References"),
    "compatibility.test_mesh_access": ("ConsumerTests",),
}

# Keep the compiler-free shader checks independent of native tool discovery.
METALPORT = (
    "test_compute", "test_counter_reflection", "test_typed_texture", "test_translation_cache.CacheRecords",
    "test_dxbc_rdef.BufferReflection", "test_dxbc_rdef.TextureReflection",
    "test_inline_samplers.SamplerReflectionTests", "test_metal_points.PointMetadataTests",
    "test_capabilities.CapabilityTests.test_equivalent_layer_route_keeps_shared_fragment",
    "test_capabilities.CapabilityTests.test_missing_layer_or_unrelated_pass_cannot_replace_geometry",
    "test_layout.LayoutTests.test_native_buffers_keep_their_layout",
    "test_layout.LayoutTests.test_separate_slots_and_full_vector_write_footprint",
    "test_layout.LayoutTests.test_shared_fields_move_to_variant_tables_before_allocation",
    "test_layout.LayoutTests.test_incompatible_program_reuse_is_rejected_without_mutating_the_tree",
    "test_layout.LayoutTests.test_duplicate_slot_is_rejected",
    "test_point_storage.StorageTests.test_move_only_the_store_and_its_inputs",
    "test_point_storage.StorageTests.test_reject_ambiguous_or_nonrepeatable_operations",
    "test_volume_blit.VolumeBlitTests",
)


def load_tests(loader, tests, pattern):
    """Resolve the build suite inside the isolated unittest process."""
    from converter.pipeline import TESTS

    names = []
    for module in dict.fromkeys((*TESTS, "graphics.test_cache")):
        if module in SUBSETS:
            names.extend(module + "." + cls for cls in SUBSETS[module])
        else:
            names.append(module)
    names.extend("vendor.metalport.tests." + case for case in METALPORT)
    if (ROOT / "experiments/check.py").is_file():
        from experiments.check import cases
        names.extend(cases(source_only=True))
    return loader.loadTestsFromNames(names)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-v", "--verbose", action="store_true")
    parser.add_argument("--experiments", action="store_true", help="Also test the optional player and viewer")
    args = parser.parse_args(argv)
    if args.experiments and not (ROOT / "experiments/check.py").is_file():
        parser.error("--experiments needs the full developer checkout")

    # Some fixtures write scratch relative to __file__. Isolate both those
    # writes and automatic discovery of private inputs, even in a built tree.
    with tempfile.TemporaryDirectory(prefix="foy-source-") as work:
        root = Path(work) / "sources"
        patterns = (
            "*.py", "compatibility/*.py", "converter/*.py", "diagnostics/*.py",
            "graphics/*.py", "input/*.py", "postprocessing/*.py", "steam/*.py",
            "text/*.py", "tools/test_source.py", "vendor/metalport/**/*.py", "compatibility/check.sh",
            "checksums/*.json", "checksums/*.txt", "requirements.txt",
        )
        if args.experiments:
            patterns += ("experiments/check.py", "experiments/player/*.py", "experiments/renderer/*.py",
                         "experiments/renderer/Navigation.cs", "tools/compile_fixture.py")
        for pattern in patterns:
            for path in ROOT.glob(pattern):
                if path.resolve() != path or not path.is_file():
                    continue
                dest = root / path.relative_to(ROOT)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(path, dest)
        env = dict(PATH=os.defpath, HOME=work, TMPDIR=work, FOY_OFFLINE="1",
                   PYTHONDONTWRITEBYTECODE="1")
        flags = ["-v"] if args.verbose else []
        return subprocess.call([sys.executable, "-B", "-m", "unittest", "-b", *flags, "tools.test_source"],
                               cwd=root, env=env)


if __name__ == "__main__":
    raise SystemExit(main())
