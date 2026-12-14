"""Parity of the two connections of the package gpv (SDK02, AT26): the
embedded binding (gpv.open) and the HTTP client (gpv.connect) give the
same results on the same fixture. Run by tests/http/run.sh with the
installed wheel and a server on a fresh base (GPV_URL_CLIENT).
"""

import http.server
import os
import shutil
import tempfile
import threading
import unittest

import gpv

URL = os.environ["GPV_URL_CLIENT"]
TOKENS = {s: os.environ[f"GPV_TOKEN_{s.upper()}"] for s in ("read", "import", "admin")}
PGN = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "fixtures",
                        "contract.pgn"), encoding="utf-8").read()

QUERIES = [
    "games limit 2",
    "count games",
    'games where white = "Alpha, A"',
    'games where white = "Nobody, Z."',
    'occurrences where move "e4" limit 3',
    'moves where move "e4"',
    'games where date certain in 2001..2002',
    'explain games where black = "Gamma, C"',
]


def normal(page):
    """A page without what names the base itself."""
    page = dict(page)
    page.pop("base", None)
    return page


class Parity(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp(prefix="gpv-parity-")
        gpv.create(cls.tmp + "/b")
        cls.local = gpv.open(cls.tmp + "/b", write=True)
        cls.remote = gpv.connect(URL, token=TOKENS["admin"])
        cls.reader = gpv.connect(URL, token=TOKENS["read"])
        a = cls.local.import_pgn(PGN, origin="contract.pgn")
        b = cls.remote.import_pgn(PGN, origin="contract.pgn")
        assert a["generation"] == b["generation"], (a, b)

    @classmethod
    def tearDownClass(cls):
        cls.local.close()
        cls.remote.close()
        shutil.rmtree(cls.tmp)

    def test_same_pages(self):
        for q in QUERIES:
            with self.subTest(q=q):
                a = self.local.query(q, seed=11, unknown=True)
                b = self.reader.query(q, seed=11, unknown=True)
                self.assertEqual(normal(a), normal(b))
                self.assertIsInstance(b["generation"], int)

    def test_same_rows_through_pages(self):
        self.assertEqual(list(self.local.rows("games limit 1")),
                         list(self.reader.rows("games limit 1")))

    def test_same_games_and_stats(self):
        for r in self.local.query("games")["rows"]:
            self.assertEqual(self.local.game(r["version"]), self.reader.game(r["version"]))
        a, b = self.local.stat(), self.reader.stat()
        for k in ("generation", "versions", "observations", "position_occurrences"):
            self.assertEqual(a.get(k), b.get(k), k)

    def test_same_discovery(self):
        a, b = self.local.content(), self.reader.content()
        self.assertEqual(a, b)
        self.assertGreater(a["games"], 0)
        self.assertEqual(self.local.language(), self.reader.language())

    def test_same_export(self):
        # Same rows; only the base identifier in the metadata differs.
        for table in ("games", "moves"):
            a = self.local.export_parquet(self.tmp + "/l.parquet", table=table)
            b = self.reader.export_parquet(self.tmp + "/r.parquet", table=table)
            self.assertEqual(a, b, table)
        for c in (self.local, self.reader):
            with self.assertRaises(gpv.InvalidError):
                c.export_parquet(self.tmp + "/x.parquet", table="positions")

    def test_same_errors(self):
        for conn in (self.local, self.reader):
            with self.assertRaises(gpv.QuerySyntaxError):
                conn.query("games where (")
            with self.assertRaises(gpv.CursorError):
                conn.query("games", after="nonsense")
            with self.assertRaises(gpv.NotFoundError):
                conn.game(999999)
            c = gpv.Cancel()
            c.set()
            with self.assertRaises(gpv.CancelledError):
                conn.query("games", cancel=c)

    def test_same_curation(self):
        for conn in (self.local, self.remote):
            g = conn.generation
            r = conn.curate({"CreatePlayer": {"player": 0}}, author="op-1", expected=g)
            self.assertIsInstance(r["player"], int)
            with self.assertRaises(gpv.StaleError):
                conn.curate({"CreateEvent": {"event": 0}}, author="op-1", expected=g)
        self.assertEqual(self.local.generation, self.remote.generation)

    def test_http_only_errors(self):
        with self.assertRaises(gpv.UnauthorizedError):
            gpv.connect(URL, token="x" * 40).stat()
        with self.assertRaises(gpv.ForbiddenError):
            self.reader.import_pgn(PGN)
        with self.assertRaises(gpv.UnsupportedError):
            self.reader.package("/tmp/x")
        with self.assertRaises(gpv.TransportError):
            gpv.connect("http://127.0.0.1:9", token="x", timeout=2)
        self.assertNotIn(TOKENS["read"], repr(self.reader))

    def test_batch_is_the_servers(self):
        with self.assertRaises(gpv.InvalidError):
            self.remote.import_pgn(PGN, batch_mib=64)

    def test_redirect_refused(self):
        # Review 2026-12-10, SEC2-4: the token follows no redirect.
        seen = []

        class Target(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                seen.append(self.headers.get("Authorization"))
                self.send_response(200)
                self.end_headers()

            def log_message(self, *a):
                pass

        target = http.server.HTTPServer(("127.0.0.1", 0), Target)

        class Redirect(Target):
            def do_GET(self):
                self.send_response(302)
                self.send_header("Location", f"http://127.0.0.1:{target.server_port}/v1/version")
                self.end_headers()

        front = http.server.HTTPServer(("127.0.0.1", 0), Redirect)
        for s in (target, front):
            threading.Thread(target=s.serve_forever, daemon=True).start()
        try:
            with self.assertRaisesRegex(gpv.TransportError, "redirect"):
                gpv.connect(f"http://127.0.0.1:{front.server_port}", token="t" * 40)
            self.assertEqual(seen, [])
        finally:
            for s in (target, front):
                s.shutdown()
                s.server_close()

    def test_int64_exact(self):
        big = 18446744073709551615  # 2^64 - 1, beyond 2^53
        p = self.reader.query('games where white = "Nobody, Z."', seed=big)
        self.assertEqual(p["certificate"]["sample"]["seed"], big)


if __name__ == "__main__":
    unittest.main(verbosity=2)
