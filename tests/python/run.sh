#!/usr/bin/env bash
# Acceptance of the native Python binding (AAPI08, S3.8), inside the dev
# container:   docker run --rm -v "$PWD:/work" gp-v-dev bash tests/python/run.sh
# Builds the wheel with maturin, installs it into a fresh virtual
# environment (a wheel is a zip: unpacked into site-packages, there is
# no pip in the image), then runs tests/python/test_gpv.py with it.
set -euo pipefail
cd /work
out=target/wheels
rm -rf "$out"
# manylinux_2_28 (review 2026-12-10, DEVOPS-2): linked with Zig against
# glibc 2.28, so that it installs on RHEL 8, Debian 10, Ubuntu 20.04 and
# later, not only on this image's Debian trixie (glibc 2.41).
maturin build -q --release -m crates/gpv-py/Cargo.toml --zig --compatibility manylinux_2_28 -o "$out"
wheel=$(ls "$out"/gpv-*manylinux_2_28_x86_64.whl)
echo "wheel: $(basename "$wheel")"
# Independent check: no symbol of the module needs a glibc newer than 2.28.
so=$(mktemp -d)
python3 -m zipfile -e "$wheel" "$so"
newest=$(objdump -T "$so"/gpv/_gpv*.so | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)
rm -rf "$so"
[ "$(printf '%s\nGLIBC_2.28\n' "$newest" | sort -V | tail -1)" = GLIBC_2.28 ] \
  || { echo "FAIL: the module needs $newest" >&2; exit 1; }
echo "OK: newest glibc symbol $newest"
venv=$(mktemp -d)
python3 -m venv --without-pip "$venv"
site=$("$venv/bin/python" -c 'import sysconfig; print(sysconfig.get_paths()["purelib"])')
python3 -m zipfile -e "$wheel" "$site"
cd "$venv"   # not /work: the package must come from the wheel
"$venv/bin/python" -c 'import gpv, sys; print("gpv", gpv.__version__, "from", gpv.__file__, "Python", sys.version.split()[0])'
"$venv/bin/python" /work/tests/python/test_gpv.py
rm -rf "$venv"
# Windows x64 wheel: cross-built and inspected, not run (no Windows here).
cd /work
maturin build -q --release -m crates/gpv-py/Cargo.toml --target x86_64-pc-windows-gnu -o "$out"
win=$(ls "$out"/gpv-*win_amd64.whl)
python3 -m zipfile -l "$win" | grep -q 'gpv/_gpv.pyd' && python3 -m zipfile -l "$win" | grep -q 'gpv/__init__.py'
echo "OK: $(basename "$win") holds gpv/_gpv.pyd and gpv/__init__.py"
