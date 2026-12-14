#!/bin/sh
# Build the local native player. This command never starts the game or signs in.
set -eu
cd "$(dirname "$0")"
if [ "$(uname -sm)" != "Darwin arm64" ]; then
    echo "Use a native Apple silicon shell on macOS." >&2
    exit 2
fi
if [ ! -f "game/Survival Fountain of Youth_Data/globalgamemanagers" ]; then
    echo "Expected the original Windows installation under game/." >&2
    exit 2
fi
for tool in dotnet cmake git clang xcrun; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }
done
export SDKROOT="${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}"
export PYTHONDONTWRITEBYTECODE=1
if [ -z "${PYTHON:-}" ]; then
    PYTHON="$PWD/.build/venv/bin/python"
    if [ ! -x "$PYTHON" ]; then python3.13 -m venv .build/venv; fi
    "$PYTHON" -m pip install --disable-pip-version-check -r requirements.txt
fi
export PYTHON
export PATH="$(dirname "$PYTHON"):$PATH"
"$PYTHON" - <<'PY'
from importlib.metadata import version
from pathlib import Path
import platform
if platform.machine() != "arm64":
    raise SystemExit("Use an ARM64 Python interpreter")
for line in Path("requirements.txt").read_text().splitlines():
    if not line or line.startswith("#"):
        continue
    package, required = line.split("==")
    if version(package) != required:
        raise SystemExit(f"Install the version listed in requirements.txt for {package}")
PY
"$PYTHON" runtime.py
"$PYTHON" steam/build.py
"$PYTHON" text/build.py
"$PYTHON" -m input.build
sh graphics/build.sh
"$PYTHON" -m unittest compatibility.test_mesh_access compatibility.test_managed_mesh \
    compatibility.test_gpui diagnostics.test_lobby diagnostics.test_host diagnostics.test_crossplay renderer.test_check \
    diagnostics.test_flicker diagnostics.test_pan diagnostics.test_performance diagnostics.test_shimmer \
    diagnostics.test_shadow_trace diagnostics.test_cascade_edge test_mac_settings input.test_build \
    renderer.test_camera_fixture renderer.test_companions renderer.test_daylight renderer.test_water text.test_build
"$PYTHON" assemble.py
"$PYTHON" -m diagnostics.crossplay
sh compatibility/check.sh
