"""DuckDB witness (docs/BANCS-PROTOCOLE.md §8): the SQLite witness schema,
copied into DuckDB, queried with the same SQL (sqlite_queries.py).

  python3 duckdb_witness.py build SQLITE.db DUCK.db
  python3 duckdb_witness.py query DUCK.db QUERIES.json WARM

The position key is the SQLite witness's (first 8 bytes of SHA-1 of the
4-field FEN, signed). Positions are stored sorted by key, so that DuckDB's
zone maps narrow a key lookup; no other index is declared. One JSON line
per measure on stdout. Runs in a separate process, never linked to GP-V.
"""
import hashlib
import json
import os
import sys
import time

import duckdb


def out(x):
    print(json.dumps(x), flush=True)


def key(fen):
    d = hashlib.sha1(" ".join(fen.split(" ")[:4]).encode()).digest()
    return int.from_bytes(d[:8], "big", signed=True)


def build(src, dst):
    if os.path.exists(dst):
        sys.exit(f"{dst} exists")
    t0 = time.time()
    db = duckdb.connect(dst)
    db.execute("INSTALL sqlite; LOAD sqlite")
    db.execute(f"ATTACH '{src}' AS s (TYPE sqlite, READ_ONLY)")
    db.execute("CREATE TABLE games AS SELECT * FROM s.games ORDER BY id")
    t1 = time.time()
    db.execute("CREATE TABLE positions AS SELECT * FROM s.positions ORDER BY key, game")
    t2 = time.time()
    db.execute("DETACH s")
    db.execute("CHECKPOINT")
    db.close()
    out({"kind": "build", "games_s": t1 - t0, "positions_s": t2 - t1,
         "total_s": time.time() - t0, "bytes": os.path.getsize(dst),
         "version": duckdb.__version__})


def query(path, qfile, warm):
    db = duckdb.connect(path, read_only=True)
    for q in json.load(open(qfile, encoding="utf-8")):
        args = [key(a["fen"]) if isinstance(a, dict) else a for a in q["args"]]
        sql = q["sql"].replace(" glob ", " GLOB ")
        db.execute(sql, args).fetchall()
        for i in range(warm):
            t0 = time.perf_counter()
            rows = db.execute(sql, args).fetchall()
            wall = time.perf_counter() - t0
            desc = [d[0] for d in db.description]
            n = rows[0][desc.index("n")] if rows and "n" in desc else None
            out({"kind": "query", "id": q["id"], "cls": q["cls"], "cache": "warm", "rep": i,
                 "wall_s": wall, "rows": len(rows), "count": n})


if __name__ == "__main__":
    what = sys.argv[1]
    if what == "build":
        build(sys.argv[2], sys.argv[3])
    elif what == "query":
        query(sys.argv[2], sys.argv[3], int(sys.argv[4]))
    else:
        sys.exit(__doc__)
