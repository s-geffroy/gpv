"""CQLi witness (docs/BANCS-PROTOCOLE.md §8): the B03 queries that CQL
expresses with the same meaning, run by a full pass over the decoded PGN,
on every thread CQLi starts. A separate process, never linked to GP-V.

  python3 cqli_witness.py query CQLI PGN PARAMS.json REPS

Count: games with at least one matching position (`cqlMatchedGames`).
Same meaning, with these limits:
  p1, p2, p3: every square given and 32 (or the actual number of) men,
    side to move; castling and en passant rights are not compared
    (GP-V's key includes them);
  s1, s2, s3: `line` of consecutive moves anywhere in the main line;
  m4: both ratings and the exact material reached.
Not translated: d4, t4 (dates in `UTCDate`), o1, o3, o4, o2.
"""
import json
import os
import subprocess
import sys
import tempfile
import time

E4E5NF3NC6 = ("wtm Ra1 Nb1 Bc1 Qd1 Ke1 Bf1 Rh1 Pa2 Pb2 Pc2 Pd2 Pf2 Pg2 Ph2 Pe4 Nf3 "
              "ra8 bc8 qd8 ke8 bf8 ng8 rh8 pa7 pb7 pc7 pd7 pf7 pg7 ph7 nc6 pe5 #[Aa]==32")
ABSENT = ("btm Ra1 Nb1 Bc1 Qd1 Ke1 Bf1 Ng1 Rh1 Pa3 Pb3 Pc3 Pd3 Pe3 Pf3 Pg3 Ph3 "
          "ra8 nb8 bc8 qd8 ke8 bf8 ng8 rh8 pa7 pb7 pc7 pd7 pe7 pf7 pg7 ph7 #[Aa]==32")


def out(x):
    print(json.dumps(x), flush=True)


def placement(fen):
    """CQL piece designators for every man of a FEN, side to move, count."""
    board, side = fen.split()[:2]
    parts, n = ["wtm" if side == "w" else "btm"], 0
    for r, row in enumerate(board.split("/")):
        f = 0
        for c in row:
            if c.isdigit():
                f += int(c)
            else:
                parts.append(f"{c}{'abcdefgh'[f]}{8 - r}")
                f += 1
                n += 1
    return " ".join(parts) + f" #[Aa]=={n}"


def line(san):
    steps = []
    for i, m in enumerate(san.split()):
        white = i % 2 == 0
        piece = m[0] if m[0] in "NBRQK" else "P"
        to = "".join(ch for ch in m if ch in "abcdefgh12345678")[-2:]
        steps.append(f"move to {to} from {piece if white else piece.lower()}")
    return "line --> " + " --> ".join(steps)


def queries(p):
    pf, pr = p["frequent_player"]["name"], p["rare_player"]["name"]
    return [
        ("W02", "d1", f'player "{pf}"'),
        ("W02", "d2", f'player "{pr}"'),
        ("W02", "d3", 'player "gpv-bench-absent-0001"'),
        ("W03", "p1", E4E5NF3NC6),
        ("W03", "p2", placement(p["rare_position"]["fen"])),
        ("W03", "p3", ABSENT),
        ("W04", "s1", line("Nf3 Nc6 Bb5 a6")),
        ("W04", "s2", line(p["rare_sequence"])),
        ("W04", "s3", line("Qh5 Qh4 Qxf7 Qxf2 Qxe8 Qxe1")),
        ("W05", "m4", "elo white >= 2000 elo black >= 2000 #Q==0 #q==0 #R==1 #r==1 "
                      "#B==0 #b==0 #N==0 #n==0 #P==1 #p==0"),
        ("W07", "t2", "initial elo white >= 1800 result 1-0"),
    ]


def query(cqli, pgn, params, reps):
    p = json.load(open(params, encoding="utf-8"))
    version = subprocess.run([cqli, "--version"], capture_output=True, text=True).stdout.strip()
    with tempfile.TemporaryDirectory() as d:
        js = os.path.join(d, "out.json")
        for cls, qid, cql in queries(p):
            for i in range(reps):
                t0 = time.perf_counter()
                r = subprocess.run([cqli, "-i", pgn, "--cql", cql, "--jsonoutput", js],
                                   capture_output=True)
                wall = time.perf_counter() - t0
                s = json.load(open(js, encoding="latin-1")).get("summary", {})
                out({"kind": "query", "id": qid, "cls": cls, "cache": "warm", "rep": i,
                     "wall_s": wall, "count": s.get("cqlMatchedGames"),
                     "games": s.get("gamesProcessed"), "rc": r.returncode, "tool": version,
                     "cql": cql})


if __name__ == "__main__":
    if sys.argv[1] == "query":
        query(sys.argv[2], sys.argv[3], sys.argv[4], int(sys.argv[5]))
    else:
        sys.exit(__doc__)
