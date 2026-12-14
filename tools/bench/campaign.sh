#!/usr/bin/env bash
# B01-B05 measurement campaign (docs/BANCS-PROTOCOLE.md), in the dev
# container, one stage after another so that measurements do not overlap:
#   docker run --rm -v "$PWD:/work" -v gpv-data:/data gp-v-dev bash /work/tools/bench/campaign.sh [STAGE...]
# Every stage writes JSON lines to work/s4/bench/results/ and a marker
# when done; an interrupted campaign is resumed by running it again.
set -euo pipefail
cd /work
CORPUS=work/corpus/lichess
FILES=$(ls $CORPUS/lichess_db_standard_rated_2013-0[1-7].pgn.zst)
RES=work/s4/bench/results
PARAMS=work/s4/bench/params.json
Q=tools/bench/queries.tsv
B=/data/bench
PY=$B/venv/bin/python
RUN="$PY tools/bench/run.py"
GPV=target/release/gpv
mkdir -p "$RES"
log() { echo "$(date -u +%FT%TZ) $*"; }
done_() { touch "$RES/.done-$1"; log "stage $1 done"; }
want() { [ ! -e "$RES/.done-$1" ] && { [ ${#STAGES[@]} -eq 0 ] || [[ " ${STAGES[*]} " == *" $1 "* ]]; }; }
STAGES=("$@")

if want corpus; then
  : > "$RES/corpus.jsonl"
  for f in $FILES; do node tools/bench/corpus.mjs $GPV "$f" >> "$RES/corpus.jsonl"; done
  done_ corpus
fi

# W01: five imports of the seven files into new bases; the last is B-1M.
if want import; then
  : > "$RES/import.jsonl"
  for i in 1 2 3 4 5; do
    rm -rf "$B/imp-$i"; $GPV base create "$B/imp-$i" > /dev/null
    $RUN --out "$RES/import.jsonl" cmd "import-$i" -- $GPV base import "$B/imp-$i" --partial $FILES
    du -sb "$B/imp-$i" | awk -v i=$i '{print "{\"kind\":\"du\",\"label\":\"import-" i "\",\"bytes\":" $1 "}"}' >> "$RES/import.jsonl"
    $GPV base stat "$B/imp-$i" | sed 's/^/{"kind":"stat","label":"import-'$i'","stat":/; s/$/}/' >> "$RES/import.jsonl"
    [ $i -lt 5 ] && rm -rf "$B/imp-$i"
  done
  rm -rf "$B/1m"; mv "$B/imp-5" "$B/1m"
  # Reimport of one file: nothing new is published (idempotence).
  $RUN --out "$RES/import.jsonl" cmd reimport -- $GPV base import "$B/1m" --partial $CORPUS/lichess_db_standard_rated_2013-07.pgn.zst
  $GPV base stat "$B/1m" | sed 's/^/{"kind":"stat","label":"after-reimport","stat":/; s/$/}/' >> "$RES/import.jsonl"
  done_ import
fi

if want queries; then
  $RUN --out "$RES/open.jsonl" open "$B/1m" 10
  $RUN --out "$RES/queries-c2.jsonl" queries "$B/1m" $Q $PARAMS --warm 30 --cold 10
  $RUN --out "$RES/games-c2.jsonl" games "$B/1m" 200 42 3
  done_ queries
fi

if want maintenance; then
  m="$RES/maintenance.jsonl"
  $RUN --out "$m" cmd verify -- $GPV base verify "$B/1m"
  rm -rf "$B/1m-backup" "$B/1m-restored"
  $RUN --out "$m" cmd backup -- $GPV base backup "$B/1m" "$B/1m-backup"
  $RUN --out "$m" cmd verify-backup -- $GPV base verify-backup "$B/1m-backup"
  $RUN --out "$m" cmd restore -- $GPV base restore "$B/1m-backup" "$B/1m-restored"
  $RUN --out "$m" cmd verify-restored -- $GPV base verify "$B/1m-restored"
  rm -rf "$B/1m-backup" "$B/1m-restored"
  done_ maintenance
fi

# P04: the same base in each codec, by a full compaction of a copy.
if want codecs; then
  for c in plain delta delta-zstd; do
    rm -rf "$B/1m-$c"; cp -a "$B/1m" "$B/1m-$c"
    $RUN --out "$RES/codecs.jsonl" cmd "compact-$c" -- $GPV base compact "$B/1m-$c" --codec $c
    $RUN --out "$RES/codecs.jsonl" cmd "collect-$c" -- $GPV base collect "$B/1m-$c" --keep 1 --confirm
    du -sb "$B/1m-$c" | awk -v c=$c '{print "{\"kind\":\"du\",\"label\":\"" c "\",\"bytes\":" $1 "}"}' >> "$RES/codecs.jsonl"
    $GPV base stat "$B/1m-$c" | sed 's/^/{"kind":"stat","label":"'$c'","stat":/; s/$/}/' >> "$RES/codecs.jsonl"
    $RUN --out "$RES/queries-$c.jsonl" queries "$B/1m-$c" $Q $PARAMS --warm 30 --cold 10
    $RUN --out "$RES/games-$c.jsonl" games "$B/1m-$c" 200 42 3
    rm -rf "$B/1m-$c"
  done
  done_ codecs
fi

# W10: three readers, without then with an import into a copy.
if want concurrent; then
  for p in 1 2 3; do $RUN --out "$RES/concurrent.jsonl" concurrent "$B/1m" $Q $PARAMS 3 300 $p; done
  rm -rf "$B/1m-w10"; cp -a "$B/1m" "$B/1m-w10"
  for p in 1 2 3; do
    $GPV base import "$B/1m-w10" --partial $CORPUS/lichess_db_standard_rated_2013-08.pgn.zst > "$RES/w10-import-$p.log" 2>&1 &
    imp=$!
    $RUN --out "$RES/concurrent-import.jsonl" concurrent "$B/1m-w10" $Q $PARAMS 3 300 $p
    wait $imp || true
    rm -rf "$B/1m-w10"; cp -a "$B/1m" "$B/1m-w10"
  done
  rm -rf "$B/1m-w10"
  done_ concurrent
fi

if want sqlite; then
  rm -f "$B/1m.sqlite"
  node tools/bench/sqlite_witness.mjs build "$B/1m.sqlite" $GPV $FILES > "$RES/sqlite.jsonl"
  python3 -I tools/bench/sqlite_queries.py $PARAMS > work/s4/bench/sqlite_queries.json 2>> "$RES/sqlite.jsonl"
  node tools/bench/sqlite_witness.mjs query "$B/1m.sqlite" work/s4/bench/sqlite_queries.json 30 >> "$RES/sqlite.jsonl"
  done_ sqlite
fi
log "campaign finished"
