#!/usr/bin/env bash
# Acceptance of the HTTP service (S3.9) inside the dev container:
#   docker run --rm -v "$PWD:/work" gp-v-dev bash tests/http/run.sh
# Starts gpv-server on a fresh base (writer) and, if PGN Mentor is
# present, a read-only server on it with a 2 s query timeout; runs
# tests/http/test_http.py; stops them with SIGTERM and checks the exit
# and the logs (no token, no query text).
set -euo pipefail
cd /work
cargo build -q --release -p gpv-server
bin=target/release/gpv-server
tmp=$(mktemp -d)
# The test tokens and the servers never outlive the run, even on a failure.
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$tmp"' EXIT
mkdir -p "$tmp/secrets" "$tmp/backups"
for s in read import admin; do
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$tmp/secrets/api_${s}_token"
  export "GPV_TOKEN_${s^^}=$(cat "$tmp/secrets/api_${s}_token")"
done
GPV_BASE="$tmp/base" GPV_LISTEN=127.0.0.1:18787 GPV_TOKEN_DIR="$tmp/secrets" \
  GPV_BACKUP_DIR="$tmp/backups" "$bin" > "$tmp/server.log" 2>&1 &
pid=$!
export GPV_URL=http://127.0.0.1:18787
# A second server on a fresh base, for the Python client's parity test.
GPV_BASE="$tmp/base2" GPV_LISTEN=127.0.0.1:18789 GPV_TOKEN_DIR="$tmp/secrets" \
  GPV_BACKUP_DIR="$tmp/backups" "$bin" > "$tmp/client.log" 2>&1 &
cpid=$!
export GPV_URL_CLIENT=http://127.0.0.1:18789
# A third one for the TypeScript/JavaScript client.
# Its exports are capped at 64 bytes (the TS client never exports):
# test_http checks the cap there.
GPV_BASE="$tmp/base3" GPV_LISTEN=127.0.0.1:18790 GPV_TOKEN_DIR="$tmp/secrets" \
  GPV_BACKUP_DIR="$tmp/backups" GPV_MAX_EXPORT_BYTES=64 "$bin" > "$tmp/ts.log" 2>&1 &
tpid=$!
export GPV_URL_TS=http://127.0.0.1:18790
big=""
if [ -f /data/bases/pgnmentor/CURRENT ]; then
  GPV_BASE=/data/bases/pgnmentor GPV_WRITE=0 GPV_CREATE=0 GPV_LISTEN=127.0.0.1:18788 \
    GPV_TOKEN_DIR="$tmp/secrets" GPV_QUERY_TIMEOUT_S=2 "$bin" > "$tmp/big.log" 2>&1 &
  big=$!
  export GPV_URL_BIG=http://127.0.0.1:18788
fi
for p in 18787 18789 18790; do
  for i in $(seq 50); do GPV_LISTEN=127.0.0.1:$p "$bin" --probe && break || sleep 0.2; done
done
if [ -n "$big" ]; then
  for i in $(seq 100); do GPV_LISTEN=127.0.0.1:18788 "$bin" --probe && break || sleep 0.2; done
fi
status=0
export GPV_RECORD="$tmp/answers.jsonl"
python3 tests/http/test_http.py || status=$?
# SDK01: OpenAPI 3.1 conformance with a pinned validator (hashes).
oav=$(mktemp -d)
python3 -m venv "$oav" && "$oav/bin/pip" install -q --require-hashes --only-binary=:all: \
  -r tests/http/openapi-requirements.txt \
  && "$oav/bin/python" -I tests/http/openapi_validate.py "$GPV_URL" /work "$GPV_RECORD" || status=$?
# Copy of the answers, to study them (optional).
[ -n "${GPV_KEEP_RECORD:-}" ] && cp "$GPV_RECORD" "$GPV_KEEP_RECORD"
rm -rf "$oav"
# Direct examples (SDK13): curl script and C with libcurl.
GPV_TOKEN=$GPV_TOKEN_READ clients/examples/curl.sh > "$tmp/curl.out" && grep -q '"rows"' "$tmp/curl.out" \
  && echo "OK: clients/examples/curl.sh" || { echo "FAIL: curl example" >&2; status=1; }
gcc -std=c11 -Wall -Wextra -Werror clients/examples/query.c -o "$tmp/query" -lcurl \
  && GPV_TOKEN=$GPV_TOKEN_READ "$tmp/query" 'count games' | grep -q '"count":"4"' \
  && echo "OK: clients/examples/query.c" || { echo "FAIL: C example" >&2; status=1; }
# PowerShell 7 (SDK13): the example as written, then a 64-bit counter
# parsed with [UInt64]::Parse as the example advises.
GPV_TOKEN=$GPV_TOKEN_READ pwsh -NoProfile -NonInteractive -File clients/examples/query.ps1 'count games' > "$tmp/ps.out" \
  && grep -q '"count": "4"' "$tmp/ps.out" \
  && GPV_TOKEN=$GPV_TOKEN_READ pwsh -NoProfile -NonInteractive -Command \
    '$r = & ./clients/examples/query.ps1 "count games" | ConvertFrom-Json; if ([UInt64]::Parse($r.count) -ne 4) { exit 1 }' \
  && echo "OK: clients/examples/query.ps1 (PowerShell $(pwsh -NoProfile -c '$PSVersionTable.PSVersion.ToString()'))" \
  || { echo "FAIL: PowerShell example" >&2; status=1; }
# The package gpv from its wheel (both connections), in a fresh venv.
rm -rf target/wheels
maturin build -q --release -m crates/gpv-py/Cargo.toml -o target/wheels
venv=$(mktemp -d)
python3 -m venv --without-pip "$venv"
site=$("$venv/bin/python" -c 'import sysconfig; print(sysconfig.get_paths()["purelib"])')
python3 -m zipfile -e target/wheels/gpv-*manylinux*.whl "$site"
(cd "$venv" && "$venv/bin/python" /work/tests/http/test_client.py) || status=$?
rm -rf "$venv"
kill -TERM "$cpid"; wait "$cpid" || status=$?
# TypeScript/JavaScript: build the package (typescript pinned) and test
# the compiled ESM on Node.
(cd clients/ts && npm ci --no-audit --no-fund --silent && node_modules/.bin/tsc -p tsconfig.json \
  && node --test test/*.test.js) || status=$?
kill -TERM "$tpid"; wait "$tpid" || status=$?
# Local mode and the page (/ui): a reader of the writer's base, without
# token, on the loopback; then the page in headless Chromium, which must
# fill the table of moves from /v1/explore.
"$bin" --local "$tmp/base" --port 18795 > "$tmp/local.log" 2>&1 &
lpid=$!
for i in $(seq 50); do GPV_LISTEN=127.0.0.1:18795 "$bin" --probe && break || sleep 0.2; done
GPV_URL_LOCAL=http://127.0.0.1:18795 python3 -I tests/http/test_local.py || status=$?
grep -q "local mode: reads without a token" "$tmp/local.log" || { echo "FAIL: local mode not logged" >&2; status=1; }
"$bin" --local "$tmp/nowhere" --port 18796 > "$tmp/local2.log" 2>&1 && { echo "FAIL: --local on a missing base" >&2; status=1; }
grep -q "no GP-V base here" "$tmp/local2.log" || { echo "FAIL: missing base not said" >&2; status=1; }
timeout 60 chromium --headless=new --no-sandbox --disable-gpu --disable-dev-shm-usage --no-first-run \
  --user-data-dir="$tmp/chrome-ui" --virtual-time-budget=10000 --dump-dom http://127.0.0.1:18795/ui \
  > "$tmp/ui.html" 2> "$tmp/ui-chrome.log" || true
python3 -I - "$tmp/ui.html" <<'PY' || status=1
import re, sys
dom = open(sys.argv[1], encoding="utf-8").read()
rows = re.findall(r"<tr[^>]*title=\"Jouer ([^\"]+)\"", dom)
summary = re.search(r'id="summary"[^>]*>([^<]*)<', dom)
squares = len(re.findall(r'<div class="[ld][ "]', dom))
if not rows or not summary or "4 partie" not in summary.group(1) or squares != 64:
    sys.exit(f"FAIL (page): moves {rows}, summary {summary and summary.group(1)!r}, squares {squares}")
print(f"OK: page /ui in Chromium: {len(rows)} move(s) ({', '.join(rows)}), 64 squares")
PY
kill -TERM "$lpid"; wait "$lpid" || status=$?
# Read-only server beside the writer: personal tokens
# (api_read_token_NAME), named in the log, never shown; the server follows
# the generations the writer publishes.
mkdir -p "$tmp/public-secrets"
cp "$tmp/secrets/api_read_token" "$tmp/public-secrets/"
head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$tmp/public-secrets/api_read_token_testeur1"
GPV_BASE="$tmp/base" GPV_WRITE=0 GPV_CREATE=0 GPV_LISTEN=127.0.0.1:18799 GPV_TOKEN_DIR="$tmp/public-secrets" \
  "$bin" > "$tmp/public.log" 2>&1 &
ppid=$!
for i in $(seq 50); do GPV_LISTEN=127.0.0.1:18799 "$bin" --probe && break || sleep 0.2; done
GPV_URL_PUBLIC=http://127.0.0.1:18799 GPV_TOKEN_PERSONAL=$(cat "$tmp/public-secrets/api_read_token_testeur1") \
  python3 -I - <<'PY' || status=1
import json, os, time, urllib.error, urllib.request
pub, w = os.environ["GPV_URL_PUBLIC"], os.environ["GPV_URL"]
def call(url, path, token, body=None, ctype="application/json"):
    h = {"Authorization": "Bearer " + token}
    if body is not None:
        h["Content-Type"] = ctype
    req = urllib.request.Request(url + path, data=body, method="POST" if body is not None else "GET", headers=h)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e:
        return e.code, None
count = lambda url, t: call(url, "/v1/query", t, json.dumps({"query": "count games"}).encode())
mine = os.environ["GPV_TOKEN_PERSONAL"]
s, before = count(pub, mine)
assert s == 200, s
assert call(pub, "/v1/import", mine, b"x", "application/x-chess-pgn")[0] in (401, 403)
assert call(pub, "/v1/query", "x" * 64, b"{}")[0] == 401
pgn = b'[White "Follow"]\n[Black "Me"]\n[Result "1-0"]\n\n1. e4 1-0\n'
assert call(w, "/v1/import?origin=follow.pgn", os.environ["GPV_TOKEN_IMPORT"], pgn, "application/x-chess-pgn")[0] == 200
for _ in range(40):
    after = count(pub, mine)[1]
    if int(after["count"]) == int(before["count"]) + 1:
        break
    time.sleep(0.5)
else:
    raise SystemExit(f"FAIL: the read-only server did not follow: {before['count']} then {after['count']}")
print("OK: read-only server: personal token, nothing written, generation followed")
PY
grep -q "POST /v1/query 200 [0-9]* ms read:testeur1" "$tmp/public.log" || { echo "FAIL: personal token not named in the log" >&2; status=1; }
grep -q "base generation .*, followed" "$tmp/public.log" || { echo "FAIL: following not logged" >&2; status=1; }
grep -qF "$(cat "$tmp/public-secrets/api_read_token_testeur1")" "$tmp/public.log" && { echo "FAIL: token in the log" >&2; status=1; }
kill -TERM "$ppid"; wait "$ppid" || status=$?
# Browser (SDK04): the compiled client in headless Chromium, from a page on
# http://127.0.0.1:18793, against a server that allows that origin; the
# writer server (no origin allowed) serves as the CORS refusal.
GPV_BASE="$tmp/base4" GPV_LISTEN=127.0.0.1:18792 GPV_TOKEN_DIR="$tmp/secrets" \
  GPV_BACKUP_DIR="$tmp/backups" GPV_ALLOWED_ORIGINS=http://127.0.0.1:18793 \
  "$bin" > "$tmp/browser-server.log" 2>&1 &
bpid=$!
for i in $(seq 50); do GPV_LISTEN=127.0.0.1:18792 "$bin" --probe && break || sleep 0.2; done
web="$tmp/web"
mkdir -p "$web"
cp tests/http/browser/index.html tests/http/browser/contract.browser.js tests/fixtures/contract.pgn "$web/"
cp clients/ts/dist/index.js "$web/gpv.js"
python3 -I -c 'import json, os, sys; json.dump({"url": "http://127.0.0.1:18792", "refused_url": os.environ["GPV_URL"],
  "tokens": {k: os.environ["GPV_TOKEN_" + k.upper()] for k in ("read", "import", "admin")}}, open(sys.argv[1], "w"))' "$web/config.json"
python3 -I tests/http/browser/serve.py "$web" 18793 "$tmp/browser.json" &
wpid=$!
# --no-sandbox: unprivileged container without user namespaces; the page
# is local test content only.
chromium --headless=new --no-sandbox --disable-gpu --disable-dev-shm-usage --no-first-run \
  --user-data-dir="$tmp/chrome" http://127.0.0.1:18793/index.html > "$tmp/chrome.log" 2>&1 &
chpid=$!
for i in $(seq 300); do [ -s "$tmp/browser.json" ] && break; sleep 0.2; done
kill "$chpid" "$wpid" 2>/dev/null || true
wait "$chpid" "$wpid" 2>/dev/null || true
kill -TERM "$bpid"; wait "$bpid" || status=$?
python3 -I - "$tmp/browser.json" <<'PY' || status=1
import json, sys
try:
    r = json.load(open(sys.argv[1]))
except (OSError, ValueError):
    sys.exit("FAIL: no result from the browser")
bad = [x for x in r["results"] if not x["ok"]]
for x in bad:
    print("FAIL (browser):", x["name"], x["detail"][:300], file=sys.stderr)
if bad or len(r["results"]) < 19:
    sys.exit(1)
ua = r["userAgent"].split("Chrome/")[1].split(" ")[0] if "Chrome/" in r["userAgent"] else r["userAgent"]
print(f"OK: TypeScript client in Chromium {ua}, {len(r['results'])} checks")
PY
kill -TERM "$pid" ${big:+"$big"}
wait "$pid"; code=$?
[ -n "$big" ] && wait "$big" || true
echo "server exit code after SIGTERM: $code"
grep -q "stopping: no new writes" "$tmp/server.log" && grep -q " stopped$" "$tmp/server.log"
for s in read import admin; do
  if grep -qF "$(cat "$tmp/secrets/api_${s}_token")" "$tmp/server.log" "$tmp/big.log" 2>/dev/null; then
    echo "FAIL: a token appears in the logs" >&2; status=1
  fi
done
if grep -q "Nobody\|carlsen\|Alpha" "$tmp/server.log"; then
  echo "FAIL: query text or a name appears in the logs" >&2; status=1
fi
# FIN16: forced stop. A query longer than the stop delay keeps the
# server busy; SIGTERM must end the process at the delay (exit 1, logged),
# and the base must reopen at once (no writer state left behind).
if [ -f /data/bases/pgnmentor/CURRENT ]; then
  GPV_BASE=/data/bases/pgnmentor GPV_WRITE=0 GPV_CREATE=0 GPV_LISTEN=127.0.0.1:18791 \
    GPV_TOKEN_DIR="$tmp/secrets" GPV_QUERY_TIMEOUT_S=600 GPV_SHUTDOWN_TIMEOUT_S=1 \
    "$bin" > "$tmp/forced.log" 2>&1 &
  fpid=$!
  for i in $(seq 100); do GPV_LISTEN=127.0.0.1:18791 "$bin" --probe && break || sleep 0.2; done
  curl -s -m 120 -o /dev/null -H "Authorization: Bearer $GPV_TOKEN_READ" -H "Content-Type: application/json" \
    -d '{"query": "count games where plies > 0"}' http://127.0.0.1:18791/v1/query &
  qpid=$!
  sleep 2
  t0=$(date +%s%N)
  fcode=0
  kill -TERM "$fpid"; wait "$fpid" || fcode=$?
  ms=$(( ($(date +%s%N) - t0) / 1000000 ))
  kill "$qpid" 2>/dev/null || true; wait "$qpid" 2>/dev/null || true
  if [ "$fcode" = 1 ] && [ "$ms" -lt 4000 ] && grep -q "stop timeout reached" "$tmp/forced.log"; then
    echo "OK: forced stop after the delay (${ms} ms, exit 1)"
  else
    echo "FAIL: forced stop (exit $fcode, ${ms} ms)" >&2; cat "$tmp/forced.log" >&2; status=1
  fi
  GPV_BASE=/data/bases/pgnmentor GPV_WRITE=0 GPV_CREATE=0 GPV_LISTEN=127.0.0.1:18791 \
    GPV_TOKEN_DIR="$tmp/secrets" "$bin" > "$tmp/reopen.log" 2>&1 &
  rpid=$!
  ok=1
  for i in $(seq 100); do GPV_LISTEN=127.0.0.1:18791 "$bin" --probe && { ok=0; break; } || sleep 0.2; done
  kill -TERM "$rpid"; wait "$rpid" || true
  [ "$ok" = 0 ] && echo "OK: base reopened after a forced stop" || { echo "FAIL: reopen" >&2; status=1; }
fi
# More load than the server accepts (TEST-8), with small limits.
if [ -f /data/bases/pgnmentor/CURRENT ]; then
  GPV_BASE=/data/bases/pgnmentor GPV_WRITE=0 GPV_CREATE=0 GPV_LISTEN=127.0.0.1:18794 \
    GPV_TOKEN_DIR="$tmp/secrets" GPV_MAX_INFLIGHT=2 GPV_MAX_QUEUE=4 GPV_MAX_CONNECTIONS=64 \
    GPV_HEADER_TIMEOUT_S=2 GPV_QUERY_TIMEOUT_S=3 "$bin" > "$tmp/overload.log" 2>&1 &
  opid=$!
  for i in $(seq 100); do GPV_LISTEN=127.0.0.1:18794 "$bin" --probe && break || sleep 0.2; done
  GPV_OVERLOAD=127.0.0.1:18794 GPV_OVERLOAD_PID=$opid python3 tests/http/test_overload.py \
    && echo "OK: overload" || { tail -5 "$tmp/overload.log" >&2; status=1; }
  kill -TERM "$opid"; wait "$opid" || status=$?
else
  echo "SKIP: overload (no /data/bases/pgnmentor here)"
fi
echo "--- server log (first lines)"; head -5 "$tmp/server.log"
[ "$code" = 0 ] && [ "$status" = 0 ] && echo "OK: HTTP acceptance"
exit $(( code | status ))
