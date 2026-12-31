#!/bin/bash
# Run from a source checkout on an Apple Silicon Mac with Xcode tools.
set -euo pipefail
test "$(uname -m)" = arm64
export MACOSX_DEPLOYMENT_TARGET=13.0
out="$PWD/native-mac"
mkdir -p "$out/GMP"
cp "$0" "$out/GMP/"
build=$(mktemp -d)
trap 'rm -rf "$build"' EXIT
cd "$build"
tarball=gmp-6.3.0.tar.xz
for base in https://ftp.gnu.org/gnu/gmp https://mirrors.kernel.org/gnu/gmp https://gmplib.org/download/gmp; do
    curl -fsSL --connect-timeout 12 --max-time 45 "$base/$tarball" -o "$tarball" && break
done
echo "a3c2b80201b89e68616f4ad30bc66aee4927c3ce50e33929ca819d5c43538898  $tarball" | shasum -a 256 -c -
cp "$tarball" "$out/GMP/"
tar -xf "$tarball"
cd gmp-6.3.0
cp COPYING COPYING.LESSERv3 AUTHORS "$out/GMP/"
export CC=clang CFLAGS="-O3 -arch arm64 -mcpu=apple-m1 -mmacosx-version-min=13.0"
./configure --enable-shared --disable-static --disable-cxx --prefix="$build/prefix" > configure.log || { tail -70 config.log; exit 1; }
make -j"$(sysctl -n hw.ncpu)" > make.log || { tail -70 make.log; exit 1; }
cp -L .libs/libgmp.10.dylib "$out/"
cd "$out"
dylib=libgmp.10.dylib
install_name_tool -id "@rpath/$dylib" "$dylib"
codesign -f -s - --timestamp=none "$dylib"
test "$(lipo -archs "$dylib")" = arm64
otool -L "$dylib"
