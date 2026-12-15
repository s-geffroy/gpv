#!/usr/bin/env bash
# Builds the beta-tester kit into dist/ (docs/BETA.md). Runs as root in the
# development image (devenv/Dockerfile), from the repository root:
#   TAG=v0.1.0-beta.1 DEMO_URL=... DEMO_SHA256=... bash tools/release/kit.sh
# DEMO_FILE, if set, names a local copy of the Lichess file (no download).
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${TAG:?}" "${DEMO_SHA256:?}"
V=${TAG#v}
OUT=dist; rm -rf "$OUT"; mkdir -p "$OUT/upload"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
T=$CARGO_TARGET_DIR

# Linux: static binaries (musl), they run on any x86-64 distribution.
if ! command -v musl-gcc >/dev/null; then
  apt-get update -qq && apt-get install -y -qq --no-install-recommends musl-tools >/dev/null
fi
rustup target add x86_64-unknown-linux-musl x86_64-pc-windows-gnu >/dev/null
cargo build --release --locked -p gpv-cli -p gpv-server --target x86_64-unknown-linux-musl
cargo build --release --locked -p gpv-ffi
# Windows: cross-built with mingw-w64, as in tests/abi/run.sh.
# The HTTP server is Unix only (signals): not in the Windows kit.
cargo build --release --locked -p gpv-cli -p gpv-ffi --target x86_64-pc-windows-gnu
# Python wheels: manylinux_2_28 (Zig) and win_amd64.
maturin build -q --release -m crates/gpv-py/Cargo.toml --zig --compatibility manylinux_2_28 -o "$OUT/upload"
maturin build -q --release -m crates/gpv-py/Cargo.toml --target x86_64-pc-windows-gnu -o "$OUT/upload"

lin=$T/x86_64-unknown-linux-musl/release; win=$T/x86_64-pc-windows-gnu/release
[ "$("$lin/gpv" --version)" = "gpv $V" ] || { echo "gpv --version does not match the tag $TAG" >&2; exit 1; }
docs=(README.md docs/BETA.md docs/VQL.md LICENSE-MIT LICENSE-APACHE THIRD-PARTY-LICENSES.txt)

d=$OUT/gpv-$V-linux-x86_64; mkdir -p "$d"
cp "$lin/gpv" "$lin/gpv-server" "$T/release/libgpv.so" "$T/release/libgpv.a" crates/gpv-ffi/include/gpv.h "${docs[@]}" "$d/"
tar czf "$OUT/upload/gpv-$V-linux-x86_64.tar.gz" -C "$OUT" "gpv-$V-linux-x86_64"

d=$OUT/gpv-$V-windows-x86_64; mkdir -p "$d"
cp "$win/gpv.exe" "$win/gpv.dll" "$win/libgpv.dll.a" "$win/libgpv.a" crates/gpv-ffi/include/gpv.h "${docs[@]}" "$d/"
(cd "$OUT" && python3 -m zipfile -c "upload/gpv-$V-windows-x86_64.zip" "gpv-$V-windows-x86_64")

# Demonstration base: one month of Lichess (CC0), fully optimised and checked.
src=${DEMO_FILE:-$OUT/lichess-2013-01.pgn.zst}
[ -n "${DEMO_FILE:-}" ] || curl -fsSL --retry 3 -o "$src" "$DEMO_URL"
echo "$DEMO_SHA256  $src" | sha256sum -c -
b=$OUT/demo; G=$lin/gpv
"$G" base create "$b"
"$G" base import "$b" "$src"
"$G" base aggregate "$b"
"$G" base explorer-build "$b"
"$G" base compact "$b"
"$G" base collect "$b" --keep 1 --confirm
"$G" base seek "$b"
"$G" base verify "$b"
cat > "$b/LISEZMOI.txt" <<EOT
Base de démonstration GP-V $V : parties Lichess de janvier 2013,
https://database.lichess.org (CC0 1.0). Construite par gpv $V ; elle
s'ouvre avec cette version. Mode d'emploi : docs/BETA.md.
EOT
# gzip: Windows 10 and later open it with their own tar.
tar czf "$OUT/upload/gpv-$V-demo-lichess-2013-01.tar.gz" -C "$OUT" demo

(cd "$OUT/upload" && sha256sum -- * > SHA256SUMS)
cat > "$OUT/NOTES.md" <<EOT
Version bêta pour les testeurs : mode d'emploi dans [docs/BETA.md](https://github.com/s-geffroy/gpv/blob/$TAG/docs/BETA.md).

| Fichier | Contenu |
|---|---|
| \`gpv-$V-linux-x86_64.tar.gz\` | commande \`gpv\`, serveur \`gpv-server\` (statiques, toute distribution x86-64), bibliothèque C |
| \`gpv-$V-windows-x86_64.zip\` | commande \`gpv.exe\` et bibliothèque C pour Windows x64 (le serveur HTTP est pour Linux seulement) |
| \`gpv-*.whl\` | module Python (CPython 3.10 ou plus récent) |
| \`gpv-$V-demo-lichess-2013-01.tar.gz\` | base prête à interroger : parties Lichess de janvier 2013 (CC0) |
| \`SHA256SUMS\` | empreintes des fichiers |

Le format de base peut changer d'une bêta à l'autre : une base s'ouvre avec la version qui l'a construite.
EOT
ls -la "$OUT/upload"
