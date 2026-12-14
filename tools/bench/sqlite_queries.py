"""SQL translations of tools/bench/queries.tsv for the SQLite witness.

Only queries with the same meaning in the witness schema are translated;
the others are listed with the reason (docs/BANCS-PROTOCOLE.md §8).
Moves are matched with GLOB (case-sensitive, as SAN is).
  python3 sqlite_queries.py PARAMS.json > sqlite_queries.json
"""
import json
import sys

p = json.load(open(sys.argv[1], encoding="utf-8"))
PF, PR = p["frequent_player"]["name"], p["rare_player"]["name"]
FEN_RARE = p["rare_position"]["fen"]
SEQ_RARE = p["rare_sequence"]
E4E5NF3NC6 = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq -"
ABSENT = "rnbqkbnr/pppppppp/8/8/8/PPPPPPPP/8/RNBQKBNR b KQkq -"
E4 = "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq -"


def q(cls, qid, sql, *args):
    return {"cls": cls, "id": qid, "sql": sql, "args": list(args)}


def seq(s):
    return "* " + s + " *"


OUT = [
    q("W02", "d1", "select id from games where white = ? or black = ? order by id limit 20", PF, PF),
    q("W02", "d2", "select id from games where white = ? or black = ? order by id limit 20", PR, PR),
    q("W02", "d3", "select id from games where white = ? or black = ? order by id limit 20",
      "gpv-bench-absent-0001", "gpv-bench-absent-0001"),
    q("W02", "d4", "select id from games where event like '%blitz%' and date glob '2013.03*' order by id limit 20"),
    q("W02", "d5", "select count(*) n from games where white = ? or black = ?", PF, PF),
    q("W03", "p1", "select count(distinct game) n from positions where key = ?", {"fen": E4E5NF3NC6}),
    q("W03", "p2", "select count(distinct game) n from positions where key = ?", {"fen": FEN_RARE}),
    q("W03", "p3", "select count(distinct game) n from positions where key = ?", {"fen": ABSENT}),
    q("W03", "p4", "select distinct game from positions where key = ? order by game limit 20", {"fen": E4E5NF3NC6}),
    q("W04", "s1", "select count(*) n from games where moves glob ?", seq("Nf3 Nc6 Bb5 a6")),
    q("W04", "s2", "select count(*) n from games where moves glob ?", seq(SEQ_RARE)),
    q("W04", "s3", "select count(*) n from games where moves glob ?", seq("Qh5 Qh4 Qxf7 Qxf2 Qxe8 Qxe1")),
    q("W04", "s4", "select id from games where moves glob ' e4 c5 Nf3 d6 *' order by id limit 20"),
    q("W05", "m1", "select count(*) n from games where white_elo >= 1600 and result = '1-0' and moves glob ' e4 e5 *'"),
    q("W05", "m2", "select count(*) n from games where (white = ? or black = ?) and moves glob ? and date glob '2013.05*'",
      PF, PF, seq("Nf3 Nc6 Bb5 a6")),
    q("W05", "m3", "select count(*) n from games where (white = ? or black = ?) and white_elo >= 2900", PR, PR),
    q("W06", "o2", "select count(*) n from positions p join games g on g.id = p.game where p.key = ? and p.ply < g.plies",
      {"fen": E4}),
    q("W07", "t1", "select count(*) n from games"),
    q("W07", "t2", "select count(*) n from games where result = '1-0' and white_elo >= 1800"),
    q("W07", "t3", "select count(*) n from games where plies > 80 and result = '1/2-1/2'"),
    q("W07", "t4", "select count(*) n from games where date >= '2013.02.01' and date <= '2013.04.31' and black_elo < 1400"),
]
NOT_TRANSLATED = {
    "m4": "matériel exact atteint : demande de rejouer les positions, absent du schéma",
    "o1": "classement d'ouverture calculé par GP-V ; l'étiquette ECO du fichier n'a pas le même sens",
    "o3": "nom d'ouverture calculé, même raison",
    "o4": "continuations sur 3 coups : hors du schéma de référence",
}
json.dump(OUT, sys.stdout, ensure_ascii=False, indent=0)
sys.stderr.write(json.dumps({"not_translated": NOT_TRANSLATED}, ensure_ascii=False) + "\n")
