"""Acceptance of the native Python binding (AAPI08, S3.8).

Run by tests/python/run.sh against the wheel it builds and installs:
the same cases as the C program tests/abi/abi_test.c, through the
public API of the package ``gpv``.
"""

import os
import shutil
import tempfile
import threading
import unittest

import gpv

PGN = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "fixtures",
                        "contract.pgn"), encoding="utf-8").read()


class Binding(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="gpv-py-")
        self.dir = os.path.join(self.tmp, "base")
        gpv.create(self.dir)
        with gpv.open(self.dir, write=True) as db:
            r = db.import_pgn(PGN, origin="abi.pgn")
            self.assertGreater(r["generation"], 0)

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def test_versions(self):
        self.assertEqual(gpv.abi_version(), 2)
        self.assertGreater(gpv.format_version(), 0)
        self.assertTrue(gpv.__version__)

    def test_pages_and_game(self):
        with gpv.open(self.dir) as db:
            self.assertFalse(db.writer)
            rows = list(db.rows("games limit 1"))
            self.assertEqual(len(rows), 4)
            page = db.query('games where black = "Beta, B"')
            pgn = db.game(page["rows"][0]["version"])
            self.assertIn(b"Qxf7#", pgn)
            with self.assertRaises(gpv.NotFoundError):
                db.game(999999)
            self.assertEqual(db.query("count games")["count"], 4)

    def test_export(self):
        # K29: Parquet without pyarrow; the notice travels in the file.
        dest = os.path.join(self.tmp, "games.parquet")
        with gpv.open(self.dir) as db:
            size = db.export_parquet(dest)
            data = open(dest, "rb").read()
            self.assertEqual(len(data), size)
            self.assertEqual((data[:4], data[-4:]), (b"PAR1", b"PAR1"))
            self.assertIn(b"no GP-V certificate", data)
            moves = db.export_parquet(os.path.join(self.tmp, "m.parquet"), table="moves")
            self.assertGreater(moves, 0)
            with self.assertRaises(gpv.InvalidError):
                db.export_parquet(dest, table="positions")
            with self.assertRaises(gpv.InvalidError):
                db.export_parquet(dest, query="count games")
            try:
                import pyarrow  # noqa: F401
            except ImportError:
                with self.assertRaises(ImportError):
                    db.to_arrow()
            else:
                t = db.to_arrow('games where black = "Beta, B"')
                self.assertEqual(t.num_rows, 1)
                self.assertIn(b"gpv.notice", t.schema.metadata)

    def test_certificate(self):
        with gpv.open(self.dir) as db:
            empty = db.query('games where white = "Nobody, Z."')
            self.assertTrue(empty["certificate"]["empty"])
            self.assertEqual(empty["certificate"]["certainty"], "certain")
            grouped = db.query("count games by result")
            self.assertEqual(sum(g["count"] for g in grouped["groups"]), grouped["count"])
            newest = db.query("games order by date desc limit 1")
            self.assertEqual(len(newest["rows"]), 1)
            page = db.query('games where white = "Alpha, A"', seed=3)
            self.assertEqual(len(page["rows"]), 2)
            self.assertEqual(page["certificate"]["sample"]["seed"], 3)
            self.assertEqual(page["certificate"]["verification"], "sample")
            for v in ("none", "full"):
                c = db.query('games where white = "Alpha, A"', verify=v)["certificate"]
                self.assertEqual(c["verification"], v)
            c = db.query('count games where white = "Alpha, A" verify none')["certificate"]
            self.assertEqual(c["verification"], "none")

    def test_errors(self):
        with gpv.open(self.dir) as db:
            with self.assertRaises(gpv.QuerySyntaxError) as e:
                db.query("games where (")
            self.assertEqual(e.exception.code, 10)
            with self.assertRaises(gpv.CursorError):
                db.query("games", after="nonsense")
            with self.assertRaises(gpv.InvalidError):
                db.import_pgn(PGN)  # a reader does not write
        with self.assertRaises(gpv.StorageError):
            gpv.open(os.path.join(self.tmp, "absent"))
        db = gpv.open(self.dir)
        db.close()
        self.assertTrue(db.closed)
        with self.assertRaises(gpv.InvalidError):
            db.query("games")

    def test_single_writer(self):
        with gpv.open(self.dir, write=True):
            with self.assertRaises(gpv.LockedError):
                gpv.open(self.dir, write=True)
            with gpv.open(self.dir) as reader:
                self.assertEqual(reader.query("count games")["count"], 4)
        with gpv.open(self.dir, write=True) as again:
            self.assertTrue(again.writer)

    def test_cancel(self):
        with gpv.open(self.dir) as db:
            c = gpv.Cancel()
            c.set()
            with self.assertRaises(gpv.CancelledError):
                db.query("games", cancel=c)
            c.reset()
            self.assertEqual(len(db.query("games", cancel=c)["rows"]), 4)

    def test_threads(self):
        with gpv.open(self.dir) as db:
            expected = db.query('games where white = "Alpha, A"', seed=7)
            bad = []

            def reader():
                for _ in range(40):
                    if db.query('games where white = "Alpha, A"', seed=7) != expected:
                        bad.append(1)

            threads = [threading.Thread(target=reader) for _ in range(8)]
            for t in threads:
                t.start()
            for t in threads:
                t.join()
            self.assertEqual(bad, [])

    def test_curation(self):
        with gpv.open(self.dir, write=True) as db:
            g = db.generation
            p = db.curate({"CreatePlayer": {"player": 0}}, author="op-1", reason="test",
                          expected=g)
            alias = {"AddAlias": {"player": p["player"], "alias": {
                "name": "Alpha, A", "kind": "Primary", "source": "test"}}}
            with self.assertRaises(gpv.StaleError):
                db.curate(alias, author="op-1", expected=g)
            r = db.curate(alias, author="op-1")
            self.assertGreater(r["generation"], p["generation"])

    @unittest.skipUnless(hasattr(os, "fork"), "fork")
    def test_fork(self):
        db = gpv.open(self.dir, write=True)
        pid = os.fork()
        if pid == 0:
            code = 1
            try:
                db.generation
            except gpv.ForkedError:
                code = 0
            except BaseException:
                code = 2
            os._exit(code)
        _, status = os.waitpid(pid, 0)
        self.assertEqual(os.waitstatus_to_exitcode(status), 0)
        # The parent still writes: the child did not release its lock.
        db.curate({"CreateEvent": {"event": 0}}, author="op-1")
        db.close()

    def test_admin_and_packages(self):
        pkg = os.path.join(self.tmp, "base.gpvpkg")
        with gpv.open(self.dir, write=True) as db:
            self.assertEqual(db.verify()["problems"], [])
            self.assertIn("generation", db.stat())
            db.backup(os.path.join(self.tmp, "backup"))
            db.package(pkg)
        unpacked = os.path.join(self.tmp, "unpacked")
        gpv.unpack(pkg, unpacked)
        for path in (pkg, unpacked):
            with gpv.open(path) as db:
                self.assertEqual(db.query("count games")["count"], 4)


if __name__ == "__main__":
    unittest.main(verbosity=2)
