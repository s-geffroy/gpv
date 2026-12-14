#!/bin/sh
# Regenerated export of a corpus, then strict re-import of the export.
# In the dev container: sh tools/corpus_export_check.sh SRC_DIR OUT_DIR
set -eu
[ -e "$2" ] && { echo "OUT_DIR must be new: $2" >&2; exit 2; }
mkdir -p "$2"
cargo build --release -q -p gpv-cli
(cd "$1" && sha256sum -c --quiet SHA256SUMS.txt) && echo '{"sources_unchanged":true}'
for f in "$1"/*.pgn; do
  n=$(basename "$f" .pgn)
  target/release/gpv export "$f" >"$2/$n.regenerated.pgn" 2>"$2/$n.export.json"
  cat "$2/$n.export.json"
  target/release/gpv positions "$2/$n.regenerated.pgn" --strict | node tools/corpus_report.mjs "$n regenerated, strict"
done
(cd "$1" && sha256sum -c --quiet SHA256SUMS.txt) && echo '{"sources_unchanged_after":true}'
