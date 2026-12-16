#!/bin/sh
# Export one committed revision. Neither local game data nor caches are inputs.
set -eu
cd "$(dirname "$0")/.."
revision=$(git rev-parse --verify HEAD)
mkdir -p dist
work=$(mktemp -d dist/.unity-mac.XXXXXX)
trap 'rm -f "$work/core.tar" "$work/native.tar" "$work/source.tar.gz" "$work/list"; rmdir "$work"' EXIT

# The regular FOY archive excludes the compiler, so export it as a subtree.
git archive --prefix=compiler/ "$revision:compiler" > "$work/core.tar"
git archive "$revision" -- \
    .gitignore graphics/CMakeLists.txt graphics/check.m graphics/links.m graphics/metal_source.h \
    vendor/hlslcc vendor/metalport/LICENSE vendor/metalport/THIRD-PARTY-NOTICES.md \
    vendor/metalport/tools/shaderconv-LICENSE.txt vendor/metalport/tools/metal_entry.h \
    vendor/metalport/tools/h2m.cpp vendor/metalport/tools/compute_shader/dxbc2msl.cpp \
    > "$work/native.tar"

# macOS bsdtar can combine archives without extracting or copying working files.
tar -czf "$work/source.tar.gz" "@$work/core.tar" "@$work/native.tar"
tar -tzf "$work/source.tar.gz" > "$work/list"
grep -qx 'compiler/Cargo.lock' "$work/list"
grep -qx 'vendor/hlslcc/license.txt' "$work/list"
if grep -Ei '(^|/)(game|target|\.build)/|\.(py[co]?|exe|dll|assets|metal)$' "$work/list"; then
    echo "Unexpected files in the native source archive" >&2
    exit 1
fi
file="dist/unity-mac-$(git rev-parse --short "$revision").tar.gz"
mv "$work/source.tar.gz" "$file"
shasum -a 256 "$file"
