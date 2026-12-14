#!/bin/sh
# Offline conversion of the local Windows graphics and compute assets.
set -eu
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1
export SDKROOT="${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}"
work=$PWD/.build/graphics
mp=$work/metalport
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

checkout_pinned() {
    repo=$1
    location=$2
    revision=$3
    if [ ! -d "$location/.git" ]; then
        git init -q "$location"
        git -C "$location" fetch --depth 1 "https://github.com/$repo.git" "$revision"
        git -C "$location" checkout -q --detach FETCH_HEAD
    fi
    if [ "$(git -C "$location" rev-parse HEAD)" != "$revision" ]; then
        echo "Expected $repo at $revision under $location" >&2
        exit 1
    fi
}

checkout_pinned zeriaxdev/metalport "$mp" b1c006bd5b59985a47bb9a93dc695355236e9b2b
if ! command -v dxbc_disasm >/dev/null; then
    checkout_pinned doitsujin/dxbc-spirv "$work/dxbc" 2ecf5bc90a18faf8ed54d2e54f5bb973fdfc445f
    if [ ! -x "$work/dxbc/build/tools/dxbc_disasm" ]; then
        if ! command -v meson >/dev/null; then
            "$PYTHON" -m pip install meson==1.12.1
        fi
        git -C "$work/dxbc" submodule update --init --depth 1 submodules/spirv_headers
        meson setup "$work/dxbc/build" "$work/dxbc" -Denable_tools=true
        ninja -C "$work/dxbc/build" tools/dxbc_disasm
    fi
    export PATH="$work/dxbc/build/tools:$PATH"
fi

# The compute and graphics translators use different patches to the same source.
if [ ! -x "$mp/tools/h2m" ]; then
    sh "$mp/tools/build_hlslcc.sh"
fi
"$PYTHON" -u graphics/translate.py
"$PYTHON" -u graphics/stage.py
"$PYTHON" graphics/test_staging.py
clang -fobjc-arc -framework Foundation -framework Metal graphics/check.m -o "$work/check"
(cd "$work/msl" && ../check > ../validation.ndjson)
"$PYTHON" graphics/publish.py
