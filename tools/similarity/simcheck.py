#!/usr/bin/env python3
"""Code similarity check of GP-V against reference sources (F02).

Fingerprints (k-grams of tokens, winnowing as in MOSS: Schleimer, Wilkerson,
Aiken, SIGMOD 2003) of every GP-V Rust source file are looked up in the
fingerprints of a reference corpus. Two modes:

- ``exact``: identifiers kept (lower-cased); finds copied passages;
- ``renamed``: every identifier that is not a keyword becomes ``I``; finds
  passages copied then renamed or reformatted.

Comments are removed, literals collapsed, whitespace ignored.

The reference sources are only read by this process: the report holds
their file *names* and scores, never their content, and the line ranges
it gives are those of the GP-V files. Two controls calibrate the scores:

- positive: each reference file, its identifiers renamed and its layout
  changed, must be found again (``renamed`` mode), and a GP-V file into
  which a third of a reference file has been inserted must be flagged;
- negative: two independent chess libraries (a reference corpus against
  ``cozy-chess``, MIT, GP-V's dependency) give the score of unrelated code
  of the same domain.

Usage: simcheck.py OUT.json OURS_DIR NAME=DIR [NAME=DIR...] --baseline DIR
"""

import hashlib
import json
import os
import random
import re
import sys

EXTS = {".rs", ".c", ".cc", ".cpp", ".cxx", ".h", ".hpp", ".tcl"}
KEYWORDS = set(
    """as async await break const continue crate dyn else enum extern false fn for if impl in
    let loop match mod move mut pub ref return self Self static struct super trait true type
    unsafe use where while auto bool case catch char class default delete do double explicit
    float friend goto inline int long namespace new noexcept nullptr operator private protected
    public register short signed sizeof switch template this throw try typedef typename union
    unsigned virtual void volatile u8 u16 u32 u64 usize i8 i16 i32 i64 isize uint8_t uint16_t
    uint32_t uint64_t size_t proc set foreach""".split()
)
TOKEN = re.compile(
    r"""(?P<ws>\s+)|(?P<lc>//[^\n]*)|(?P<bc>/\*.*?\*/)|(?P<hc>\#[^\n]*)"""
    r"""|(?P<str>"(?:\\.|[^"\\])*")|(?P<chr>'(?:\\.|[^'\\])'?)"""
    r"""|(?P<id>[A-Za-z_][A-Za-z0-9_]*)|(?P<num>[0-9][0-9A-Za-z_.]*)|(?P<p>.)""",
    re.S,
)
K = {"exact": 20, "renamed": 30}
W = 4
# Files with fewer fingerprints (module lists, re-exports) are not scored:
# a few boilerplate lines would give them any percentage.
MIN_FPS = 40


def tokens(text, mode, rust):
    out = []
    line = 1
    pos = 0
    n = len(text)
    while pos < n:
        m = TOKEN.match(text, pos)
        if m is None or m.end() == pos:
            pos += 1
            continue
        kind = m.lastgroup
        value = m.group()
        if kind == "hc" and rust:
            # Rust attributes (#[...]) are code, not comments.
            out.append(("#", line))
            pos = m.start() + 1
            continue
        if kind == "id":
            if mode == "renamed" and value not in KEYWORDS:
                value = "I"
            else:
                value = value.lower()
            out.append((value, line))
        elif kind == "num":
            out.append(("N", line))
        elif kind in ("str", "chr"):
            out.append(("S", line))
        elif kind == "p":
            out.append((value, line))
        line += value.count("\n") if kind not in ("id", "num", "p") else 0
        pos = m.end()
    return out


def fingerprints(toks, k):
    """Winnowed k-gram hashes: list of (hash, first line, last line)."""
    hashes = []
    for i in range(len(toks) - k + 1):
        gram = "\x00".join(t for t, _ in toks[i : i + k])
        h = int.from_bytes(hashlib.blake2b(gram.encode(), digest_size=8).digest(), "big")
        hashes.append((h, toks[i][1], toks[i + k - 1][1]))
    if len(hashes) <= W:
        return hashes
    chosen = {}
    for i in range(len(hashes) - W + 1):
        window = hashes[i : i + W]
        j = min(range(W), key=lambda x: (window[x][0], -x))
        chosen[i + j] = window[j]
    return list(chosen.values())


def files(root):
    for dirpath, dirs, names in os.walk(root):
        dirs[:] = [d for d in dirs if d not in ("target", ".git", "node_modules")]
        for name in sorted(names):
            if os.path.splitext(name)[1] in EXTS:
                yield os.path.join(dirpath, name)


def read(path):
    with open(path, "rb") as f:
        return f.read().decode("utf-8", "replace")


def index(root, mode):
    idx = {}
    count = 0
    for path in files(root):
        rel = os.path.relpath(path, root)
        for h, _, _ in fingerprints(tokens(read(path), mode, path.endswith(".rs")), K[mode]):
            idx.setdefault(h, rel)
        count += 1
    return idx, count


def score(text, rust, idx, mode):
    fps = fingerprints(tokens(text, mode, rust), K[mode])
    if len(fps) < MIN_FPS:
        return 0.0, None, [], 0, len(fps)
    hits = [(a, b, idx[h]) for h, a, b in fps if h in idx]
    by_file = {}
    for _, _, f in hits:
        by_file[f] = by_file.get(f, 0) + 1
    top = max(by_file, key=by_file.get) if by_file else None
    ranges = []
    for a, b, _ in sorted(hits):
        if ranges and a <= ranges[-1][1] + 1:
            ranges[-1][1] = max(ranges[-1][1], b)
        else:
            ranges.append([a, b])
    return len(hits) / len(fps), top, ranges, len(hits), len(fps)


def rename(text, seed):
    """Consistent renaming of identifiers and a changed layout."""
    rng = random.Random(seed)
    names = {}

    def sub(m):
        word = m.group()
        if word in KEYWORDS:
            return word
        if word not in names:
            names[word] = "v" + "".join(rng.choice("abcdefghijk") for _ in range(8))
        return names[word]

    return re.sub(r"[A-Za-z_][A-Za-z0-9_]*", sub, text).replace(";", ";\n  ")


def main():
    args = sys.argv[1:]
    out_path, ours = args[0], args[1]
    baseline = args[args.index("--baseline") + 1]
    corpora = [a.split("=", 1) for a in args[2:] if "=" in a]
    ours_files = [p for p in files(ours) if p.endswith(".rs")]
    report = {"k": K, "window": W, "ours_files": len(ours_files), "corpora": {}, "controls": {}}
    for name, root in corpora:
        entry = {}
        for mode in K:
            idx, count = index(root, mode)
            rows = []
            for path in ours_files:
                s, top, ranges, hits, total = score(read(path), True, idx, mode)
                rows.append(
                    {
                        "file": os.path.relpath(path, ours),
                        "score": round(s, 4),
                        "matched": hits,
                        "fingerprints": total,
                        "top_reference_file": top,
                        "our_lines": ranges[:20],
                    }
                )
            rows.sort(key=lambda r: -r["score"])
            entry[mode] = {"reference_files": count, "max": rows[0]["score"] if rows else 0, "top": rows[:10]}
            # Negative control: an independent library of the same domain.
            neg = [
                (score(read(p), True, idx, mode), os.path.relpath(p, baseline))
                for p in files(baseline)
                if p.endswith(".rs")
            ]
            neg = [(round(r[0], 4), r[3], name) for r, name in neg if r[4] >= MIN_FPS]
            neg.sort(reverse=True)
            entry[mode]["baseline_max"] = neg[0][0] if neg else 0
            entry[mode]["baseline_top"] = neg[:3]
            # Positive controls.
            if mode == "renamed":
                refs = list(files(root))
                found = [score(rename(read(p), i), p.endswith(".rs"), idx, mode) for i, p in enumerate(refs)]
                found = [f[0] for f in found if f[4] >= MIN_FPS]
                entry[mode]["renamed_copies_min"] = round(min(found), 4) if found else None
                entry[mode]["renamed_copies_median"] = round(sorted(found)[len(found) // 2], 4) if found else None
            # A third of a large reference file, pasted (renamed in that
            # mode) into a GP-V file of the median size: share of its own
            # fingerprints that are found.
            refs = [p for p in files(root) if len(read(p)) > 6000]
            if refs:
                donor = read(refs[len(refs) // 2])
                third = donor[len(donor) // 3 : 2 * len(donor) // 3]
                piece = rename(third, 7) if mode == "renamed" else third
                entry[mode]["planted_third"] = round(score(piece, True, idx, mode)[0], 4)
        report["corpora"][name] = entry
    with open(out_path, "w") as f:
        json.dump(report, f, indent=1)
    for name, entry in report["corpora"].items():
        for mode, e in entry.items():
            print(
                json.dumps(
                    {
                        "corpus": name,
                        "mode": mode,
                        "max": e["max"],
                        "top": [(r["file"], r["score"], r["matched"]) for r in e["top"][:3]],
                        "baseline_max": e["baseline_max"],
                        "planted_third": e.get("planted_third"),
                        "renamed_copies_median": e.get("renamed_copies_median"),
                    }
                ),
                flush=True,
            )


if __name__ == "__main__":
    main()
