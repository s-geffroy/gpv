"""Static origin of the browser acceptance (SDK04, porte G3).

Serves one directory on 127.0.0.1:PORT and accepts one POST /result,
written to RESULT. Usage: python serve.py DIR PORT RESULT
"""
import http.server
import pathlib
import sys

root, port, result = sys.argv[1], int(sys.argv[2]), pathlib.Path(sys.argv[3])


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **k):
        super().__init__(*a, directory=root, **k)

    def do_POST(self):  # noqa: N802 (http.server naming)
        if self.path != "/result":
            self.send_error(404)
            return
        n = int(self.headers.get("Content-Length", "0"))
        if n > 1 << 20:
            self.send_error(413)
            return
        result.write_bytes(self.rfile.read(n))
        self.send_response(204)
        self.end_headers()

    def log_message(self, *a):  # quiet: the page may carry test tokens
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
