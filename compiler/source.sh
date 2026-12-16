#!/bin/sh
# Export one committed revision. Neither local game data nor caches are inputs.
set -eu
cd "$(dirname "$0")/.."
revision=$(git rev-parse --verify HEAD)
mkdir -p dist
work=$(mktemp -d dist/.unity-mac.XXXXXX)
trap 'rm -f "$work/source.tar.gz" "$work/list"; rmdir "$work"' EXIT

# Use the export rules from the same commit as the sources. Reject unexpected
# build inputs in the archive instead of hiding individual obsolete files.
git archive --format=tar.gz -o "$work/source.tar.gz" "$revision"
tar -tzf "$work/source.tar.gz" > "$work/list"
adapter=compiler/titles/foy
for source in foy build.sh compiler/Cargo.lock compiler/Makefile compiler/CMakeLists.txt \
    compiler/crates/packager/src/lib.rs "$adapter/src/main.rs" "$adapter/CMakeLists.txt" \
    compiler/runtime/2022.3.7f1.json compiler/profiles/foy.json \
    checksums/windows-26728037.json checksums/unity-runtime.json \
    graphics/CMakeLists.txt "$adapter/compatibility/metal_audit.mm" \
    "$adapter/packages/steam/CheckLayout.cs" "$adapter/packages/input/xbox-paths.patch" \
    "$adapter/packages/text/ActiveQuadIndices.cs" "$adapter/packages/postprocessing/Warmup.cs" \
    "$adapter/launcher/Launcher.m" "$adapter/launcher/PlayerEntry.mm" \
    vendor/steamworks.net/Steam.cs vendor/steamworks.net/LICENSE.md \
    vendor/metalport/tools/h2m.cpp vendor/metalport/tools/compute_shader/dxbc2msl.cpp \
    vendor/metalport/tests/sampler_readback.m vendor/metalport/tests/storage_readback.mm \
    vendor/hlslcc/license.txt vendor/metalport/LICENSE vendor/metalport/THIRD-PARTY-NOTICES.md \
    vendor/metalport/tools/shaderconv-LICENSE.txt; do
    grep -Fqx "$source" "$work/list" || { echo "Missing $source" >&2; exit 1; }
done
if grep -Ei -e '(^|/)(game|target|\.build|\.venv|experiments|converter|[^/]*\.app)/' \
    -e '(^|/)(requirements[^/]*\.txt|pyproject\.toml|python-[^/]+\.txt|uv\.lock)$|\.py[coiwz]?$' \
    -e '\.(exe|dll|pkg|dylib|assets|resS|resource|metal|metallib|dxbc|sav|log)$' "$work/list"; then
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
