"""Fills the base of a running GP-V service through its HTTP API.

    python3 -I tools/import_http.py http://gpv:8787 /data/corpus/pgnmentor/pgn STATE \
        --token-file FILE [--partial] [--keep-prefix] [--only LIST]

Each *.pgn / *.pgn.zst file below the directory is sent to /v1/import,
with its relative path as origin, using the import token read from FILE
(never printed). The dev container holds no token of the service: give
the tool one only for the time of an import. Resumable: the files
already imported are listed in STATE, one per line, appended after each
success; a rerun skips them. One log line per file. Stops at the first
failure (the server publishes what was durable; see docs/HTTP.md).

--partial and --keep-prefix are the import options of the API (keep the
legal prefix of a game with an illegal move: user decision Q3, 4 December
2026). --only LIST restricts to the files named in LIST (one per line,
relative or absolute). Sending a source again is safe: what it already
published is skipped, the rest is published.
"""
import json
import pathlib
import sys
import time
import urllib.error
import urllib.parse
import urllib.request


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """The token is never sent to another address."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def main() -> int:
    args = sys.argv[1:]
    if len(args) < 3 or "--token-file" not in args[:-1]:
        print(__doc__, file=sys.stderr)
        return 2
    opener = urllib.request.build_opener(NoRedirect)
    url, root, state = args[0].rstrip("/"), pathlib.Path(args[1]), pathlib.Path(args[2])
    opts = {}
    if "--partial" in args:
        opts["partial"] = "true"
    if "--keep-prefix" in args:
        opts["keep_prefix"] = "true"
    only = None
    if "--only" in args:
        names = pathlib.Path(args[args.index("--only") + 1]).read_text().split("\n")
        only = {n.removeprefix(str(root) + "/") for n in names if n}
    token = pathlib.Path(args[args.index("--token-file") + 1]).read_text().strip()
    done = set(state.read_text().split("\n")) if state.exists() else set()
    files = sorted(p for p in root.rglob("*") if p.is_file() and p.name.endswith((".pgn", ".pgn.zst")))
    if only is not None:
        files = [p for p in files if str(p.relative_to(root)) in only]
    todo = [p for p in files if str(p.relative_to(root)) not in done]
    print(f"{len(files)} files, {len(files) - len(todo)} already imported, {len(todo)} to go", flush=True)
    t0 = time.monotonic()
    sent = 0
    for i, p in enumerate(todo, 1):
        rel = str(p.relative_to(root))
        data = p.read_bytes()
        ctype = "application/zstd" if data[:4] == b"\x28\xb5\x2f\xfd" else "application/x-chess-pgn"
        req = urllib.request.Request(
            f"{url}/v1/import?" + urllib.parse.urlencode({"origin": rel, **opts}), data=data, method="POST",
            headers={"Authorization": "Bearer " + token, "Content-Type": ctype})
        t = time.monotonic()
        try:
            with opener.open(req, timeout=3600) as r:
                out = json.loads(r.read())
        except urllib.error.HTTPError as e:
            print(f"FAIL {rel}: HTTP {e.code} {e.read()[:300]!r}", flush=True)
            return 1
        except OSError as e:
            print(f"FAIL {rel}: {e}", flush=True)
            return 1
        with state.open("a") as f:
            f.write(rel + "\n")
        sent += len(data)
        el = time.monotonic() - t0
        if "housekeeping_error" in out:
            print(f"WARN {rel}: housekeeping: {out['housekeeping_error']}", flush=True)
        print(f"[{i}/{len(todo)}] {rel} {len(data) / 1e6:.1f} MB {time.monotonic() - t:.1f}s "
              f"gen {out['generation']} versions {out['stats']['versions']} "
              f"({sent / 1e6 / el:.1f} MB/s)", flush=True)
    print(f"OK: {len(todo)} files in {time.monotonic() - t0:.0f}s", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
