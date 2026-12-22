"""DB-API 2.0 Connection for Relate."""

from typing import Any, Callable, Dict, List, NamedTuple, Optional, Tuple

from relate._native import Database, RelateNativeError
from relate.cursor import Cursor
from relate.result_summary import ResultSummary, _STAT_KEYS, _summary_of
from relate.exceptions import (
    NATIVE_ERROR_ATTRS,
    DataError,
    Error,
    OperationalError,
    ProgrammingError,
    exception_for,
)

# The native error-fact vocabulary lives in ``exceptions`` (one source:
# ``NATIVE_ERROR_ATTRS`` also derives the ``Error`` class defaults there).
# Here it is only consulted: the attributes the native module attaches to
# every ``RelateNativeError`` and the mapped DB-API exception carries
# over unchanged — the binding vocabulary (``kind``/``tck_class``) and the
# engine's ``ErrorInfo`` facts (ADR-0502 §2), the latter never re-derived
# here.


def _map_native_error(exc: RelateNativeError) -> Error:
    """Map a native engine error onto the DB-API exception tree, using the
    ``.kind`` / ``.tck_class`` attributes the native module attaches, and
    carry every native attribute over to the mapped exception. The native
    module attaches every attribute in ``NATIVE_ERROR_ATTRS`` to every error
    it raises; an instance raised by hand (a test double) carries none, and
    maps by the ``None`` pair to :class:`DatabaseError`, as before."""
    attrs = {name: getattr(exc, name, None) for name in NATIVE_ERROR_ATTRS}
    mapped = exception_for(attrs["kind"], attrs["tck_class"])(str(exc))
    for name, value in attrs.items():
        setattr(mapped, name, value)
    return mapped


def _map_call_error(exc: Exception) -> Error:
    """The single mapping policy for a native call boundary: engine errors
    (``RelateNativeError``) map by their ``.kind`` / ``.tck_class``;
    pyo3 also surfaces native failures as plain ``RuntimeError``, which is
    operational."""
    if isinstance(exc, RelateNativeError):
        return _map_native_error(exc)
    return OperationalError(str(exc))


def _native(op: Callable[..., Any], *args: Any) -> Any:
    """Run one native call; a native failure raises mapped onto the DB-API
    tree (see :func:`_map_call_error`). Returns the call's result."""
    try:
        return op(*args)
    except (RelateNativeError, RuntimeError) as e:
        raise _map_call_error(e) from None


def _native_statement(fn: Callable[..., Any], *args: Any) -> Any:
    """``_native`` plus the parameter-conversion mapping every
    statement-bearing call (`execute`, `classify`) shares: an integer out
    of 64-bit range is a ``DataError``, an unconvertible parameter type a
    ``ProgrammingError`` — one home, so the wording and the exception
    choice cannot drift between the two."""
    try:
        return fn(*args)
    except (RelateNativeError, RuntimeError) as e:
        raise _map_call_error(e) from None
    except OverflowError as e:
        # A parameter integer out of 64-bit range.
        raise DataError(str(e)) from None
    except TypeError as e:
        # An unconvertible parameter type.
        raise ProgrammingError(str(e)) from None


def _capture_native_error(op: Callable[[], Any]) -> Optional[Error]:
    """Run one native call through the canonical :func:`_native` boundary,
    returning the mapped DB-API exception instead of raising it. An error a
    nested boundary already mapped passes ``_native`` through unchanged and
    is captured as-is."""
    try:
        _native(op)
    except Error as e:
        return e
    return None


class MemoryUsage(NamedTuple):
    """``Connection.memory_usage()`` -- the logical memory charge in bytes
    (ADR-0042) and the configured cap (``None`` = unlimited)."""

    used: int
    limit: Optional[int]


class Connection:
    """A connection to a Relate database (PEP 249).

    Wraps the native (Rust) Relate engine running in-process. File-backed
    databases persist their data on ``commit()`` / ``close()`` (or ``flush()``).

    Two usage styles are supported:

    * sqlite3-style convenience -- ``connection.execute(query)`` runs the query
      and returns a result-bearing :class:`Cursor`.
    * canonical DB-API -- ``cur = connection.cursor(); cur.execute(query)``.

    Transactions
    ------------
    Connections default to **autocommit** (each statement is durable on its
    own). Set ``connection.autocommit = False`` to group statements into a
    transaction: the first statement opens it, and ``commit()`` / ``rollback()``
    end it (decision 3, backed by the engine's ``begin`` / ``commit`` /
    ``rollback``). Closing a connection with an open transaction rolls it back.
    """

    def __init__(
        self,
        database: str = ":memory:",
        namespace: str = "neo4j",
        read_only: bool = False,
        preview: Optional[str] = None,
        create: str = "if_missing",
    ):
        self._database = database
        self._autocommit = True
        # Engine errors carry .kind/.tck_class (e.g. an unknown namespace
        # is DatabaseNotFound -> OperationalError). Whether a transaction is
        # open (``transaction_active()``) and whether the handle is closed
        # (``closed``) are the engine's own facts — the binding keeps no
        # Python-side mirrors. ``preview`` is the typed opt-in (ADR-0719),
        # riding the open's union with ``RELATE_PREVIEW`` and the store's
        # ``relate.yaml``. ``create`` is ADR-0890's create mode, parsed at
        # the native boundary (a bad value is a ProgrammingError).
        self._db = _native(
            lambda: Database(
                database, namespace, read_only=read_only, preview=preview, create=create
            )
        )

    # --- DB-API required attributes / methods ----------------------------

    @property
    def autocommit(self) -> bool:
        """Whether each statement commits on its own (default ``True``)."""
        return self._autocommit

    @autocommit.setter
    def autocommit(self, value: bool) -> None:
        value = bool(value)
        if value:
            # Switching to autocommit durably ends any open transaction —
            # commit() itself owns the "is one open" decision.
            self.commit()
        self._autocommit = value

    def cursor(self) -> Cursor:
        """Return a new DB-API cursor bound to this connection."""
        self._check_closed()
        return Cursor(connection=self)

    # --- Session namespace (ADR-0117) ------------------------------------

    @property
    def namespace(self) -> str:
        """The session namespace this connection's statements run in when
        they carry no ``USE`` clause: ``"neo4j"`` or ``"system"``."""
        self._check_closed()
        return self._db.namespace()

    def set_namespace(self, name: str) -> None:
        """Change the session namespace. Names match case-insensitively.

        Raises:
            OperationalError: If ``name`` is not a fixed namespace
                (``Graph not found: <name>``, ADR-0146), or a
                transaction is open (``Cannot change the namespace while a
                transaction is open.``) -- namespaces change only between
                transactions.
        """
        self._check_closed()
        _native(lambda: self._db.set_namespace(name))

    # --- Statement timeout (ADR-0692) ------------------------------------

    @property
    def statement_timeout(self) -> Optional[float]:
        """The per-statement budget in seconds, or ``None`` (the default:
        no bound). A statement still running past it is cancelled and
        raises ``OperationalError``; the connection stays usable. Set
        ``None`` or ``0`` to clear. The embedded library applies no default;
        the network surfaces default to 30 s."""
        self._check_closed()
        return self._db.statement_timeout()

    @statement_timeout.setter
    def statement_timeout(self, seconds: Optional[float]) -> None:
        self._check_closed()
        if seconds is not None and (isinstance(seconds, bool) or not isinstance(seconds, (int, float))):
            raise TypeError("statement_timeout must be a number of seconds or None")
        _native(lambda: self._db.set_statement_timeout(seconds))

    def begin(self, *, read_only: bool = False) -> None:
        """Open a transaction now, in either autocommit mode, until
        ``commit()`` / ``rollback()`` ends it.

        With ``read_only=True`` every statement of the transaction runs under
        the engine's read access mode (ADR-0887, ADR-0742): a write is refused
        at admission with the AccessMode error (``OperationalError``), which
        fails the transaction like any statement error, so the caller rolls
        back. The mode ends with the transaction and narrows only -- it never
        widens a read-only connection.

        Raises:
            OperationalError: If a transaction is already open.
        """
        self._check_closed()
        _native(lambda: self._db.begin_transaction(read_only=read_only))

    # --- Cancellation (ADR-0906) -----------------------------------------

    def cancel(self) -> None:
        """End the statement running on this connection, from any thread.

        The one connection method that is safe to call from a thread other
        than the one that opened it (``threadsafety`` stays 1 for
        everything else): it takes no connection lock and skips the
        thread-affinity check. The running statement raises
        ``OperationalError`` (``query cancelled``) and the connection stays
        usable. A cancel with no statement running is dropped, not queued,
        so a late cancel never aborts the next statement -- a caller that
        must be sure repeats it until the statement returns. A no-op once
        the connection is closed. In an open transaction a cancelled
        statement fails the transaction (``rollback()`` ends it), as a
        timed-out one does."""
        self._db.cancel()

    def commit(self) -> Optional[str]:
        """Commit the open transaction (a no-op in autocommit mode).

        Returns the transaction's bookmark (ADR-0502 §7): the engine's commit
        sequence spelled ``relate:<n>``, monotonic per store -- or
        ``None`` when nothing was committed (autocommit mode, no open
        transaction, or a transaction that wrote nothing). An auto-commit
        write's bookmark is on its result instead
        (``cursor.consume().bookmark``).
        """
        self._check_closed()
        if not self._transaction_open():
            return None
        # A refused commit ("rollback required") leaves the engine's
        # transaction open, so rollback() still reaches it; one that
        # consumed the transaction before failing leaves none open — the
        # engine owns that fact, so there is nothing to resync here.
        return _native(self._db.commit_transaction)

    def rollback(self) -> None:
        """Roll back the open transaction, discarding its changes (a no-op in
        autocommit mode)."""
        self._check_closed()
        _native(self._rollback_open_transaction)

    # --- Query execution -------------------------------------------------

    def _raw_execute(
        self,
        query: str,
        params: Optional[Dict[str, Any]] = None,
        *,
        read_only: bool = False,
    ) -> Any:
        """Run a query, opening a transaction first if needed, and return
        the native ``QueryResult``. Native errors are mapped to the DB-API
        exception tree. Internal; used by :class:`Cursor`."""
        self._check_closed()
        # Whether a transaction is open is the engine's own fact (read
        # through :meth:`_transaction_open`, the one accessor) — no
        # Python-side mirror to keep in step — and the begin itself goes
        # through the same error-mapping boundary as every other native
        # call.
        if not self._autocommit and not self._transaction_open():
            _native(lambda: self._db.begin_transaction())
        return _native_statement(self._db.execute, query, params, read_only)

    def execute(
        self,
        query: str,
        params: Optional[Dict[str, Any]] = None,
        *,
        read_only: bool = False,
    ) -> Cursor:
        """Execute a Cypher query and return a result-bearing cursor
        (sqlite3-style convenience). ``read_only=True`` arms the read access
        mode for this statement alone (see :meth:`Cursor.execute`)."""
        result = self._raw_execute(query, params, read_only=read_only)
        return Cursor._from_native(self, result)

    def executemany(
        self, query: str, params_list: List[Dict[str, Any]]
    ) -> Cursor:
        """Execute ``query`` once for each parameter set; return the cursor
        reflecting the final execution."""
        cursor = self.cursor()
        cursor.executemany(query, params_list)
        return cursor

    def classify(
        self, statement: str, parameters: Optional[Dict[str, Any]] = None
    ) -> ResultSummary:
        """Classify a statement without executing it (ADR-0773).

        Returns the ``EXPLAIN`` run's result shape as a
        :class:`ResultSummary` — the plan-derived ``query_type``
        (``r``/``w``/``rw``/``s``), the structured ``plan`` and the
        plan-time ``notifications`` — over the statement **as sent**,
        with ``parameters`` bound so the plan is exactly the run's.
        Nothing executes under any preamble: ``classify("PROFILE CREATE
        (n)")`` answers query type ``w`` and leaves the graph untouched.
        A syntax error raises the same mapped exception ``execute``
        reports for it, echoing the caller's own statement with the
        caret at the caller's own column — no ``EXPLAIN`` prefix
        injected. Classification never opens a transaction.

        Raises:
            ProgrammingError: If the connection is closed, or the
                statement fails to parse or plan.
        """
        self._check_closed()
        result = _native_statement(self._db.classify, statement, parameters)
        return _summary_of(result)

    # --- Memory charge (ADR-0042) -----------------------------------------

    def memory_usage(self) -> "MemoryUsage":
        """The store's logical memory charge and its cap, as a
        :class:`MemoryUsage` ``(used, limit)`` named tuple.

        ``used`` is the engine's documented logical size of the live graph
        and its indexes across every namespace (ADR-0042) -- per string or
        vector payload, a 16-byte header plus its bytes -- *not* process
        RSS: it excludes allocator slack, transient load peaks and the
        scan accelerators. ``limit`` is the configured
        ``logical_graph_size_limit``, or ``None`` when unlimited.

        Raises:
            ProgrammingError: If the connection is closed.
            OperationalError: If the store is poisoned or fenced.
        """
        self._check_closed()
        used, limit = _native(self._db.memory_usage)
        return MemoryUsage(used, limit)

    # --- Lifecycle -------------------------------------------------------

    def flush(self) -> None:
        """Flush pending changes to disk (no-op for in-memory databases)."""
        self._check_closed()
        _native(self._db.flush)

    def _transaction_open(self) -> bool:
        """Whether the engine has a transaction open on this connection —
        its own fact, read through the same error-mapping boundary as
        every other native call (the binding keeps no mirror of it)."""
        return _native(self._db.transaction_active)

    def _rollback_open_transaction(self) -> None:
        """Roll back the engine's open transaction, if it has one. This
        helper is the single owner of that protocol — :meth:`rollback` and
        :meth:`close` both delegate, and each maps the helper's failures
        (the probe's already-mapped error passes through, the rollback's
        native error maps) onto the one DB-API vocabulary at its own
        boundary; whether a transaction is open is always the engine's
        own answer, via :meth:`_transaction_open`."""
        if self._transaction_open():
            self._db.rollback_transaction()

    def close(self) -> None:
        """Close the connection. Any open transaction is rolled back first
        (per the DB-API), then file-backed databases are flushed to disk.
        Both steps run; if both fail the rollback error is raised chained
        from the close error, and ``closed`` reflects the native handle's
        own liveness."""
        if not self.closed:
            rollback_error = _capture_native_error(self._rollback_open_transaction)
            close_error = _capture_native_error(self._db.close)
            if rollback_error is not None:
                raise rollback_error from close_error
            if close_error is not None:
                raise close_error from None

    @property
    def closed(self) -> bool:
        """Whether this connection is closed."""
        return self._db.closed

    def __enter__(self) -> "Connection":
        return self

    def __exit__(self, exc_type, exc_val, exc_tb) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:
            pass

    def _check_closed(self) -> None:
        if self.closed:
            raise ProgrammingError("Cannot operate on a closed connection")
