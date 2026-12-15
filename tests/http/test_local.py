"""Local mode (`gpv-server --local BASE`): reads without a token, nothing
else; loopback only. Run by tests/http/run.sh. Environment: GPV_URL_LOCAL.
"""

import json
import os
import unittest
import urllib.error
import urllib.request

URL = os.environ["GPV_URL_LOCAL"]
START = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -"


def call(method, path, body=None, headers=None):
    h = dict(headers or {})
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
    req = urllib.request.Request(URL + path, data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null")


class Local(unittest.TestCase):
    def test_reads_without_a_token(self):
        s, e = call("POST", "/v1/explore", {"fen": START})
        self.assertEqual((s, e["games"]), (200, "4"))
        s, p = call("POST", "/v1/query", {"query": "count games"})
        self.assertEqual((s, p["count"]), (200, "4"))
        self.assertEqual(call("GET", "/v1/content")[0], 200)

    def test_nothing_else(self):
        for route in ("/v1/import", "/v1/curate", "/v1/admin/verify", "/v1/admin/backup"):
            s, _ = call("POST", route, {})
            self.assertEqual(s, 401, route)

    def test_read_only_and_described(self):
        s, v = call("GET", "/v1/version")
        self.assertEqual(s, 200)
        self.assertEqual(v["auth"]["scopes_configured"], [])

    def test_page_origin_and_hosts(self):
        port = URL.rsplit(":", 1)[1]
        s, _ = call("POST", "/v1/explore", {"fen": START}, {"Origin": f"http://127.0.0.1:{port}"})
        self.assertEqual(s, 200)
        s, _ = call("POST", "/v1/explore", {"fen": START}, {"Origin": "https://evil.example"})
        self.assertEqual(s, 403)
        s, _ = call("GET", "/v1/content", headers={"Host": "evil.example"})
        self.assertEqual(s, 403)


if __name__ == "__main__":
    unittest.main(verbosity=1)
