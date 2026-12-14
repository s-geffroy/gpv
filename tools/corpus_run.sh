#!/bin/sh
# Imports each PGN of a corpus directory in the two SAN profiles and reports.
# In the dev container: sh tools/corpus_run.sh work/corpus/pgnmentor
set -eu
cargo build --release -q -p gpv-cli
for f in "$1"/*.pgn; do
  n=$(basename "$f" .pgn)
  target/release/gpv positions "$f" --strict | node tools/corpus_report.mjs "$n strict"
  target/release/gpv positions "$f" --keep-prefix | node tools/corpus_report.mjs "$n tolerant+prefix"
done
