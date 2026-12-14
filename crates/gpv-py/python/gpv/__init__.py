"""GP-V, the chess game database engine: native Python binding (AAPI08).

Two connections, one API (SDK02): ``gpv.open(path)`` runs the engine in
the Python process (AAPI08); ``gpv.connect(url, token=...)`` talks to a
GP-V server over HTTP (``gpv.http``). Code moves from one to the other by
changing that one call.

    import gpv

    gpv.create("/data/bases/demo")
    with gpv.open("/data/bases/demo", write=True) as db:
        db.import_file("games.pgn")
        page = db.query('games where white ~ "carlsen" limit 10')
        for row in db.rows('games where white ~ "carlsen"'):
            pgn = db.game(row["version"])

Results are plain dicts and lists (the JSON of docs/VQL.md and
docs/ABI-C.md). Failures raise a subclass of :class:`gpv.Error`.
The interpreter lock is released while the engine works: threads that
share one ``Base`` query in parallel. A base opened before ``os.fork()``
cannot be used in the child (:class:`ForkedError`): open it again there.
"""

from __future__ import annotations

import builtins
import json
import os
from os import PathLike, fspath
from typing import Any, Iterator, Optional, Union

from . import _gpv
from .http import Client

__all__ = [
    "Base", "Cancel", "open", "create", "unpack", "abi_version", "format_version",
    "Error", "InvalidError", "StorageError", "CorruptError", "FormatVersionError",
    "LockedError", "StaleError", "ConflictError", "DiskFullError", "CounterOverflowError",
    "QuerySyntaxError", "CursorError", "BudgetError", "IntegrityError", "CancelledError",
    "NotFoundError", "ForkedError", "InternalError", "connect", "Client",
    "UnauthorizedError", "ForbiddenError", "TooLargeError", "UnavailableError",
    "QueryTimeoutError", "TransportError", "UnsupportedError",
]

__version__ = _gpv.__version__

Cancel = _gpv.Cancel
Path = Union[str, PathLike]


class Error(Exception):
    """A GP-V failure. ``code`` is the status of gpv.h (GPV_*)."""

    def __init__(self, code: int, message: str):
        super().__init__(message)
        self.code = code
        self.message = message


class InvalidError(Error):
    """Invalid argument, operation or option (GPV_INVALID, GPV_NULL, GPV_UTF8)."""


class StorageError(Error):
    """Input/output error (GPV_IO)."""


class CorruptError(Error):
    """Corrupted base, never repaired silently (GPV_CORRUPT)."""


class FormatVersionError(Error):
    """Unsupported format version (GPV_VERSION)."""


class LockedError(Error):
    """Another writer holds the base (GPV_LOCKED)."""


class StaleError(Error):
    """Prepared on a generation that is no longer current (GPV_STALE)."""


class ConflictError(Error):
    """A uniqueness policy refused the operation (GPV_CONFLICT)."""


class DiskFullError(Error):
    """Not enough free space; nothing was written (GPV_DISK_FULL)."""


class CounterOverflowError(Error):
    """An identifier counter would overflow (GPV_OVERFLOW)."""


class QuerySyntaxError(Error):
    """VQL syntax error (GPV_SYNTAX)."""


class CursorError(Error):
    """Cursor of another query or generation (GPV_CURSOR)."""


class BudgetError(Error):
    """Budget exhausted, no partial result asked (GPV_BUDGET)."""


class IntegrityError(Error):
    """Two ways of answering disagree (GPV_INTEGRITY)."""


class CancelledError(Error):
    """Stopped through a :class:`Cancel` (GPV_CANCELLED)."""


class NotFoundError(Error):
    """No such object (GPV_NOT_FOUND)."""


class ForkedError(Error):
    """Base opened by another process, before a fork (GPV_FORKED)."""


class InternalError(Error):
    """Internal panic caught; the base may be unusable (GPV_PANIC)."""


# Errors of the HTTP connection only (gpv.connect).

class UnauthorizedError(Error):
    """Missing or unknown token (HTTP 401)."""


class ForbiddenError(Error):
    """Token scope too low, host or origin refused, read-only server (HTTP 403)."""


class TooLargeError(Error):
    """Request body above the server's limit (HTTP 413)."""


class UnavailableError(Error):
    """Server overloaded or stopping (HTTP 503); safe calls were retried."""


class QueryTimeoutError(Error):
    """The server stopped the query at its time limit (HTTP 504)."""


class TransportError(Error):
    """Connection, TLS or client timeout failure; nothing was answered."""


class IncompatibleError(FormatVersionError):
    """The server speaks another major version of the HTTP API."""


class UnsupportedError(Error):
    """Not offered by this connection (packages over HTTP)."""


_CLASSES = {
    1: InvalidError, 2: StorageError, 3: CorruptError, 4: FormatVersionError,
    5: LockedError, 6: StaleError, 7: ConflictError, 8: DiskFullError,
    9: CounterOverflowError, 10: QuerySyntaxError, 11: CursorError, 12: BudgetError,
    13: IntegrityError, 14: CancelledError, 15: NotFoundError, 16: InvalidError,
    17: InvalidError, 18: ForkedError, 19: InternalError,
}


def _call(f, *args):
    try:
        return f(*args)
    except _gpv.GpvError as e:
        code, message = e.args
        raise _CLASSES.get(code, Error)(code, message) from None


def _json(f, *args) -> Any:
    return json.loads(_call(f, *args))


def _arrow_table(stream: bytes):
    try:
        import pyarrow.ipc  # noqa: PLC0415 (optional dependency)
    except ImportError:
        raise ImportError("to_arrow() needs pyarrow (pip install pyarrow); "
                          "export_parquet() does not") from None
    return pyarrow.ipc.open_stream(stream).read_all()


def _write_atomic(dest: Path, data: bytes) -> int:
    dest = os.fspath(dest)
    tmp = dest + ".tmp"
    try:
        with builtins.open(tmp, "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, dest)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise
    return len(data)


def _options(**kw) -> Optional[str]:
    kw = {k: v for k, v in kw.items() if v is not None and v is not False}
    return json.dumps(kw) if kw else None


def abi_version() -> int:
    """ABI version of the library, ``major << 16 | minor``."""
    return _gpv.abi_version()


def format_version() -> int:
    """Format version the library writes, ``major << 16 | minor``."""
    return _gpv.format_version()


def create(path: Path) -> None:
    """Creates an empty base in directory ``path``."""
    _call(_gpv.create, fspath(path))


def unpack(package: Path, dest: Path) -> None:
    """Unpacks a portable package into the new directory ``dest``."""
    _call(_gpv.unpack, fspath(package), fspath(dest))


def connect(url: str, token: Optional[str] = None, timeout: float = 150.0) -> "Client":
    """Connects to a GP-V server (``http://gpv:8787`` on its Compose network,
    or its public address). ``token`` is never logged nor shown."""
    return Client(url, token=token, timeout=timeout)


def open(path: Path, write: bool = False) -> "Base":  # noqa: A001 (as io.open)
    """Opens a base (directory, or portable package for reading)."""
    return Base(path, write=write)


class Base:
    """An open base. Use it as a context manager, or call :meth:`close`."""

    def __init__(self, path: Path, write: bool = False):
        self._b = _call(_gpv.Base, fspath(path), write)

    def __enter__(self) -> "Base":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def close(self) -> None:
        """Closes the base; calls still running finish first."""
        self._b.close()

    @property
    def closed(self) -> bool:
        return self._b.closed

    @property
    def writer(self) -> bool:
        """Whether this handle is the single writer."""
        return _call(lambda: self._b.writer)

    @property
    def generation(self) -> int:
        """Current generation."""
        return _call(self._b.generation)

    # Administration

    def stat(self) -> dict:
        return _json(self._b.stat)

    def content(self) -> dict:
        """What the base holds: games, dates, results, and the data games give."""
        return _json(self._b.content)

    def language(self) -> dict:
        """VQL described by the engine: rules, conditions, examples, grammar."""
        return _json(_gpv.language)

    def verify(self) -> dict:
        """Full verification: ``{"generation", "problems", "leftovers"}``."""
        return _json(self._b.verify)

    def backup(self, dest: Path) -> dict:
        """Online backup into the new directory ``dest``; its inventory."""
        return _json(self._b.backup, fspath(dest))

    # Import

    def import_pgn(self, data: Union[bytes, str], *, origin: Optional[str] = None,
                   partial: bool = False, keep_prefix: bool = False,
                   batch_mib: Optional[int] = None) -> dict:
        """Imports a PGN source (plain or zstd) held in memory, then publishes."""
        if isinstance(data, str):
            data = data.encode("utf-8")
        opts = _options(origin=origin, partial=partial, keep_prefix=keep_prefix,
                        batch_mib=batch_mib)
        return _json(self._b.import_bytes, data, opts)

    def import_file(self, path: Path, *, origin: Optional[str] = None,
                    partial: bool = False, keep_prefix: bool = False,
                    batch_mib: Optional[int] = None) -> dict:
        """Imports a PGN file (plain or zstd), then publishes."""
        opts = _options(origin=origin, partial=partial, keep_prefix=keep_prefix,
                        batch_mib=batch_mib)
        return _json(self._b.import_file, fspath(path), opts)

    # Queries

    def query(self, text: Union[str, dict], *, after: Optional[str] = None,
              reference: bool = False, budget: Optional[int] = None,
              partial: bool = False, certify: bool = False,
              verify: Optional[str] = None, seed: Optional[int] = None,
              unknown: bool = False, all: bool = False,  # noqa: A002
              cancel: Optional[Cancel] = None) -> dict:
        """Runs a VQL query (text) or GP-V-IR (dict); one page (docs/VQL.md §3.6).

        ``page["certificate"]["certainty"]`` says what the answer proves:
        ``"certain"`` (no row then means no game of the base matches),
        ``"uncertain"`` (``unknown`` games lack the data to decide),
        ``"not_counted"`` or ``"partial"`` (docs/VQL.md §3.6 bis).
        ``verify``: ``"sample"`` (default, 32 versions replayed on their
        record), ``"none"`` or ``"full"`` (the whole query again without
        index); ``page["certificate"]["verification"]`` states it.
        """
        ir = not isinstance(text, str)
        source = json.dumps(text) if ir else text
        opts = _options(ir=ir, after=after, reference=reference, budget=budget,
                        partial=partial, certify=certify, verify=verify, seed=seed,
                        unknown=unknown, all=all)
        return _json(self._b.query, source, opts, cancel)

    def rows(self, text: Union[str, dict], **options) -> Iterator[dict]:
        """Every row of a query, following the cursors page after page."""
        after = options.pop("after", None)
        while True:
            page = self.query(text, after=after, **options)
            yield from page["rows"]
            after = page.get("next")
            if not after:
                return

    def game(self, version: int) -> bytes:
        """Bytes of a stored version, as acquired (PGN)."""
        return _call(self._b.game, version)

    # Export (K29)

    def to_arrow(self, query: str = "games", table: str = "games"):
        """The ``games`` or ``moves`` table of the games ``query`` selects,
        as a ``pyarrow.Table`` (needs pyarrow).

        What is computed from it outside GP-V carries no certificate: the
        schema's metadata says so, with the base, generation and query."""
        return _arrow_table(_call(self._b.export, query, table, False))

    def export_parquet(self, dest: Path, query: str = "games", table: str = "games") -> int:
        """Writes the table as a Parquet file at ``dest`` (no pyarrow
        needed); returns its size in bytes."""
        data = _call(self._b.export, query, table, True)
        return _write_atomic(dest, data)

    # Curation

    def curate(self, op: dict, *, author: str, reason: str = "",
               expected: Optional[int] = None) -> dict:
        """Applies one curation operation (as in the journal).

        ``expected`` is the generation the operation was prepared on; if a
        writer published since, :class:`StaleError` is raised and nothing
        is written. ``None`` takes the current generation. ``author`` is
        an operator identifier, not a name.
        """
        if expected is None:
            expected = self.generation
        return _json(self._b.curate, expected, json.dumps(op), author, reason)

    # Packages

    def package(self, dest: Path, *, no_sources: bool = False,
                notice: Optional[str] = None, key_hex: Optional[str] = None) -> dict:
        """Writes a portable package of the current generation."""
        opts = _options(no_sources=no_sources, notice=notice, key_hex=key_hex)
        return _json(self._b.package, fspath(dest), opts)

    def delta(self, source: Path, dest: Path, *, no_sources: bool = False,
              notice: Optional[str] = None, key_hex: Optional[str] = None) -> dict:
        """Writes a signed delta from package ``source`` to this generation."""
        opts = _options(no_sources=no_sources, notice=notice, key_hex=key_hex)
        return _json(self._b.delta, fspath(source), fspath(dest), opts)

    def apply_delta(self, delta: Path, trusted_hex: str) -> dict:
        """Applies a signed delta, trusting the public key ``trusted_hex``."""
        return _json(self._b.apply_delta, fspath(delta), trusted_hex)
