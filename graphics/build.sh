#!/bin/sh
# Offline conversion of the local Windows graphics and compute assets.
set -eu
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1
export SDKROOT="${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}"
work=$PWD/.build/graphics
"${PYTHON:-python3.13}" -B graphics/cache_guard.py
mkdir -p "$work"
if [ -z "${PYTHON:-}" ]; then
    PYTHON=$work/venv/bin/python
    if [ ! -x "$PYTHON" ]; then
        python3.13 -m venv "$work/venv"
    fi
    if ! "$PYTHON" -c 'import UnityPy; assert UnityPy.__version__ == "1.25.4"' 2>/dev/null; then
        "$PYTHON" -m pip install UnityPy==1.25.4 lz4==4.4.5
    fi
fi
export PATH="$(dirname "$PYTHON"):$PATH"

"$PYTHON" -B -m unittest graphics.test_cache
cmake -S graphics -B "$work/native" -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0
cmake --build "$work/native" --parallel 8
"$PYTHON" -B -m unittest discover -s vendor/metalport/tests
"$PYTHON" -u graphics/translate.py
"$PYTHON" -u graphics/stage.py
"$PYTHON" graphics/test_staging.py
"$PYTHON" graphics/publish.py --validate
