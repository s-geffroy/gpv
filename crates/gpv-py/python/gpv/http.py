"""HTTP connection of the package ``gpv`` (SDK02, S3.9): the same public
API as the embedded :class:`gpv.Base`, over the HTTP API of a GP-V server
(docs/HTTP.md). Standard library only.

    import gpv

    with gpv.connect("https://gpv.example.ts.net", token=TOKEN) as db:
        page = db.query('games where white ~ "carlsen" limit 10')

- Identifiers and counters travel as decimal strings (A04) and come back
  as ``int``, without rounding: the server lists them in ``int64_fields``.
- Safe operations (reads, queries) are retried at most twice on a
  transport failure or an overloaded server; writes are never replayed.
- A :class:`gpv.Cancel` raised before the call stops it; during a call,
  the server's query timeout and the client's ``timeout`` apply.
"""

from __future__ import annotations

import json
import time
import urllib.error
import urllib.parse
import urllib.request
from os import PathLike, fspath
from typing import Any, Iterator, Optional, Union


def _errors():
    import gpv  # the package, imported lazily (it imports this module)
    return gpv


# Error codes of the HTTP API (docs/HTTP.md §3) → classes of gpv.
_BY_CODE = {
    "invalid": "InvalidError", "syntax": "QuerySyntaxError", "cursor": "CursorError",
    "unauthorized": "UnauthorizedError", "forbidden": "ForbiddenError", "read_only": "ForbiddenError",
    "not_found": "NotFoundError", "locked": "LockedError", "stale": "StaleError",
    "conflict": "ConflictError", "too_large": "TooLargeError", "budget": "BudgetError",
    "overloaded": "UnavailableError", "shutting_down": "UnavailableError",
    "timeout": "QueryTimeoutError", "disk_full": "DiskFullError", "integrity": "IntegrityError",
    "corrupt": "CorruptError", "format_version": "FormatVersionError",
    "overflow": "CounterOverflowError", "io": "StorageError", "internal": "InternalError",
}

_SAFE_RETRIES = 2


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """Follows no redirect: urllib would send ``Authorization`` again to
    the new address, even another host or plain http. The API has none."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None  # the 3xx answer is then raised as an HTTPError


_OPENER = urllib.request.build_opener(_NoRedirect)


class Client:
    """A connection to a GP-V server. Same methods as :class:`gpv.Base`."""

    def __init__(self, url: str, token: Optional[str] = None, timeout: float = 150.0):
        self._url = url.rstrip("/")
        self._token = token
        self._timeout = timeout
        self._closed = False
        self._int64: Optional[frozenset] = None
        v = self.version()
        if not str(v.get("api", "")).startswith("1."):
            g = _errors()
            raise g.IncompatibleError(-1, f"server API {v.get('api')}: this client speaks 1.x")
        self._int64 = frozenset(v.get("int64_fields", ()))

    # Context and lifetime

    def __enter__(self) -> "Client":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def close(self) -> None:
        self._closed = True

    @property
    def closed(self) -> bool:
        return self._closed

    def __repr__(self) -> str:  # never shows the token
        return f"<gpv.Client {self._url}>"

    # Transport

    def _request(self, method: str, path: str, body: Optional[bytes] = None,
                 ctype: Optional[str] = None, safe: bool = False, raw: bool = False) -> Any:
        g = _errors()
        if self._closed:
            raise g.InvalidError(1, "connection closed")
        headers = {"Accept": "application/json"}
        if self._token:
            headers["Authorization"] = "Bearer " + self._token
        if ctype:
            headers["Content-Type"] = ctype
        attempts = 1 + (_SAFE_RETRIES if safe else 0)
        for attempt in range(attempts):
            req = urllib.request.Request(self._url + path, data=body, method=method, headers=headers)
            try:
                with _OPENER.open(req, timeout=self._timeout) as r:
                    data = r.read()
                    if raw:
                        return data
                    return self._restore(json.loads(data))
            except urllib.error.HTTPError as e:
                payload = e.read()
                if 300 <= e.code < 400:
                    raise g.TransportError(
                        -1, f"{method} {path}: redirect (HTTP {e.code}) refused, so that the token is "
                            "not sent elsewhere; connect to the final address") from None
                if safe and e.code == 503 and attempt + 1 < attempts:
                    time.sleep(min(float(e.headers.get("Retry-After", "1") or 1), 5.0))
                    continue
                raise self._error(e.code, payload) from None
            except (urllib.error.URLError, OSError) as e:
                if safe and attempt + 1 < attempts:
                    time.sleep(0.5 * (attempt + 1))
                    continue
                raise g.TransportError(-1, f"{method} {path}: {getattr(e, 'reason', e)}") from None
        raise g.TransportError(-1, f"{method} {path}: no answer")  # not reached

    def _error(self, status: int, payload: bytes):
        g = _errors()
        try:
            err = json.loads(payload)["error"]
            name, message = err["code"], err["message"]
            code = err.get("engine_status", -1)
        except (ValueError, KeyError, TypeError):
            name, message, code = "internal", f"HTTP {status}", -1
        cls = getattr(g, _BY_CODE.get(name, "Error"), g.Error)
        e = cls(code, message)
        e.http_status = status
        e.error_code = name
        return e

    def _restore(self, v: Any, wide: bool = False) -> Any:
        """Decimal strings under int64 keys back to int (A04)."""
        keys = self._int64 or frozenset()
        if isinstance(v, dict):
            return {k: self._restore(x, k in keys) for k, x in v.items()}
        if isinstance(v, list):
            return [self._restore(x, wide) for x in v]
        if wide and isinstance(v, str) and v.isascii() and v.isdigit():
            return int(v)
        return v

    def _post(self, path: str, obj: Any, safe: bool = False) -> Any:
        return self._request("POST", path, json.dumps(obj).encode(), "application/json", safe=safe)

    # Same API as gpv.Base

    def version(self) -> dict:
        return self._request("GET", "/v1/version", safe=True)

    @property
    def writer(self) -> bool:
        return bool(self.version().get("writer"))

    @property
    def generation(self) -> int:
        return self.stat()["generation"]

    def stat(self) -> dict:
        return self._request("GET", "/v1/stats", safe=True)

    def content(self) -> dict:
        """What the base holds: games, dates, results, and the data games give."""
        return self._request("GET", "/v1/content", safe=True)

    def language(self) -> dict:
        """VQL described by the engine: rules, conditions, examples, grammar."""
        return self._request("GET", "/v1/language", safe=True)

    def verify(self) -> dict:
        return self._request("POST", "/v1/admin/verify", b"", safe=True)

    def backup(self, name: Union[str, PathLike]) -> dict:
        """Backup into the server's backup directory under ``name``."""
        return self._post("/v1/admin/backup", {"name": fspath(name)})

    def import_pgn(self, data: Union[bytes, str], *, origin: Optional[str] = None,
                   partial: bool = False, keep_prefix: bool = False,
                   batch_mib: Optional[int] = None) -> dict:
        if batch_mib is not None:
            raise _errors().InvalidError(
                1, "batch_mib: set by the server over HTTP (GPV_IMPORT_BATCH_MIB)")
        if isinstance(data, str):
            data = data.encode("utf-8")
        q = {"origin": origin, "partial": "true" if partial else None,
             "keep_prefix": "true" if keep_prefix else None}
        qs = urllib.parse.urlencode({k: v for k, v in q.items() if v is not None})
        ctype = "application/zstd" if data[:4] == b"\x28\xb5\x2f\xfd" else "application/x-chess-pgn"
        return self._request("POST", "/v1/import" + ("?" + qs if qs else ""), data, ctype)

    def import_file(self, path: Union[str, PathLike], **options) -> dict:
        """Uploads a local file (the server never reads a path it is given)."""
        with open(fspath(path), "rb") as f:
            data = f.read()
        options.setdefault("origin", fspath(path).replace("\\", "/").rsplit("/", 1)[-1])
        return self.import_pgn(data, **options)

    def query(self, text: Union[str, dict], *, after: Optional[str] = None,
              reference: bool = False, budget: Optional[int] = None,
              partial: bool = False, certify: bool = False,
              verify: Optional[str] = None, seed: Optional[int] = None,
              unknown: bool = False, all: bool = False,  # noqa: A002
              cancel=None) -> dict:
        g = _errors()
        if all:
            raise g.InvalidError(1, "all: not offered over HTTP; iterate with rows()")
        if cancel is not None and cancel.is_set:
            raise g.CancelledError(14, "cancelled before the call")
        body: dict = {"ir": text} if isinstance(text, dict) else {"query": text}
        for k, v in (("after", after), ("budget", budget), ("seed", seed),
                     ("verify", verify)):
            if v is not None:
                body[k] = str(v) if isinstance(v, int) else v
        for k, v in (("reference", reference), ("partial", partial),
                     ("certify", certify), ("unknown", unknown)):
            if v:
                body[k] = True
        return self._post("/v1/query", body, safe=True)

    def rows(self, text: Union[str, dict], **options) -> Iterator[dict]:
        after = options.pop("after", None)
        while True:
            page = self.query(text, after=after, **options)
            yield from page["rows"]
            after = page.get("next")
            if not after:
                return

    def game(self, version: int) -> bytes:
        return self._request("GET", f"/v1/versions/{int(version)}/pgn", safe=True, raw=True)

    def _export(self, query: str, table: str, fmt: str) -> bytes:
        body = json.dumps({"query": query, "table": table, "format": fmt}).encode()
        return self._request("POST", "/v1/export", body, "application/json", safe=True, raw=True)

    def to_arrow(self, query: str = "games", table: str = "games"):
        import gpv  # the package, imported lazily (it imports this module)
        return gpv._arrow_table(self._export(query, table, "arrow"))

    def export_parquet(self, dest, query: str = "games", table: str = "games") -> int:
        import gpv
        return gpv._write_atomic(dest, self._export(query, table, "parquet"))

    def curate(self, op: dict, *, author: str, reason: str = "",
               expected: Optional[int] = None) -> dict:
        if expected is None:
            expected = self.generation
        return self._post("/v1/curate", {"expected": str(expected), "op": op,
                                         "author": author, "reason": reason})

    def _unsupported(self, *a, **k):
        g = _errors()
        raise g.UnsupportedError(-1, "not offered by the HTTP API: use the CLI or the embedded binding")

    package = delta = apply_delta = _unsupported
