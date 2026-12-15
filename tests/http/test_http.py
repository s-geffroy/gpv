"""Contract of the HTTP API (S3.9), with raw HTTP only (urllib): what any
client sees. Run by tests/http/run.sh, which starts the servers.
Environment: GPV_URL, GPV_URL_BIG (read-only server on PGN Mentor, short
timeout), GPV_TOKEN_READ, GPV_TOKEN_IMPORT, GPV_TOKEN_ADMIN.
"""

import json
import os
import unittest
import urllib.error
import urllib.request

# The fixture of the C, Python and HTTP acceptances.
PGN = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "fixtures",
                        "contract.pgn"), encoding="utf-8").read()

URL = os.environ["GPV_URL"]
BIG = os.environ.get("GPV_URL_BIG")
T = {s: os.environ[f"GPV_TOKEN_{s.upper()}"] for s in ("read", "import", "admin")}


RECORD = os.environ.get("GPV_RECORD")


def call(method, path, body=None, token="read", headers=None, url=URL, ctype="application/json"):
    h = dict(headers or {})
    if token:
        h["Authorization"] = "Bearer " + T.get(token, token)
    data = None
    if body is not None:
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        h["Content-Type"] = ctype
    req = urllib.request.Request(url + path, data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            raw, status, hdrs = r.read(), r.status, r.headers
    except urllib.error.HTTPError as e:
        raw, status, hdrs = e.read(), e.code, e.headers
    ct = hdrs.get("Content-Type", "")
    out = json.loads(raw) if ct.startswith("application/json") else raw
    if RECORD:
        # Review 2026-12-10, API-5/8: every answer is checked afterwards
        # against the contract (openapi_validate.py): status declared,
        # body as its schema says.
        with open(RECORD, "a", encoding="utf-8") as f:
            f.write(json.dumps({"method": method, "path": path.split("?")[0], "status": status,
                                "content_type": ct.split(";")[0],
                                "body": out if isinstance(out, (dict, list)) else None}) + "\n")
    if status == 200 and isinstance(out, dict) and path.startswith(DATA_ROUTES):
        stray = sorted(set(int_keys(out)) - {"ply", "checked", "confirmed", "lowest", "highest"})
        assert not stray, f"{path}: integers outside int64_fields: {stray}"
    return status, out, hdrs


# Routes whose results come from the base: identifiers and counters must
# be decimal strings (A04); only small bounded ones stay numbers.
DATA_ROUTES = ("/v1/stats", "/v1/content", "/v1/query", "/v1/explore", "/v1/import", "/v1/curate",
               "/v1/admin/")


def int_keys(v, key=None):
    if isinstance(v, bool):
        return
    if isinstance(v, int):
        yield key
    elif isinstance(v, dict):
        for k, x in v.items():
            yield from int_keys(x, k)
    elif isinstance(v, list):
        for x in v:
            yield from int_keys(x, key)


class Contract(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        s, r, _ = call("POST", "/v1/import?origin=abi.pgn", PGN.encode(), token="import",
                       ctype="application/x-chess-pgn")
        assert s == 200, r
        cls.imported = r

    def test_totals_built_by_the_import(self):
        # The base starts empty: its first import builds the totals (S4).
        self.assertGreater(int(self.imported["aggregate"]["snapshot"]["cells"]), 0)
        self.assertNotIn("aggregate_error", self.imported)

    def test_discovery_from_the_address_alone(self):
        # A client that knows only the address: GET /, then what it lists.
        s, index, _ = call("GET", "/", token=None)
        self.assertEqual(s, 200)
        ops = {(o["method"], o["path"]): o["scope"] for o in index["operations"]}
        contract = call("GET", index["contract"], token=None)[1]
        self.assertEqual(set(ops), {(m.upper(), p) for p, ms in contract["paths"].items() for m in ms})
        self.assertIsNone(ops[("GET", "/v1/language")])
        self.assertEqual(ops[("POST", "/v1/query")], "read")
        self.assertEqual(ops[("POST", "/v1/curate")], "admin")
        # The announced scope is the one asked: without token, every
        # operation with a scope answers 401, the others do not.
        for (m, p), scope in ops.items():
            got = call(m, p.replace("{id}", "0"), b"" if m == "POST" else None, token=None)[0]
            self.assertEqual(got == 401, scope is not None, (m, p, scope, got))
        self.assertIn("GET /", call("GET", "/v1/nowhere", token=None)[1]["error"]["message"])
        # Every example the language gives runs on this server.
        lang = call("GET", "/v1/language", token=None)[1]
        queries = [x["example"] for x in lang["asks"]] + [x["query"] for x in lang["examples"]]
        queries += ["games where " + x["example"] for x in lang["conditions"]]
        for q in queries:
            s, page, _ = call("POST", "/v1/query", {"query": q})
            if " id " in q and s == 400:  # a number this base does not have
                self.assertIn(": no ", page["error"]["message"], q)
                continue
            self.assertEqual(s, 200, (q, page))
        # What the base holds agrees with the queries.
        c = call("GET", "/v1/content")[1]
        count = lambda q: call("POST", "/v1/query", {"query": "count games" + q})[1]["count"]
        self.assertEqual(c["games"], count(""))
        for r in c["results"]:
            if r["result"] != "?":
                self.assertEqual(r["games"], count(f' where result = "{r['result']}"'), r)
        for f in c["fields"]:
            if f["field"] in ("white", "black", "date", "result", "elo.white", "elo.black"):
                self.assertEqual(f["games"], count(f" where {f['field']} is not unknown"), f)

    def test_public_routes(self):
        self.assertEqual(call("GET", "/v1/health", token=None)[:2], (200, {"status": "ok"}))
        self.assertEqual(call("GET", "/v1/ready", token=None)[0], 200)
        s, v, _ = call("GET", "/v1/version", token=None)
        self.assertEqual(s, 200)
        self.assertEqual(v["api"], "1.2.0")
        self.assertIn("generation", v["int64_fields"])
        self.assertEqual(sorted(v["auth"]["scopes_configured"]), ["admin", "import", "read"])
        s, o, _ = call("GET", "/v1/openapi.json", token=None)
        self.assertEqual(o["openapi"], "3.1.0")

    def test_authentication_and_scopes(self):
        for token in (None, "x" * 40):
            s, e, h = call("GET", "/v1/stats", token=token)
            self.assertEqual((s, e["error"]["code"]), (401, "unauthorized"))
            self.assertEqual(h.get("WWW-Authenticate"), "Bearer")
        s, e, _ = call("POST", "/v1/import", b"x", token="read", ctype="application/x-chess-pgn")
        self.assertEqual((s, e["error"]["code"]), (403, "forbidden"))
        s, e, _ = call("POST", "/v1/curate", {"expected": "1", "op": {}, "author": "a"}, token="import")
        self.assertEqual(s, 403)
        self.assertEqual(call("GET", "/v1/stats", token="admin")[0], 200)  # admin > read

    def test_host_and_origin(self):
        s, e, _ = call("GET", "/v1/health", token=None, headers={"Host": "evil.example"})
        self.assertEqual((s, e["error"]["code"]), (403, "forbidden"))
        # A simple cross-origin request is refused too, not only preflights.
        s, e, _ = call("POST", "/v1/query", {"query": "games"}, headers={"Origin": "https://evil.example"})
        self.assertEqual(s, 403)
        s, _, h = call("GET", "/v1/health", token=None, headers={"Origin": "https://evil.example"})
        self.assertEqual(s, 403)
        self.assertIsNone(h.get("Access-Control-Allow-Origin"))

    def test_query_pages_and_int64(self):
        rows, after, pages = [], None, 0
        while True:
            body = {"query": "games limit 1"}
            if after:
                body["after"] = after
            s, p, _ = call("POST", "/v1/query", body)
            self.assertEqual(s, 200, p)
            self.assertIsInstance(p["generation"], str)
            rows += p["rows"]
            pages += 1
            after = p["next"]
            if not after:
                break
        self.assertEqual(len(rows), 4)
        self.assertTrue(all(isinstance(r["game"], str) and r["game"].isdigit() for r in rows))
        s, p, _ = call("POST", "/v1/query", {"query": 'occurrences where move "e4" limit 5'})
        self.assertTrue(all(isinstance(r["ply"], int) for r in p["rows"]))
        s, p, _ = call("POST", "/v1/query", {"query": "count games"})
        self.assertEqual(p["count"], "4")
        s, p, _ = call("POST", "/v1/query", {"query": "count games by result"})
        self.assertEqual(s, 200)
        self.assertEqual(sum(int(g["count"]) for g in p["groups"]), 4)
        self.assertTrue(p["groups_total"].isdigit())
        s, p, _ = call("POST", "/v1/query", {"query": 'games where white = "Nobody, Z."', "seed": "18446744073709551615"})
        self.assertTrue(p["certificate"]["empty"])
        self.assertIn(p["certificate"]["certainty"], ("certain", "uncertain"))
        self.assertEqual(p["certificate"]["sample"]["seed"], "18446744073709551615")
        self.assertEqual(p["certificate"]["verification"], "sample")
        s, p, _ = call("POST", "/v1/query", {"query": "count games", "verify": "none"})
        self.assertEqual((s, p["certificate"]["verification"]), (200, "none"))
        s, p, _ = call("POST", "/v1/query", {"query": "count games", "verify": "all"})
        self.assertEqual(s, 400, p)

    def test_explore(self):
        start = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -"
        s, e, _ = call("POST", "/v1/explore", {"fen": start})
        self.assertEqual(s, 200, e)
        self.assertEqual((e["to_move"], e["games"]), ("white", "4"))
        self.assertTrue(e["moves"])
        self.assertEqual(sum(int(m["games"]) for m in e["moves"]), 4)
        # Walk one move: the position after it is explored in turn, and the
        # games through it are at least those that played the move.
        m = e["moves"][0]
        s, n, _ = call("POST", "/v1/explore", {"fen": m["fen_after"], "limit": 2})
        self.assertEqual((s, n["to_move"]), (200, "black"))
        self.assertGreaterEqual(int(n["games"]), int(m["games"]))
        self.assertLessEqual(len(n["top_games"]), 2)
        s, g, _ = call("POST", "/v1/explore", {"fen": start, "move": m["san"], "limit": 500, "offset": "0"})
        self.assertEqual((s, len(g["top_games"])), (200, int(m["games"])))
        self.assertEqual(call("POST", "/v1/explore", {"fen": start}, token=None)[0], 401)
        for bad in ({"fen": "not a fen"}, {"fen": start, "limit": "x"}, {"position": start}):
            s, err, _ = call("POST", "/v1/explore", bad)
            self.assertEqual(s, 400, (bad, err))

    def test_page(self):
        s, html, h = call("GET", "/ui", token=None)
        self.assertEqual(s, 200)
        self.assertIn(b"/ui/app.js", html)
        self.assertIn("default-src 'none'", h["Content-Security-Policy"])
        self.assertEqual(h["X-Content-Type-Options"], "nosniff")
        for f, kind in (("/ui/app.js", "text/javascript"), ("/ui/app.css", "text/css")):
            s, _, h = call("GET", f, token=None)
            self.assertEqual((s, h["Content-Type"].split(";")[0]), (200, kind))

    def test_errors(self):
        s, e, _ = call("POST", "/v1/query", {"query": "games where ("})
        self.assertEqual((s, e["error"]["code"], e["error"]["engine_status"]), (400, "syntax", 10))
        s, e, _ = call("POST", "/v1/query", {"query": "games", "after": "nonsense"})
        self.assertEqual((s, e["error"]["code"]), (400, "cursor"))
        s, e, _ = call("POST", "/v1/query", {"query": "games", "bogus": 1})
        self.assertEqual((s, e["error"]["code"]), (400, "invalid"))
        s, e, _ = call("POST", "/v1/query", {"query": "games", "ir": {}})
        self.assertEqual(s, 400)
        s, e, _ = call("POST", "/v1/query", b"not json")
        self.assertEqual(s, 400)
        # Review 2026-12-10, API-2/3: the errors axum writes before a
        # handler runs come in the JSON envelope too.
        s, e, _ = call("POST", "/v1/query", {"query": "games " + "x" * (70 << 10)})
        self.assertEqual((s, e["error"]["code"]), (413, "too_large"))
        s, e, h = call("GET", "/v1/query")
        self.assertEqual((s, e["error"]["code"]), (405, "method_not_allowed"))
        self.assertIn("POST", h.get("Allow", ""))
        s, e, _ = call("POST", "/v1/import?bogus=1", b"x", token="import", ctype="application/x-chess-pgn")
        self.assertEqual((s, e["error"]["code"]), (400, "invalid"))
        s, e, _ = call("POST", "/v1/query", b"not json")
        self.assertEqual((s, e["error"]["code"]), (400, "invalid"))
        # Review 2026-12-10 (SEC-S1): the token is checked before the body
        # is read. An oversized body without a token, or with a token of
        # too low a scope, is refused for the token, not read to its size.
        s, e, _ = call("POST", "/v1/query", {"query": "games " + "x" * (70 << 10)}, token=None)
        self.assertEqual((s, e["error"]["code"]), (401, "unauthorized"))
        s, e, _ = call("POST", "/v1/import", b"x" * (70 << 10), token="read", ctype="application/x-chess-pgn")
        self.assertEqual((s, e["error"]["code"]), (403, "forbidden"))
        s, e, _ = call("GET", "/v1/nowhere")
        self.assertEqual((s, e["error"]["code"]), (404, "not_found"))

    def test_game(self):
        s, p, _ = call("POST", "/v1/query", {"query": 'games where black = "Beta, B"'})
        s, pgn, h = call("GET", f"/v1/versions/{p['rows'][0]['version']}/pgn")
        self.assertEqual(s, 200)
        self.assertEqual(h.get("Content-Type"), "application/x-chess-pgn")
        self.assertIn(b"Qxf7#", pgn)
        self.assertEqual(call("GET", "/v1/versions/999999/pgn")[0], 404)
        self.assertEqual(call("GET", "/v1/versions/abc/pgn")[0], 400)

    def test_export(self):
        # K29: Parquet or an Arrow IPC stream, read scope, bounded requests.
        s, data, h = call("POST", "/v1/export", {"table": "games"})
        self.assertEqual(s, 200)
        self.assertEqual(h.get("Content-Type"), "application/vnd.apache.parquet")
        self.assertEqual((data[:4], data[-4:]), (b"PAR1", b"PAR1"))
        self.assertIn(b"no GP-V certificate", data)
        s, data, h = call("POST", "/v1/export", {"query": 'games where black = "Beta, B"',
                                                 "table": "moves", "format": "arrow"})
        self.assertEqual(s, 200)
        self.assertEqual(h.get("Content-Type"), "application/vnd.apache.arrow.stream")
        self.assertEqual(data[:4], b"\xff\xff\xff\xff")
        for body in ({"table": "positions"}, {"table": "games", "format": "csv"},
                     {"table": "games", "query": "count games"}, {"table": "games", "x": 1}):
            s, e, _ = call("POST", "/v1/export", body)
            self.assertEqual((s, e["error"]["code"]), (400, "invalid"), body)
        self.assertEqual(call("POST", "/v1/export", {"table": "games"}, token=None)[0], 401)
        # Review 2026-12-10, SEC-S2: an export held in memory stops at
        # GPV_MAX_EXPORT_BYTES (64 bytes on the TS server: any Parquet file
        # is larger), and returns nothing.
        ts = os.environ.get("GPV_URL_TS")
        if ts:
            s, e, _ = call("POST", "/v1/export", {"table": "games"}, url=ts)
            self.assertEqual((s, e["error"]["code"]), (422, "too_large"), e)

    def test_curation(self):
        g = call("GET", "/v1/stats")[1]["generation"]
        s, r, _ = call("POST", "/v1/curate", {"expected": g, "op": {"CreatePlayer": {"player": 0}},
                                              "author": "op-1", "reason": "http"}, token="admin")
        self.assertEqual(s, 200, r)
        self.assertIsInstance(r["player"], str)
        s, e, _ = call("POST", "/v1/curate", {"expected": g, "op": {"CreateEvent": {"event": 0}},
                                              "author": "op-1"}, token="admin")
        self.assertEqual((s, e["error"]["code"]), (409, "stale"))

    def test_admin(self):
        s, v, _ = call("POST", "/v1/admin/verify", token="admin")
        self.assertEqual((s, v["problems"]), (200, []))
        for bad in ("../x", ".hidden", "a/b", ""):
            s, e, _ = call("POST", "/v1/admin/backup", {"name": bad}, token="admin")
            self.assertEqual(s, 400, bad)
        s, inv, _ = call("POST", "/v1/admin/backup", {"name": "b1"}, token="admin")
        self.assertEqual(s, 200, inv)
        s, e, _ = call("POST", "/v1/admin/backup", {"name": "b1"}, token="admin")
        # An existing backup is never overwritten: 409, its name, no path.
        self.assertEqual((s, e["error"]["code"]), (409, "conflict"))
        self.assertNotIn("/", e["error"]["message"])
        # Compaction (FIN04): one segment, same answers, admin only.
        q = {"query": "games where white ~ \"alpha\" or black ~ \"beta\""}
        _, before, _ = call("POST", "/v1/query", q)
        s, e, _ = call("POST", "/v1/admin/compact", token="import")
        self.assertEqual(s, 403)
        s, c, _ = call("POST", "/v1/admin/compact", token="admin")
        self.assertEqual(s, 200, c)
        self.assertEqual(c["segments_after"], "1")
        self.assertIsInstance(c["input_bytes"], str)
        _, after, _ = call("POST", "/v1/query", q)
        self.assertEqual([r["version"] for r in before["rows"]], [r["version"] for r in after["rows"]])
        s, v, _ = call("POST", "/v1/admin/verify", token="admin")
        self.assertEqual((s, v["problems"]), (200, []))
        # Reindex (S4): admin only; a base written by this version is
        # already covered, so nothing is rebuilt.
        s, e, _ = call("POST", "/v1/admin/reindex", token="import")
        self.assertEqual(s, 403)
        s, r, _ = call("POST", "/v1/admin/reindex", token="admin")
        self.assertEqual(s, 200, r)
        self.assertEqual(r["reindex"]["versions"], "0")
        # Totals (S4): admin only; a count then reads them.
        s, e, _ = call("POST", "/v1/admin/aggregate", token="import")
        self.assertEqual(s, 403)
        s, r, _ = call("POST", "/v1/admin/aggregate", token="admin")
        self.assertEqual(s, 200, r)
        self.assertGreater(int(r["aggregate"]["snapshot"]["cells"]), 0)
        s, r, _ = call("POST", "/v1/query", {"query": "explain count games where result = \"1-0\""}, token="admin")
        self.assertEqual(s, 200, r)
        self.assertIn("pre-aggregated", r["plan"]["reason"])
        # Collection (FIN10): admin only, report by default, keep >= 1.
        s, e, _ = call("POST", "/v1/admin/collect", {"keep": 1, "confirm": True}, token="import")
        self.assertEqual(s, 403)
        for bad in ({"keep": 0}, {"keep": 1, "force": True}):
            s, e, _ = call("POST", "/v1/admin/collect", bad, token="admin")
            self.assertEqual((s, e["error"]["code"]), (400, "invalid"), bad)
        s, dry, _ = call("POST", "/v1/admin/collect", {"keep": 1}, token="admin")
        self.assertEqual(s, 200, dry)
        self.assertFalse(dry["removed"])
        self.assertGreater(int(dry["files"]), 0)  # the segments the compaction replaced
        self.assertEqual(dry["keep"], "1")
        s, done, _ = call("POST", "/v1/admin/collect", {"keep": 1, "confirm": True}, token="admin")
        self.assertEqual(s, 200, done)
        self.assertTrue(done["removed"])
        self.assertEqual((done["files"], done["bytes"]), (dry["files"], dry["bytes"]))
        s, again, _ = call("POST", "/v1/admin/collect", {"keep": 1}, token="admin")
        self.assertEqual(again["files"], "0")
        _, after, _ = call("POST", "/v1/query", q)
        self.assertEqual([r["version"] for r in before["rows"]], [r["version"] for r in after["rows"]])
        s, v, _ = call("POST", "/v1/admin/verify", token="admin")
        self.assertEqual((s, v["problems"], v["leftovers"]), (200, [], []))

    @unittest.skipUnless(BIG, "no PGN Mentor server")
    def test_read_only_and_timeout(self):
        s, e, _ = call("POST", "/v1/import", b"x", token="import", url=BIG, ctype="application/x-chess-pgn")
        self.assertEqual((s, e["error"]["code"]), (403, "read_only"))
        s, e, _ = call("POST", "/v1/admin/compact", token="admin", url=BIG)
        self.assertEqual((s, e["error"]["code"]), (403, "read_only"))
        s, e, _ = call("POST", "/v1/admin/aggregate", token="admin", url=BIG)
        self.assertEqual((s, e["error"]["code"]), (403, "read_only"))
        s, e, _ = call("POST", "/v1/admin/reindex", token="admin", url=BIG)
        self.assertEqual((s, e["error"]["code"]), (403, "read_only"))
        s, e, _ = call("POST", "/v1/admin/collect", {"keep": 1}, token="admin", url=BIG)
        self.assertEqual((s, e["error"]["code"]), (403, "read_only"))
        s, e, _ = call("POST", "/v1/query", {"query": "count games where reaches pattern { white N on d5 }"}, url=BIG)
        self.assertEqual((s, e["error"]["code"]), (504, "timeout"))
        s, p, _ = call("POST", "/v1/query", {"query": 'games where white = "Nobody, Z."'}, url=BIG)
        self.assertEqual(s, 200)
        self.assertEqual(p["certificate"]["domain"], "4806573")


if __name__ == "__main__":
    unittest.main(verbosity=2)
