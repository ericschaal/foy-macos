"""Compile the optional probe and test the lab against a local conversion, without starting Unity."""
from pathlib import Path
import subprocess
import sys
import unittest


HERE = Path(__file__).resolve().parent
SUBSETS = {
    "experiments.renderer.test_camera_fixture": ("ProfileTests",),
    "experiments.renderer.test_companions": ("PermutationTests",),
}


def cases(*, source_only):
    for group in ("player", "renderer"):
        modules = sorted((HERE / group).glob("test_*.py"))
        if not modules:
            raise RuntimeError(f"No {group} experiment tests found")
        for path in modules:
            name = f"experiments.{group}.{path.stem}"
            if source_only and name in SUBSETS:
                yield from (f"{name}.{cls}" for cls in SUBSETS[name])
            else:
                yield name


def main():
    subprocess.run([sys.executable, "-B", HERE / "player/install.py", "--check"], cwd=HERE.parent, check=True)
    suite = unittest.defaultTestLoader.loadTestsFromNames(list(cases(source_only=False)))
    return 0 if unittest.TextTestRunner().run(suite).wasSuccessful() else 1


if __name__ == "__main__":
    raise SystemExit(main())
