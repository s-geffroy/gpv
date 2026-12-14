"""B02/B03 measurement runner (docs/BANCS-PROTOCOLE.md §4-§6).

Runs in the dev container, with the native module ``gpv`` importable.
Every measurement is one JSON line on stdout (or --out), carrying the
commit, the time, the repetition and the cache state.

  run.py cmd LABEL -- COMMAND...         wall, CPU and peak RSS of a command
  run.py open DIR N                       opening time, N fresh processes
  run.py queries DIR QUERIES PARAMS [--warm 30] [--cold 10] [--only W02,W03]
  run.py games DIR N SEED PASSES          W08: PGN of N random versions
  run.py concurrent DIR QUERIES PARAMS READERS SECONDS [SEED]   W10
  run.py residency DIR                    share of the base's pages in memory
"""

import ctypes
import ctypes.util
import json
import multiprocessing
import os
import random
import resource
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import render  # noqa: E402

LIBC = ctypes.CDLL(ctypes.util.find_library("c"), use_errno=True)
LIBC.mmap.restype = ctypes.c_void_p
LIBC.mmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int, ctypes.c_int,
                      ctypes.c_int, ctypes.c_long]
LIBC.munmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
LIBC.mincore.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_char_p]
PAGE = os.sysconf("SC_PAGE_SIZE")
OUT = sys.stdout


def commit():
    try:
        return subprocess.run(["git", "-C", "/work", "rev-parse", "--short", "HEAD"],
                              capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


COMMIT = commit()


def emit(**row):
    row.setdefault("commit", COMMIT)
    row.setdefault("utc", time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()))
    OUT.write(json.dumps(row, ensure_ascii=False) + "\n")
    OUT.flush()


def files(base):
    for root, _, names in os.walk(base):
        for n in names:
            p = os.path.join(root, n)
            if os.path.isfile(p) and not os.path.islink(p):
                yield p


def evict(base):
    """Drops the base's pages from the page cache (§6)."""
    for p in files(base):
        fd = os.open(p, os.O_RDONLY)
        try:
            os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        finally:
            os.close(fd)


def residency(base):
    """(resident pages, pages) of the base's files, by mincore."""
    resident = total = 0
    for p in files(base):
        size = os.path.getsize(p)
        if size == 0:
            continue
        fd = os.open(p, os.O_RDONLY)
        try:
            addr = LIBC.mmap(None, size, 1, 1, fd, 0)  # PROT_READ, MAP_SHARED
            if addr in (None, ctypes.c_void_p(-1).value):
                raise OSError(ctypes.get_errno(), "mmap " + p)
            pages = (size + PAGE - 1) // PAGE
            vec = ctypes.create_string_buffer(pages)
            if LIBC.mincore(addr, size, vec) != 0:
                raise OSError(ctypes.get_errno(), "mincore " + p)
            resident += sum(b & 1 for b in vec.raw)
            total += pages
            LIBC.munmap(addr, size)
        finally:
            os.close(fd)
    return resident, total


def peak_rss_kib():
    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss


def run_query(db, q):
    c0, t0 = time.process_time(), time.perf_counter()
    r = db.query(q)
    t1, c1 = time.perf_counter(), time.process_time()
    return t1 - t0, c1 - c0, r.get("count"), len(r.get("rows") or [])


def cmd(label, argv):
    import tempfile
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        t0 = time.perf_counter()
        p = subprocess.Popen(argv, stdout=out, stderr=err)
        _, status, ru = os.wait4(p.pid, 0)
        wall = time.perf_counter() - t0
        p.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0)
        err.seek(0)
        tail = out.read().decode("utf-8", "replace").strip().splitlines()[-3:]
        etail = err.read().decode("utf-8", "replace").strip().splitlines()[-3:]
    emit(kind="cmd", label=label, argv=argv, exit=p.returncode, wall_s=wall,
         user_s=ru.ru_utime, sys_s=ru.ru_stime, peak_rss_kib=ru.ru_maxrss,
         stdout_tail=tail, stderr_tail=etail)


def open_child(base, conn):
    import gpv
    t0 = time.perf_counter()
    db = gpv.open(base)
    t1 = time.perf_counter()
    db.close()
    conn.send((t1 - t0, peak_rss_kib()))


def opening(base, n):
    for i in range(n):
        evict(base)
        res = residency(base)
        a, b = multiprocessing.Pipe()
        p = multiprocessing.get_context("spawn").Process(target=open_child, args=(base, b))
        p.start()
        dt, rss = a.recv()
        p.join()
        emit(kind="open", rep=i, cache="cold", resident=res[0], pages=res[1], open_s=dt,
             peak_rss_kib=rss)


def queries(base, qfile, params, warm, cold, only):
    import gpv
    qs = [q for q in render.load(qfile, params) if not only or q["class"] in only]
    for q in qs:
        with gpv.open(base) as db:
            run_query(db, q["query"])  # warm-up
            for i in range(warm):
                dt, cpu, count, rows = run_query(db, q["query"])
                emit(kind="query", cls=q["class"], id=q["id"], qkind=q["kind"], cache="warm",
                     rep=i, wall_s=dt, cpu_s=cpu, count=count, rows=rows,
                     peak_rss_kib=peak_rss_kib())
        for i in range(cold):
            evict(base)
            res = residency(base)
            t0 = time.perf_counter()
            db = gpv.open(base)
            opened = time.perf_counter() - t0
            dt, cpu, count, rows = run_query(db, q["query"])
            db.close()
            emit(kind="query", cls=q["class"], id=q["id"], qkind=q["kind"], cache="cold",
                 rep=i, open_s=opened, wall_s=dt, cpu_s=cpu, count=count, rows=rows,
                 resident=res[0], pages=res[1], verified=res[0] <= res[1] / 100,
                 peak_rss_kib=peak_rss_kib())


def games(base, n, seed, passes):
    import gpv
    with gpv.open(base) as db:
        versions = db.stat()["versions"]
        rng = random.Random(seed)
        picks = [rng.randrange(versions) for _ in range(n)]
        for ps in range(passes):
            for v in picks:
                t0 = time.perf_counter()
                try:
                    size, found = len(db.game(v)), True
                except gpv.NotFoundError:
                    size, found = 0, False
                emit(kind="game", rep=ps, version=v, wall_s=time.perf_counter() - t0,
                     bytes=size, found=found, cache="cold" if ps == 0 else "warm")


def reader(base, qs, seconds, seed, conn):
    import gpv
    rng = random.Random(seed)
    lat = []
    with gpv.open(base) as db:
        end = time.perf_counter() + seconds
        while time.perf_counter() < end:
            q = rng.choice(qs)
            dt, _, _, _ = run_query(db, q["query"])
            lat.append((q["class"], dt))
    conn.send((lat, peak_rss_kib()))


def concurrent(base, qfile, params, readers, seconds, seed):
    qs = [q for q in render.load(qfile, params) if q["class"] != "W01"]
    ctx = multiprocessing.get_context("spawn")
    pipes, procs = [], []
    t0 = time.perf_counter()
    for i in range(readers):
        a, b = ctx.Pipe()
        p = ctx.Process(target=reader, args=(base, qs, seconds, seed + i, b))
        p.start()
        pipes.append(a)
        procs.append(p)
    results = [a.recv() for a in pipes]
    for p in procs:
        p.join()
    wall = time.perf_counter() - t0
    lat = sorted(dt for r in results for _, dt in r[0])
    q = lambda f: lat[min(len(lat) - 1, int(f * len(lat)))] if lat else None  # noqa: E731
    emit(kind="concurrent", readers=readers, seconds=seconds, wall_s=wall,
         queries=len(lat), qps=len(lat) / wall, p50_s=q(0.50), p95_s=q(0.95),
         max_s=lat[-1] if lat else None, peak_rss_kib=max(r[1] for r in results))


def main(argv):
    global OUT
    if "--out" in argv:
        i = argv.index("--out")
        OUT = open(argv[i + 1], "a", encoding="utf-8")
        del argv[i:i + 2]
    opt = {}
    for flag in ("--warm", "--cold", "--only"):
        if flag in argv:
            i = argv.index(flag)
            opt[flag] = argv[i + 1]
            del argv[i:i + 2]
    what = argv[1]
    if what == "cmd":
        cmd(argv[2], argv[argv.index("--") + 1:])
    elif what == "open":
        opening(argv[2], int(argv[3]))
    elif what == "queries":
        only = set(opt["--only"].split(",")) if "--only" in opt else None
        queries(argv[2], argv[3], argv[4], int(opt.get("--warm", 30)),
                int(opt.get("--cold", 10)), only)
    elif what == "games":
        games(argv[2], int(argv[3]), int(argv[4]), int(argv[5]))
    elif what == "concurrent":
        concurrent(argv[2], argv[3], argv[4], int(argv[5]), float(argv[6]),
                   int(argv[7]) if len(argv) > 7 else 42)
    elif what == "residency":
        r, t = residency(argv[2])
        emit(kind="residency", resident=r, pages=t)
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv)
