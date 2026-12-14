#!/usr/bin/env bash
# SDK02 (porte G3): the source distribution of the Python binding builds a
# wheel on its own, and that wheel opens, imports and queries a base.
# Run in the dev container: bash tests/python/sdist.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
w=$(mktemp -d)
trap 'rm -rf "$w"' EXIT
(cd "$here/crates/gpv-py" && maturin sdist -o "$w/sd" >/dev/null 2>&1)
tar xzf "$w"/sd/gpv-*.tar.gz -C "$w"
(cd "$w"/gpv-0.1.0 && CARGO_TARGET_DIR="$w/target" maturin build --release -o "$w/wheel" >/dev/null 2>&1)
python3 -I -c 'import glob, sys, zipfile; zipfile.ZipFile(glob.glob(sys.argv[1] + "/wheel/*.whl")[0]).extractall(sys.argv[1] + "/inst")' "$w"
cd /
python3 -I - "$w" "$here/tests/fixtures/contract.pgn" <<'PY'
import sys
sys.path.insert(0, sys.argv[1] + "/inst")
import gpv
assert gpv.__file__.startswith(sys.argv[1]), gpv.__file__
gpv.create(sys.argv[1] + "/base")
with gpv.open(sys.argv[1] + "/base", write=True) as b:
    b.import_pgn(open(sys.argv[2], "rb").read())
    n = b.query("count games")["count"]
assert int(n) > 0, n
print("OK: wheel built from the sdist imports and queries (%s games)" % n)
PY
