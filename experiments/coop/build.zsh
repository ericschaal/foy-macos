#!/bin/zsh -f
# Export only the verified add-on, the installer, its inputs and checksums.
set -euo pipefail
here=${0:A:h}
src="$here/../../integrations/packages/coop"
base=${1:-out}
stock=${2:-game/Survival Fountain of Youth_Data}
contents="$base/Survival Fountain of Youth.app/Contents"
data="$contents/Resources/Data"
managed="$data/Managed"
checks=$(./foy verify --offline "$stock" -o "$base" --json) || { print -ru2 -- "$checks"; exit 1; }
[[ $(plutil -extract crossplay.coop_patch raw -o - - <<< "$checks") == true ]] ||
    { echo "Set coop = true under [patches] in titles/foy/profile.toml and run ./foy convert first." >&2; exit 1; }
runtime=$(./foy runtime --offline --json | plutil -extract runtime raw -o - -)
mkdir -p .build
work=$(mktemp -d "$PWD/.build/foy-coop.XXXXXXXX")
kit="$work/FoyCoop"
mkdir "$kit"
csc=(dotnet --roll-forward Major "$runtime/roslyn/csc.dll" -nologo -noconfig -nostdlib+
     -langversion:9.0 -optimize+ -deterministic+ -warnaserror+ "-r:$managed/mscorlib.dll")

xcrun clang -std=c17 -Wall -Wextra -Werror integrations/src/mono-check.c -o "$work/mono-check"
"$csc[@]" -target:exe "-out:$work/Tests.exe" "$src"/ReceivePump{,Tests}.cs
env -u MONO_ENV_OPTIONS MONO_PATH="${managed:A}" MONO_CFG_DIR="${contents:A}/MonoBleedingEdge/etc" \
    DYLD_LIBRARY_PATH="${contents:A}/Frameworks" "$work/mono-check" \
    "$contents/Frameworks/libmonobdwgc-2.0.dylib" "$work/Tests.exe" mac

refs=()
for name in System System.Core netstandard UnityEngine.CoreModule UnityEngine.PhysicsModule Photon.Realtime PhotonClient Assembly-CSharp; do
    refs+=("-r:$managed/$name.dll")
done
sources=("$src"/{ReceivePump,SceneSender,RestCheck,BedExit,JoinPacing,PendingSupports,ScenePacket,SceneQueue,SceneStream}.cs)
"$csc[@]" -target:library "-out:$kit/FoyCoop.dll" "$refs[@]" "$sources[@]"
cmp "$kit/FoyCoop.dll" "$managed/FoyCoop.dll"
cp "$here"/{install.zsh,README.md} "$sources[@]" "$kit/"
(cd "$stock" && shasum -a 256 ScriptingAssemblies.json RuntimeInitializeOnLoads.json \
    Managed/{Assembly-CSharp,Assembly-CSharp-firstpass,Photon.Realtime,PhotonClient,Photon.Chat,Newtonsoft.Json}.dll) > "$kit/stock.sha256"
(cd "$kit" && shasum -a 256 FoyCoop.dll > patch.sha256)
(cd "$work" && /usr/bin/zip -qrX FoyCoop.zip FoyCoop)
echo "Share $work/FoyCoop.zip"
