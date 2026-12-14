"""The HTTP service under more load than it accepts (review of 2026-12-10,
TEST-8). Run by tests/http/run.sh against a read-only server on PGN Mentor
started with small limits: GPV_MAX_INFLIGHT=2, GPV_MAX_QUEUE=4,
GPV_MAX_CONNECTIONS=64, GPV_HEADER_TIMEOUT_S=2, GPV_QUERY_TIMEOUT_S=3.

Whatever the load: the surplus is refused at once and says when to come
back, the probe keeps answering, and the server serves normally afterwards
(no place, slot or connection leaks).
"""

import http.client
import json
import os
import socket
import threading
import time
import unittest

HOST, PORT = os.environ["GPV_OVERLOAD"].split(":")
PORT = int(PORT)
PID = os.environ["GPV_OVERLOAD_PID"]
TOKEN = os.environ["GPV_TOKEN_READ"]
INFLIGHT, QUEUE, CONNECTIONS, HEADER_S, QUERY_S = 2, 4, 64, 2, 3
SLOW = "count games where plies > 0"
# About 0.1 s on this base, decided by the name index.
CHEAP = 'games where white = "Nobody, N" limit 1'


def ask(method, path, query=None, timeout=30):
    """Status, Retry-After, body, seconds."""
    t = time.monotonic()
    c = http.client.HTTPConnection(HOST, PORT, timeout=timeout)
    h = {"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"}
    c.request(method, path, json.dumps({"query": query}) if query else None, h)
    r = c.getresponse()
    body = r.read()
    c.close()
    return r.status, r.headers.get("Retry-After"), json.loads(body), time.monotonic() - t


def together(n, f):
    out, lock = [], threading.Lock()

    def one():
        try:
            r = f()
        except OSError as e:
            r = e
        with lock:
            out.append(r)

    threads = [threading.Thread(target=one) for _ in range(n)]
    for t in threads:
        t.start()
    return threads, out


def peak_mib():
    with open(f"/proc/{PID}/status", encoding="ascii") as f:
        return next(int(x.split()[1]) // 1024 for x in f if x.startswith("VmHWM"))


class Overload(unittest.TestCase):
    def served(self, within):
        """A cheap query is answered: nothing is left of the load."""
        end = time.monotonic() + within
        while True:
            s, _, body, _ = ask("POST", "/v1/query", CHEAP)
            if s == 200:
                return
            self.assertEqual(s, 503, body)
            self.assertLess(time.monotonic(), end, "still overloaded after the load")
            time.sleep(0.1)

    def test_1_the_surplus_is_refused_at_once(self):
        n = 40
        threads, answers = together(n, lambda: ask("POST", "/v1/query", SLOW))
        probes = []
        while any(t.is_alive() for t in threads):
            s, _, body, took = ask("GET", "/v1/ready")
            probes.append(took)
            self.assertEqual(s, 200, body)
            time.sleep(0.05)
        for t in threads:
            t.join()
        self.assertEqual([a for a in answers if isinstance(a, OSError)], [])
        codes = sorted(a[0] for a in answers)
        self.assertLessEqual(set(codes), {200, 503, 504}, codes)
        refused = [a for a in answers if a[0] == 503]
        self.assertGreaterEqual(len(refused), n - 3 * (INFLIGHT + QUEUE), codes)
        for _, retry, body, _ in refused:
            self.assertEqual(body["error"]["code"], "overloaded")
            self.assertGreaterEqual(int(retry), 1)
        at_once = sorted(a[3] for a in refused)
        self.assertLess(at_once[len(at_once) // 2], 1.0, "refusals are immediate")
        # A place in the queue, then the query: two delays at most.
        self.assertLess(max(a[3] for a in answers), 2 * QUERY_S + 3)
        self.assertLess(max(probes), 1.0, "the probe answers under load")
        print(f"codes {({c: codes.count(c) for c in set(codes)})}, slowest probe "
              f"{max(probes) * 1000:.0f} ms over {len(probes)}")
        self.served(QUERY_S + 2)

    def test_2_clients_that_leave_hold_nothing(self):
        body = json.dumps({"query": SLOW}).encode()
        head = (f"POST /v1/query HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: Bearer {TOKEN}\r\n"
                f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n\r\n").encode()
        for _ in range(100):
            with socket.create_connection((HOST, PORT), timeout=5) as s:
                s.sendall(head + body)
        self.served(QUERY_S + 2)

    def test_3_silent_connections_are_closed(self):
        idle = [socket.create_connection((HOST, PORT), timeout=10) for _ in range(CONNECTIONS)]
        try:
            idle[0].sendall(b"GET /v1/ready HT")
            time.sleep(0.2)
            # Every place is taken: a new connection is closed at once...
            with self.assertRaises(OSError):
                ask("GET", "/v1/ready", timeout=5)
            # ...until the header delay frees them, though no client left.
            time.sleep(HEADER_S + 1)
            self.assertEqual(ask("GET", "/v1/ready", timeout=5)[0], 200)
        finally:
            for c in idle:
                c.close()
        self.served(2)

    def test_4_memory_stays_bounded(self):
        mib = peak_mib()
        print(f"peak memory {mib} MiB")
        self.assertLess(mib, 1024)


if __name__ == "__main__":
    unittest.main()
