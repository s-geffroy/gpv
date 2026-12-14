"""pgn-extract witness (docs/BANCS-PROTOCOLE.md §8): the B03 queries that
pgn-extract expresses with the same meaning, run by a full pass over the
decoded PGN of the corpus. A separate process, never linked to GP-V.

  python3 pgnextract_witness.py decode OUT.pgn IN.pgn.zst...
  python3 pgnextract_witness.py query PGN PARAMS.json REPS

Each match is written to a file whose games are counted; the time is the
wall time of the whole pass. One JSON line per measure on stdout.
Not translated (same meaning impossible, or another tag):
  d4, t4: the corpus dates are in `UTCDate`, pgn-extract reads `Date`;
  s1, s2, s3, m2: `contains moves` anywhere; pgn-extract's textual
  variations (-v) start at the first move;
  m3 (player and Elo), m4 (exact material reached), o1, o3, o4, o2.
"""
import json
import os
import subprocess
import sys
import tempfile
import time

PE = "/usr/games/pgn-extract"
E4E5NF3NC6 = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3"
ABSENT = "rnbqkbnr/pppppppp/8/8/8/PPPPPPPP/8/RNBQKBNR b KQkq - 0 1"


def out(x):
    print(json.dumps(x), flush=True)


def decode(dst, srcs):
    import zstandard
    t0 = time.time()
    with open(dst, "wb") as o:
        for s in srcs:
            with open(s, "rb") as f:
                zstandard.ZstdDecompressor().copy_stream(f, o)
    out({"kind": "decode", "s": time.time() - t0, "bytes": os.path.getsize(dst)})


def queries(p, d):
    pf, pr = p["frequent_player"]["name"], p["rare_player"]["name"]
    rare = p["rare_position"]["fen"] + " 0 1"

    def file(name, text):
        path = os.path.join(d, name)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)
        return path

    return [
        ("W02", "d1", ["-Tp" + pf]),
        ("W02", "d2", ["-Tp" + pr]),
        ("W02", "d3", ["-Tpgpv-bench-absent-0001"]),
        ("W02", "d5", ["-Tp" + pf]),
        ("W03", "p1", ["-Tf" + E4E5NF3NC6]),
        ("W03", "p2", ["-Tf" + rare]),
        ("W03", "p3", ["-Tf" + ABSENT]),
        ("W03", "p4", ["-Tf" + E4E5NF3NC6]),
        ("W04", "s4", ["-P", "-v" + file("s4.txt", "e4 c5 Nf3 d6\n")]),
        ("W05", "m1", ["-P", "-v" + file("m1.txt", "e4 e5\n"),
                       "-t" + file("m1t.txt", 'WhiteElo >= "1600"\nResult "1-0"\n')]),
        ("W07", "t1", []),
        ("W07", "t2", ["-t" + file("t2.txt", 'WhiteElo >= "1800"\nResult "1-0"\n')]),
        ("W07", "t3", ["-pl81", "-t" + file("t3.txt", 'Result "1/2-1/2"\n')]),
    ]


def query(pgn, params, reps):
    p = json.load(open(params, encoding="utf-8"))
    h = subprocess.run([PE, "-h"], capture_output=True, text=True)
    version = (h.stdout + h.stderr).splitlines()[0]
    with tempfile.TemporaryDirectory() as d:
        res = os.path.join(d, "out.pgn")
        for cls, qid, args in queries(p, d):
            for i in range(reps):
                if os.path.exists(res):
                    os.remove(res)
                t0 = time.perf_counter()
                r = subprocess.run([PE, "-s", "--quiet", "-o" + res, *args, pgn],
                                   capture_output=True, cwd=d)
                wall = time.perf_counter() - t0
                n = 0
                if os.path.exists(res):
                    with open(res, "rb") as f:
                        n = sum(1 for line in f if line.startswith(b"[Event "))
                out({"kind": "query", "id": qid, "cls": cls, "cache": "warm", "rep": i,
                     "wall_s": wall, "count": n, "rc": r.returncode, "tool": version})


if __name__ == "__main__":
    if sys.argv[1] == "decode":
        decode(sys.argv[2], sys.argv[3:])
    elif sys.argv[1] == "query":
        query(sys.argv[2], sys.argv[3], int(sys.argv[4]))
    else:
        sys.exit(__doc__)
