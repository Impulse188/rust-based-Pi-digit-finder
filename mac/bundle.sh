#!/bin/bash
# Package a tested Rust worker with the native SwiftUI desktop app.
set -euo pipefail
test "$(uname -m)" = arm64
export MACOSX_DEPLOYMENT_TARGET=13.0
version=$(plutil -extract CFBundleShortVersionString raw mac/Info.plist)
test "$(target/release/piforge --version)" = "PiForge $version"
name="PiForge-$version-macOS-arm64"
mkdir -p dist-mac
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out="$tmp/$name"
app="$out/PiForge.app"
bin="$app/Contents/MacOS"
lib="$app/Contents/Frameworks/libgmp.10.dylib"
res="$app/Contents/Resources"
icons="$tmp/PiForge.iconset"
mkdir -p "$bin" "$app/Contents/Frameworks" "$res" "$icons"
cp -R native-mac/GMP "$out/"
cp mac/ReadMe.txt "$out/"
cp mac/Info.plist "$app/Contents/"
plutil -lint "$app/Contents/Info.plist"
cp target/release/piforge "$bin/"
cp native-mac/libgmp.10.dylib "$lib"
swiftc -swift-version 5 -parse-as-library -O -target arm64-apple-macos13.0 mac/*.swift -o "$bin/PiForgeDesktop"
# Reuse the PNG layers of the project's existing icon.
python3 - "$tmp" <<'PY'
from pathlib import Path
import base64,struct,sys
data=base64.b64decode(Path('desktop/Icon.base64').read_bytes())
for i in range(struct.unpack_from('<H',data,4)[0]):
    pos=6+i*16
    size,offset=struct.unpack_from('<II', data,pos+8)
    raw=data[offset:offset+size]
    if raw.startswith(b'\x89PNG'):
        (Path(sys.argv[1])/f'{data[pos] or 256}.png').write_bytes(raw)
PY
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        pixels=$((size*scale))
        suffix=''
        if [ "$scale" = 2 ]; then suffix='@2x'; fi
        dest="$icons/icon_${size}x${size}${suffix}.png"
        if [ -f "$tmp/$pixels.png" ]; then cp "$tmp/$pixels.png" "$dest"
        else sips -z "$pixels" "$pixels" "$tmp/256.png" --out "$dest" >/dev/null; fi
    done
done
iconutil -c icns "$icons" -o "$res/PiForge.icns"
for item in "$lib" "$bin/piforge" "$bin/PiForgeDesktop"; do
    file "$item"
    test "$(lipo -archs "$item")" = arm64
    otool -L "$item"
    if otool -L "$item" | tail -n +2 | grep -E '(/opt/homebrew/|/usr/local/|/Users/|/private/var/)'; then exit 1; fi
    codesign --force --sign - --timestamp=none "$item"
done
codesign --force --sign - --timestamp=none "$app"
codesign --verify --deep --strict --verbose=2 "$app"
ditto -c -k --norsrc --keepParent "$out" "dist-mac/$name.zip"
ditto -x -k "dist-mac/$name.zip" "$tmp/unpacked"
extracted="$tmp/unpacked/$name/PiForge.app"
codesign --verify --deep --strict --verbose=2 "$extracted"
mkdir -p previews
runviews=$(mktemp -d "$PWD/previews/check.XXXXXX")
PIFORGE_PREVIEWS="$runviews" "$extracted/Contents/MacOS/PiForgeDesktop" --self-test
cp "$runviews/"*.png previews/
"$extracted/Contents/MacOS/piforge" 1m --verify --cpu -o "$tmp/unpacked.txt" 2>&1 | tee "$tmp/trace.txt"
grep 'CPU arithmetic: GMP arm64' "$tmp/trace.txt"
echo "b50ea720602439dcb8a56265b75fadfa4d0a0fbd46d9705693dde14b8a053fb0  $tmp/unpacked.txt" | shasum -a 256 -c -
shasum -a 256 "dist-mac/$name.zip"
