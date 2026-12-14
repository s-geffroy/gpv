#!/usr/bin/env bash
# Acceptance of the C ABI (AT41, S3.8), inside the dev container:
#   docker run --rm -v "$PWD:/work" gp-v-dev bash tests/abi/run.sh
# Builds libgpv (shared and static), checks the header against the
# exported symbols, compiles tests/abi/abi_test.c against gpv.h and runs
# it under AddressSanitizer and LeakSanitizer, linked both ways.
# A program compiled at the previous run is first run, unchanged, against
# the new library (two successive builds, AT41 before 1.0).
set -euo pipefail
cd /work
cargo build -q -p gpv-ffi --release
lib=target/release
out=target/abi
mkdir -p "$out"
inc=crates/gpv-ffi/include

# Header and library declare the same functions.
nm -D --defined-only "$lib/libgpv.so" | awk '$3 ~ /^gpv_/ {print $3}' | sort > "$out/exported.txt"
grep -oE '\bgpv_[a-z_]+\(' "$inc/gpv.h" | tr -d '(' | sort -u > "$out/declared.txt"
if ! diff "$out/declared.txt" "$out/exported.txt"; then
  echo "FAIL: header and exported symbols differ" >&2
  exit 1
fi
echo "OK: $(wc -l < "$out/exported.txt") functions, header = exports"

export ASAN_OPTIONS=detect_leaks=1:abort_on_error=1
export LSAN_OPTIONS=suppressions=/dev/null
fresh() { local d; d=$(mktemp -d); rmdir "$d"; echo "$d"; }

if [ -x "$out/prev/abi_test" ]; then
  cp "$lib/libgpv.so" "$out/prev/"
  LD_LIBRARY_PATH="$out/prev" "$out/prev/abi_test" "$(fresh)"
  echo "OK: program of the previous build, run against this library"
fi

cflags=(-std=c11 -D_GNU_SOURCE -Wall -Wextra -Werror -g -fsanitize=address -I "$inc")
gcc "${cflags[@]}" tests/abi/abi_test.c -o "$out/abi_shared" -L "$lib" -lgpv -lpthread -Wl,-rpath,"$PWD/$lib"
"$out/abi_shared" "$(fresh)"
gcc "${cflags[@]}" tests/abi/abi_test.c -o "$out/abi_static" "$lib/libgpv.a" -lpthread -ldl -lm -lrt -lutil
"$out/abi_static" "$(fresh)"

# Windows x64 (cross-built, linked, not run: no Windows here).
win=target/x86_64-pc-windows-gnu/release
cargo build -q -p gpv-ffi --release --target x86_64-pc-windows-gnu
x86_64-w64-mingw32-objdump -p "$win/gpv.dll" \
  | awk '/Ordinal\/Name Pointer/ {f=1; next} f && /gpv_/ {print $NF}' | sort > "$out/win_exports.txt"
if ! diff "$out/declared.txt" "$out/win_exports.txt"; then
  echo "FAIL: header and gpv.dll exports differ" >&2
  exit 1
fi
cat > "$out/win.c" <<'C'
#include "gpv.h"
int main(void) {
  gpv_base *h = 0;
  return gpv_abi_version() == GPV_ABI_VERSION && gpv_open("absent", GPV_OPEN_READ, &h) == GPV_IO ? 0 : 1;
}
C
x86_64-w64-mingw32-gcc -std=c11 -Wall -Werror -I "$inc" "$out/win.c" -o "$out/win_dll.exe" "$win/libgpv.dll.a"
x86_64-w64-mingw32-gcc -std=c11 -Wall -Werror -I "$inc" "$out/win.c" -o "$out/win_static.exe" "$win/libgpv.a" \
  -lkernel32 -lntdll -luserenv -lws2_32 -ldbghelp -lsynchronization
echo "OK: Windows x64: gpv.dll exports = header; C program linked to the DLL and to the static library"

mkdir -p "$out/prev"
cp "$out/abi_shared" "$out/prev/abi_test"
patchelf --set-rpath '$ORIGIN' "$out/prev/abi_test" 2>/dev/null || true
echo "OK: ABI acceptance"
