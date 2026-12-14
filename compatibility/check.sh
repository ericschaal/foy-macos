#!/bin/sh
# Audit an assembled prototype and test its extracted Metal kernels without launching Unity.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
app=${1:-"$root/out/Survival Fountain of Youth.app"}
if [ ! -f "$app/Contents/Info.plist" ]; then
    echo "Build the app first or pass the absolute path to the .app." >&2
    exit 2
fi
work="$root/.build/compatibility"
mkdir -p "$work"
run=$(mktemp -d "$work/check.XXXXXXXX")
echo "Writing local evidence to $run"
export SDKROOT="${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}"
if [ -z "${PYTHON:-}" ]; then
    PYTHON="$root/.build/graphics/venv/bin/python"
    if [ ! -x "$PYTHON" ]; then PYTHON=python3; fi
fi
for target in metal_audit dispatch crest fft; do
    clang++ -std=c++17 -arch arm64 -mcpu=apple-m1 -mmacosx-version-min=11.0 \
        -fobjc-arc -framework Metal -framework Foundation \
        "$root/compatibility/$target.mm" -o "$run/$target"
done
"$PYTHON" -B "$root/compatibility/audit.py" --app "$app" --extract "$run/compute" > "$run/app.json"
"$run/metal_audit" "$run/compute" > "$run/pipelines.json"
"$run/metal_audit" "$run/compute/engine" > "$run/engine.json"
"$run/dispatch" "$run/compute" > "$run/dispatch.json"
"$run/crest" "$run/compute" > "$run/crest.json"
"$run/fft" "$run/compute" > "$run/fft.json"
"$PYTHON" -B - "$run" <<'PY'
import json
import sys
from pathlib import Path

root = Path(sys.argv[1])
def load(name):
    return json.loads((root / (name + ".json")).read_text())

app, gpu, engine, crest, fft = map(load, ["app", "pipelines", "engine", "crest", "fft"])
print(f"{len(app['bundle']['native'])} native binaries include ARM64")
for kind, report in [("converted", gpu), ("stock Unity", engine)]:
    print(f"{report['device']} compiled {report['passed']}/{report['total']} {kind} compute pipelines under MSL 2.3")
    print("Maximum resources", report["observedMaxima"])
instancer = app["assets"]["gpuInstancer"]
print(f"GPU Instancer uses {instancer['metal_threads']} threads and passed {len(load('dispatch')['passed'])} dispatch tests")
for kind, report in [("Water queries", crest), ("FFT", fft)]:
    rows = report["passed"]
    err = max(row["maxAbsError"] for row in rows)
    count = sum(row["vectors"] for row in rows)
    print(f"{kind} passed for {count} vectors, maximum absolute error {err:.6g}")
if not gpu["physicalM1"]:
    print("Physical M1 verification is still outstanding.")
print("This test did not launch the game, render a scene, or join a room.")
PY
