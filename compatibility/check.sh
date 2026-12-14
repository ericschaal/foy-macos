#!/bin/sh
# Audit the assembled game and optionally test Metal kernels without launching Unity.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
mode=hardware
if [ "${1:-}" = --static ]; then
    mode=static
    shift
fi
if [ "$#" -gt 1 ] || [ "${1:-}" = --help ]; then
    echo "Usage: compatibility/check.sh [--static] [path-to-app]" >&2
    [ "${1:-}" = --help ] && exit 0
    exit 2
fi
app=${1:-"$root/out/Survival Fountain of Youth.app"}
if [ ! -f "$app/Contents/Info.plist" ]; then
    echo "Build the game first or pass the path to its .app." >&2
    exit 2
fi
if [ -z "${PYTHON:-}" ]; then
    PYTHON="$root/.build/venv/bin/python"
    if [ ! -x "$PYTHON" ]; then PYTHON=python3; fi
fi
run=$("$PYTHON" -B - "$root/.build/compatibility" "$app" "${FOY_CHECK_DIR:-}" <<'PY'
import sys
import tempfile
from pathlib import Path

default, app, custom = sys.argv[1:]
dest = Path(custom or default).resolve()
if any(p.exists() and p.samefile(app) for p in (dest, *dest.parents)):
    raise SystemExit("Use an evidence directory outside the app")
try:
    dest.mkdir(mode=0o700, parents=True, exist_ok=not custom)
except FileExistsError:
    raise SystemExit("FOY_CHECK_DIR must point to a new directory")
print(dest if custom else tempfile.mkdtemp(prefix="check.", dir=dest))
PY
)
echo "Writing local evidence to $run"
set -- --app "$app"
if [ "$mode" = hardware ]; then set -- "$@" --extract "$run/compute"; fi
"$PYTHON" -B "$root/compatibility/audit.py" "$@" > "$run/app.json"
if [ "$mode" = hardware ]; then
    export SDKROOT="${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}"
    for target in metal_audit dispatch crest fft; do
        clang++ -std=c++17 -arch arm64 -mcpu=apple-m1 -mmacosx-version-min=11.0 \
            -fobjc-arc -framework Metal -framework Foundation \
            "$root/compatibility/$target.mm" -o "$run/$target"
    done
    "$run/metal_audit" "$run/compute" > "$run/pipelines.json"
    "$run/metal_audit" "$run/compute/engine" > "$run/engine.json"
    "$run/dispatch" "$run/compute" > "$run/dispatch.json"
    "$run/crest" "$run/compute" > "$run/crest.json"
    "$run/fft" "$run/compute" > "$run/fft.json"
fi
"$PYTHON" -B - "$root/compatibility" "$run" "$mode" <<'PY'
import json
from pathlib import Path
import sys

sys.path.insert(0, sys.argv[1])
from audit import check_result

run = Path(sys.argv[2])
result = check_result(run, sys.argv[3] == "hardware")
print(f"{len(result['bundle']['native'])} native binaries include ARM64 and target macOS 11.0 or earlier")
gpu = result["hardware"]
if gpu:
    for kind, label in (("pipelines", "game"), ("engine", "Unity")):
        print(f"{gpu['device']} compiled {gpu[kind]['passed']} {label} compute pipelines under MSL 2.3")
        print("Maximum resources", gpu[kind]["observedMaxima"])
    print(f"GPU Instancer uses {result['assets']['metalThreads']} threads "
          f"and passed {gpu['dispatchTests']} dispatch tests")
    for name in ("crest", "fft"):
        row = gpu[name]
        print(f"{name} passed for {row['vectors']} vectors, maximum absolute error {row['maxAbsError']:.6g}")
    if not gpu["physicalM1"]:
        print("Physical M1 verification is still outstanding.")
else:
    print("Static checks only. GPU tests were skipped.")
print("This test did not launch the game, render a scene, or join a room.")
(run / "result.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
PY
