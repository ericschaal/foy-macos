#!/bin/zsh -f
# Install only into a new copy. The stock verifier and its receipt stay with the original.
set -euo pipefail
kit=${0:A:h}
base=${1:-out}
base=${base:A}
name="Survival Fountain of Youth.app"
info="$base/$name/Contents/Info.plist"
[[ -f "$info" && $(plutil -extract CFBundleIdentifier raw -o - "$info") == local.foy.prototype &&
   $(plutil -extract CFBundleVersion raw -o - "$info") == 27436499 &&
   $(cat "$base/steam_appid.txt") == 1967630 ]] ||
    { echo "Select the folder containing the Mac port of Steam build 27436499." >&2; exit 1; }
(cd "$kit" && shasum -a 256 -c patch.sha256)
preview="${base:h}/out-preview"
mkdir -p "$preview"
dest=$(mktemp -d "$preview/coop.XXXXXXXX")
trap 'rm -rf -- "$dest"' EXIT
app="$dest/$name"
data="$app/Contents/Resources/Data"
echo "Copying and verifying the Mac player"
cp -cR "$base/$name" "$app"
cp "$base"/{manifest.json,steam_appid.txt,unity-port-fixes.json} "$dest/"
codesign --verify --deep --strict "$app"
[[ -z $(find "$app" -type l -print -quit) && ! -e "$data/Managed/FoyCoop.dll" ]] ||
    { echo "Expected an unmodified, self-contained Mac app." >&2; exit 1; }
(cd "$data" && shasum -a 256 -c "$kit/stock.sha256")

cp "$kit/FoyCoop.dll" "$data/Managed/"
cmp "$kit/FoyCoop.dll" "$data/Managed/FoyCoop.dll"
scripts="$data/ScriptingAssemblies.json"
hooks="$data/RuntimeInitializeOnLoads.json"
plutil -insert names -string FoyCoop.dll -append "$scripts"
plutil -insert types -integer 16 -append "$scripts"
plutil -insert root -json '{"assemblyName":"FoyCoop","nameSpace":"FoyCoop","className":"ReceivePump","methodName":"Boot","loadTypes":1,"isUnityClass":false}' -append "$hooks"
plutil -convert json "$scripts" "$hooks"
[[ $(plutil -extract names.126 raw -o - "$scripts") == FoyCoop.dll &&
   $(plutil -extract types.126 raw -o - "$scripts") == 16 &&
   $(plutil -extract root.33.assemblyName raw -o - "$hooks") == FoyCoop ]] ||
    { echo "Unexpected Unity startup registration." >&2; exit 1; }
codesign --force --timestamp=none --sign - "$app"
codesign --verify --deep --strict "$app"
trap - EXIT
echo "Open $app"
