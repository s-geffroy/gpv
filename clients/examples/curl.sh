#!/usr/bin/env bash
# Direct HTTP use of GP-V with curl (SDK13): no SDK needed.
#   GPV_URL=http://gpv:8787 GPV_TOKEN=... ./curl.sh [file.pgn]
set -euo pipefail
: "${GPV_URL:?}" "${GPV_TOKEN:?}"
# The token goes through a file descriptor, not the command line, which
# any user of the machine can read (ps).
auth() { printf 'Authorization: Bearer %s\n' "$GPV_TOKEN"; }
curl -fsS "$GPV_URL/v1/version"; echo
if [ $# -ge 1 ]; then   # needs a token of scope import
  curl -fsS -H @<(auth) -H "Content-Type: application/x-chess-pgn" \
    --data-binary @"$1" "$GPV_URL/v1/import?origin=$(basename "$1")"; echo
fi
# One page; follow "next" with {"query": ..., "after": "<next>"}.
curl -fsS -H @<(auth) -H "Content-Type: application/json" \
  -d '{"query": "games where white ~ \"alpha\" limit 2"}' "$GPV_URL/v1/query"; echo
