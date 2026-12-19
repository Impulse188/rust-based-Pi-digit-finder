#!/usr/bin/env bash
# Cross-build from the original GMP sources on an x86_64 Linux host.
# Requires gcc-mingw-w64-x86-64-win32, build-essential, m4, xz-utils and curl.
set -euo pipefail
out="$PWD/native-out"
build="$(mktemp -d)"
trap 'rm -rf "$build"' EXIT
mkdir -p "$out/GMP"
cp "$0" "$out/GMP/windows-gmp.sh"
cd "$build"
tarball=gmp-6.3.0.tar.xz
for base in https://ftp.gnu.org/gnu/gmp https://mirrors.kernel.org/gnu/gmp https://gmplib.org/download/gmp; do
    curl --fail --silent --show-error --location --max-time 60 "$base/$tarball" -o "$tarball" && break
done
echo "a3c2b80201b89e68616f4ad30bc66aee4927c3ce50e33929ca819d5c43538898  $tarball" | sha256sum -c -
cp "$tarball" "$out/GMP/"
tar xf "$tarball"
cd gmp-6.3.0
cp COPYING COPYING.LESSERv3 AUTHORS "$out/GMP/"
export CC=x86_64-w64-mingw32-gcc
export CFLAGS="-O3 -static-libgcc"
./configure --build=x86_64-pc-linux-gnu --host=x86_64-w64-mingw32 --enable-fat --enable-shared --disable-static --disable-cxx > configure.log || { tail -80 config.log; exit 1; }
make -s -j"$(nproc)" > make.log || { tail -60 make.log; exit 1; }
cp .libs/libgmp-10.dll "$out/"
cd "$out"
x86_64-w64-mingw32-strip --strip-unneeded libgmp-10.dll
x86_64-w64-mingw32-objdump -p libgmp-10.dll > "$build/details"
grep 'DLL Name:' "$build/details"
for f in __gmpn_mul __gmpn_sqr __gmpn_tdiv_qr __gmp_bits_per_limb; do
    grep -E "[[:space:]]${f}$" "$build/details"
done
sha256sum libgmp-10.dll
