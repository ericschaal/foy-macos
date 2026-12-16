#!/bin/sh
# Export one committed revision. Neither local game data nor caches are inputs.
set -eu
cd "$(dirname "$0")/.."
revision=$(git rev-parse --verify HEAD)
mkdir -p dist
work=$(mktemp -d dist/.unity-mac.XXXXXX)
trap 'rm -f "$work/source.tar.gz" "$work/list"; rmdir "$work"' EXIT

# Read the allow/exclude rules from the same commit as the sources. A single
# Git archive keeps the workspace, native inputs and title recipes together.
git archive --format=tar.gz -o "$work/source.tar.gz" "$revision"
tar -tzf "$work/source.tar.gz" > "$work/list"
for source in foy build.sh compiler/Cargo.lock compiler/Makefile compiler/CMakeLists.txt \
    compiler/crates/packager/src/lib.rs compiler/titles/foy/src/main.rs \
    compiler/runtime/2022.3.7f1.json compiler/profiles/foy.json \
    checksums/windows-26728037.json checksums/unity-runtime.json \
    graphics/CMakeLists.txt compatibility/metal_audit.mm steam/CheckLayout.cs \
    input/xbox-paths.patch text/ActiveQuadIndices.cs postprocessing/Warmup.cs \
    launcher/Launcher.m launcher/PlayerEntry.mm vendor/steamworks.net/LICENSE.md \
    vendor/hlslcc/license.txt vendor/metalport/LICENSE vendor/metalport/THIRD-PARTY-NOTICES.md \
    vendor/metalport/tools/shaderconv-LICENSE.txt; do
    grep -Fqx "$source" "$work/list" || { echo "Missing $source" >&2; exit 1; }
done
if grep -Ei '(^|/)(game|target|\.build|\.venv|experiments|converter|[^/]*\.app)/|\.(py[co]?|exe|dll|pkg|dylib|assets|resS|resource|metal|metallib|dxbc|sav|log)$' "$work/list"; then
    echo "Unexpected files in the native source archive" >&2
    exit 1
fi
file="dist/unity-mac-$(git rev-parse --short "$revision").tar.gz"
mv "$work/source.tar.gz" "$file"
(
    cd dist
    name=${file#dist/}
    shasum -a 256 "$name" > "$name.sha256"
    shasum -a 256 -c "$name.sha256"
)
echo "$file"
