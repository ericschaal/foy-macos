#!/bin/sh
# Export the committed tree under the caller's current directory. Each build
# supplies the files its kit must contain. No generated output is an input.
set -eu
name=${1:?expected a kit name}
shift
case "$name" in *[!a-z0-9-]*) echo "Invalid kit name" >&2; exit 1 ;; esac
revision=$(git rev-parse --verify HEAD)
dist="$(git rev-parse --show-toplevel)/dist"
mkdir -p "$dist"
work=$(mktemp -d "$dist/.source.XXXXXXXX")
trap 'rm -f "$work/source.tar.gz" "$work/list"; rmdir "$work"' EXIT
git archive --format=tar.gz -o "$work/source.tar.gz" "$revision" -- .
tar -tzf "$work/source.tar.gz" > "$work/list"
for source do
    grep -Fqx "$source" "$work/list" || { echo "Missing $source" >&2; exit 1; }
done
if grep -Ei -e '(^|/)(game|out|ports|target|dist|\.build|\.venv|experiments|converter|[^/]*(_Data|\.app|\.bundle|\.shaderpack))/' \
    -e '(^|/)(requirements[^/]*\.txt|pyproject\.toml|python-[^/]+\.txt|uv\.lock)$|\.py[cdoiwz]?$' \
    -e '\.(exe|dll|pdb|pkg|dylib|assets|resS|resource|metal|metallib|air|dxbc|bundle|unity3d|unitypackage|sav|log)$' "$work/list"; then
    echo "Unexpected files in the native source archive" >&2
    exit 1
fi
file="$name-$(git rev-parse --short "$revision").tar.gz"
mv "$work/source.tar.gz" "$dist/$file"
cd "$dist"
shasum -a 256 "$file" > "$file.sha256"
shasum -a 256 -c "$file.sha256"
echo "$dist/$file"
