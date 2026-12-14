"""Renders tools/bench/queries.tsv with params.json: one TSV line per query."""
import json
import sys


def load(queries, params):
    p = json.load(open(params, encoding="utf-8"))
    subst = {
        "{P_FREQ}": p["frequent_player"]["name"],
        "{P_RARE}": p["rare_player"]["name"],
        "{FEN_RARE}": p["rare_position"]["fen"],
        "{SEQ_RARE}": p["rare_sequence"],
    }
    out = []
    for line in open(queries, encoding="utf-8"):
        if not line.strip() or line.startswith("#"):
            continue
        cls, qid, kind, q = line.rstrip("\n").split("\t")
        for k, v in subst.items():
            q = q.replace(k, v.replace("\\", "\\\\").replace('"', '\\"'))
        out.append({"class": cls, "id": qid, "kind": kind, "query": q})
    return out


if __name__ == "__main__":
    for q in load(sys.argv[1], sys.argv[2]):
        print("\t".join([q["class"], q["id"], q["kind"], q["query"]]))
