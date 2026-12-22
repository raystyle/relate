//! Relate Python bindings via pyo3.
//!
//! Compiled as the private extension module `relate._native`. The public
//! Python API (`relate.connect()`, `Connection`, `Cursor`, the DB-API
//! exception tree) lives in `python/relate/` and wraps the `Database` class
//! exposed here.
//!
//! # What crosses the boundary
//!
//! Query results are returned as *rich* Python objects, not magic-key dicts:
//! nodes and relationships become [`Node`] / [`Relationship`] instances that
//! expose their element ids and topology (a `Relationship` carries
//! `start_node` / `end_node` ids, so a graph can be reconstructed on the Python
//! side); every entity carries the engine's `elementId()` string (ADR-0502
//! §6), relationships their endpoints' too; paths become [`Path`]; points
//! become [`Point`]; durations become [`Duration`] (months, days, seconds,
//! nanoseconds — lossless, ADR-0502 §1); vectors become [`Vector`]; the other
//! temporal values become the matching `datetime` objects where those are
//! lossless and [`Temporal`] where they are not (sub-microsecond nanoseconds,
//! or a named zone); geometries become self-describing dicts (the canonical
//! `relate_model::wire` shape).
//!
//! Parameters convert in the other direction too: Python `datetime` /
//! `date` / `time` / `timedelta`, [`Duration`], [`Point`] and [`Vector`] map
//! onto the matching `CypherValue`, and a truly unconvertible object raises a
//! typed error instead of being silently stringified.
//!
//! # Errors
//!
//! Relate failures raise [`RelateNativeError`] (a subclass of
//! `RuntimeError`, for backward compatibility) carrying `.kind` and
//! `.tck_class` attributes from `relate::binding_error_metadata`, plus the
//! engine's classification facts from `relate::error_info` (ADR-0502 §2):
//! `.neo4j_code`, `.gql_status`, `.stage` and `.retryable`. The Python
//! package maps `kind`/`tck_class` onto the DB-API exception tree
//! (`IntegrityError`, `DataError`, `ProgrammingError`, …) and carries every
//! attribute over to the mapped exception.
//!
//! # Threading
//!
//! The GIL is released (`py.detach`) for queries (including introspection),
//! transaction control, the memory-usage read, store open and clone,
//! checkpoint, and explicit teardown. Other Python threads can make
//! progress even during a blocking engine call such as a commit's WAL sync.
//! `Database.cancel()` is the one exception to the affinity rule (ADR-0906).
//! A `Database` is thread-affine (the DB-API `threadsafety` level is 1: module
//! shareable, connections not): it records the thread that opened it and every
//! engine access from another thread fails with a typed
//! [`RelateNativeError`] (`kind = "WrongThread"`, which the Python package
//! maps to `ProgrammingError`) — the `sqlite3` behavior, never a pyo3 panic.
//! Dropping the last reference on another thread is safe: the Rust `Drop`
//! impl runs the checkpoint from that thread.

#![deny(unsafe_op_in_unsafe_fn)]

use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyType};
use relate::{
    query_result_to_cypher_rows, CloneOptions, Connection as RelateConnection,
    Database as RelateDatabase, Error as RelateError, OpenMode, OpenOptions, SnapshotCodecKind,
    Value,
};
use relate_arrow::record_batch::result_to_record_batch;
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard, PoisonError};

mod convert;
mod errors;
mod graph_values;
mod open;
mod result;
mod temporal_values;
mod vector_values;
mod walk;

use convert::optional_params_to_values;
use errors::{binding_err_to_py, relate_err_to_py, BindingErrorKind, RelateNativeError};
use graph_values::{Node, Path, Point, Relationship};
use open::{bundle_bytes_from_py, create_mode_from_py, OpenSource, Origin};
use result::QueryResult;
use temporal_values::{Duration, Temporal};
use vector_values::Vector;

/// A Relate graph database instance.
///
/// `Database()` or `Database(":memory:")` opens an in-memory database.
/// Any other path opens a Relate directory with a WAL; its data persists on
/// each commit and is checkpointed by `flush()` / `close()`. The bytes of a
/// `.rl` bundle — a downloaded artifact, an attachment, an in-process
/// buffer — open through the `open_bytes` classmethod (ADR-0835): an
/// ephemeral read-only view with no host file and no lock;
/// `clone_from_bytes` copies them into a new writable store.
///
/// The optional second argument selects the session namespace (ADR-0117 §4):
/// `"neo4j"` (default) or `"system"`, matched case-insensitively. Any
/// other name fails with the ordinary `Graph not found` rejection.
///
/// The keyword-only `preview` argument is the typed preview opt-in
/// (ADR-0719, ADR-0931): a comma-separated feature-name list, the same
/// grammar as `RELATE_PREVIEW`, unioned at the open with the variable and
/// the store's `relate.yaml` declaration. An unknown preview feature name
/// emits `warning: unknown preview feature '<name>' in preview; ignoring
/// (known features: ...)` on `stderr` and the open proceeds with the valid
/// names; only a non-UTF-8 `RELATE_PREVIEW` remains a hard open error. The
/// opt-in survives `reset()`.
///
/// The keyword-only `create` argument (ADR-0890) selects whether the open
/// may create the store: `"if_missing"` (the default) adopts an existing
/// store and creates a missing one, `"must_exist"` never creates (a
/// missing store raises with `kind = "StoreNotFound"`, a zero-length
/// `.rl` file with the invalid-store-file refusal), and
/// `"must_not_exist"` creates only (an existing store raises with
/// `kind = "StoreAlreadyExists"`; of concurrent opens exactly one wins).
/// An unknown value is a `ProgrammingError`. The choice is the
/// construction's alone: `reset()` reopens the store that now exists,
/// with the default create mode.
///
/// Thread-affine (DB-API `threadsafety = 1`): the opening thread is recorded
/// and every engine access from any other thread raises a
/// [`RelateNativeError`] with `kind = "WrongThread"` (mapped to
/// `ProgrammingError` by the Python package). The class is sendable so a
/// foreign-thread *drop* stays safe — the checkpoint runs from that thread —
/// but no engine operation ever runs there.
#[pyclass]
struct Database {
    engine: Option<EngineHandles>,
    /// What `reset()` reopens: the store path this instance was
    /// constructed with, together with its open request (the mode and the
    /// typed preview opt-in, ADR-0719, reused whole by `reset()` so a
    /// reset keeps what the caller asked for) — or the nothing an
    /// ephemeral bundle-bytes open leaves behind, its source released
    /// once the load completes (ADR-0835). One enum owns the whole
    /// reopen request: a bytes handle structurally carries nothing to
    /// reopen, and reset answers from the handle's own shape.
    origin: Origin,
    /// The thread that constructed this instance — the only thread allowed to
    /// touch the engine (GH #352 / LABS-700).
    owner: std::thread::ThreadId,
}

/// The live engine handles behind a [`Database`]: one liveness fact, present
/// from `new` until `close` / `reset` takes it — never one handle without
/// the other, which is why the pair is only ever assembled inside
/// [`Database::open_handles_off_gil`].
struct EngineHandles {
    db: RelateDatabase,
    /// The connection's cancel handle (ADR-0906): `Send + Sync`, never
    /// behind `conn`'s mutex, so [`Database::cancel`] reaches a running
    /// statement from any thread without the affinity check or the lock.
    cancel: relate::CancelHandle,
    /// The engine connection is `Send` but not `Sync` (it owns a write-scratch
    /// `RefCell` and interior `Cell`s), while a sendable pyclass must be
    /// `Sync`. The `Mutex` supplies the missing bound; it is structurally
    /// uncontended — `check_owner_thread` admits only the opening thread, so
    /// at most one guard exists at any time.
    conn: Mutex<RelateConnection>,
}

impl Drop for Database {
    fn drop(&mut self) {
        // The deferred cleanup for a foreign-thread release (GH #352): the one
        // engine touch that runs without the affinity check, from whatever
        // thread drops the last reference — so a failure is reported, never
        // swallowed. The close shape, not the force-dump: a session with
        // nothing pending over the published snapshot writes nothing
        // (ADR-0646) — the `flush`/`reset`/`close` methods stay the
        // explicit always-write spellings.
        if let Some(engine) = self.engine.as_ref() {
            if let Err(e) = engine.db.checkpoint_if_pending() {
                eprintln!("relate: final checkpoint on drop failed: {e}");
            }
        }
    }
}

/// A Rust-side execution error carried out of `detach` (where the GIL is
/// released and a `PyErr` cannot be constructed), mapped to a `PyErr` once the
/// GIL is reacquired.
enum ExecError {
    Relate(RelateError),
    Other(String),
}

impl From<RelateError> for ExecError {
    fn from(e: RelateError) -> Self {
        ExecError::Relate(e)
    }
}

/// The one off-GIL engine hand-off: release the GIL around `run` (which
/// touches no Python state), then map its error to a `PyErr` once the GIL
/// is back. Binding-level failures (the Arrow conversion path) carry the
/// `InternalError` kind so the Python package maps them onto the DB-API
/// tree instead of degrading to the generic `DatabaseError` fallback.
fn off_gil<T: Send, E: Into<ExecError>>(
    py: Python<'_>,
    run: impl FnOnce() -> Result<T, E> + Send,
) -> PyResult<T> {
    py.detach(|| run().map_err(Into::into))
        .map_err(|e: ExecError| match e {
            ExecError::Relate(e) => relate_err_to_py(py, &e),
            ExecError::Other(msg) => binding_err_to_py(py, BindingErrorKind::InternalError, msg),
        })
}

impl Database {
    /// Refuse an engine access from any thread other than the opening one
    /// (DB-API `threadsafety = 1`). Typed, never a panic: the error carries
    /// `kind = "WrongThread"`, which the Python package maps to
    /// `ProgrammingError` — the `sqlite3` behavior (GH #352 / LABS-700).
    ///
    /// Called by the handle accessors below and by `close`; `Drop` is the
    /// one engine touch that deliberately runs without it (a foreign-thread
    /// release has to clean up, GH #352).
    fn check_owner_thread(&self, py: Python<'_>) -> PyResult<()> {
        if self.owner == std::thread::current().id() {
            return Ok(());
        }
        // A connection finalized at interpreter exit after its owning thread
        // ended (GH #1803): the typed error below normalizes a `PyErr`, and
        // pyo3 panics when it attaches to an interpreter that is no longer
        // initialized (`Py_IsInitialized` is already 0 while `Py_Finalize`
        // clears modules). A plain lazy `RuntimeError` is never normalized
        // here, and the Python package maps it to `OperationalError` like
        // any other native failure; `__del__` discards it.
        // SAFETY: `Py_IsInitialized` is callable with or without the GIL.
        if unsafe { pyo3::ffi::Py_IsInitialized() } == 0 {
            return Err(pyo3::exceptions::PyRuntimeError::new_err(
                "Relate connection finalized after its opening thread ended",
            ));
        }
        Err(binding_err_to_py(
            py,
            BindingErrorKind::WrongThread,
            "Relate connection used from a thread other than the one that \
             opened it: connections are thread-affine (DB-API threadsafety = 1). \
             Create the connection on the thread that uses it."
                .to_string(),
        ))
    }

    /// The closed-store refusal, one spelling for both handle accessors.
    /// Typed like every other binding-level refusal: `kind =
    /// "ConnectionClosed"`, which the Python package maps to
    /// `ProgrammingError` (its documented "operating on a closed connection"
    /// case).
    fn closed_err(py: Python<'_>) -> PyErr {
        binding_err_to_py(
            py,
            BindingErrorKind::ConnectionClosed,
            "database is closed".to_string(),
        )
    }

    /// The one engine-handle accessor for the GIL-side paths: thread-affinity
    /// check, closed check, and the live handles. Every engine read or write
    /// on the owner thread goes through here or through its `lock_conn`
    /// twin, which re-checks; `Drop` and `close` are the two
    /// documented exceptions (`Drop` has no owner guarantee, `close` must
    /// no-op when already closed).
    fn engine(&self, py: Python<'_>) -> PyResult<&EngineHandles> {
        self.check_owner_thread(py)?;
        self.engine.as_ref().ok_or_else(|| Self::closed_err(py))
    }

    /// The engine connection guard, after the affinity and closed checks.
    /// Poisoning (a lock abandoned by an engine panic mid-query) is recovered
    /// with [`PoisonError::into_inner`]: the mutex exists only for pyo3's
    /// `Sync` bound, never for mutual exclusion, so the guard's data is
    /// exactly what the panicking call left — the same state the owner
    /// thread sees today after catching a `PanicException` and continuing.
    fn lock_conn(&self, py: Python<'_>) -> PyResult<MutexGuard<'_, RelateConnection>> {
        let engine = self.engine(py)?;
        Ok(engine.conn.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Checkpoint one engine handle, mapping the engine error — the one
    /// spelling of the explicit checkpoint call, used by `flush` and `reset`.
    /// The engine itself no-ops read-only stores. The snapshot write runs
    /// with the GIL released (GH #1017): it touches no Python state.
    fn checkpoint_of(engine: &EngineHandles, py: Python<'_>) -> PyResult<()> {
        off_gil(py, || engine.db.checkpoint_if_writable())
    }

    /// The close-shape sibling of [`Self::checkpoint_of`] (ADR-0646): a
    /// session with nothing pending over the published snapshot writes no
    /// byte, so a writable open + close leaves the store file untouched.
    /// `flush` and `reset` stay the explicit always-write spellings.
    fn close_checkpoint_of(engine: &EngineHandles, py: Python<'_>) -> PyResult<()> {
        off_gil(py, || engine.db.checkpoint_if_pending())
    }

    /// Checkpoint the live store after the affinity and closed checks — the
    /// `flush` policy, which refuses a closed store.
    fn checkpoint(&self, py: Python<'_>) -> PyResult<()> {
        Self::checkpoint_of(self.engine(py)?, py)
    }

    /// After the affinity and closed checks, run Rust work on the calling
    /// thread without holding the GIL. The guard stays here; only the `Send`
    /// reborrow enters the closure; [`off_gil`] maps the error once the GIL
    /// is back.
    fn with_conn_off_gil<T: Send, E: Into<ExecError>>(
        &self,
        py: Python<'_>,
        run: impl FnOnce(&mut RelateConnection) -> Result<T, E> + Send,
    ) -> PyResult<T> {
        let mut conn = self.lock_conn(py)?;
        let connection: &mut RelateConnection = &mut conn;
        off_gil(py, move || run(connection))
    }

    /// The one off-GIL engine hand-off behind `execute`, `execute_arrow`
    /// and `classify`: convert the Python params, release the GIL, run the
    /// statement call (`run` — `query_with_params` or `classify`, the two
    /// `(&mut Connection, &str, BTreeMap<String, Value>) -> Result<QueryResult>`
    /// entry points), and feed the result to `tail` — all in one GIL-release
    /// window, with the error mapped to a `PyErr` once the GIL is back.
    #[allow(clippy::type_complexity)]
    fn run_engine_off_gil<T: Send>(
        &self,
        py: Python<'_>,
        run: fn(
            &mut RelateConnection,
            &str,
            std::collections::BTreeMap<String, Value>,
        ) -> Result<relate::QueryResult, RelateError>,
        query: &str,
        params: Option<&Bound<'_, PyAny>>,
        tail: impl FnOnce(relate::QueryResult) -> Result<T, ExecError> + Send,
    ) -> PyResult<T> {
        let rust_params = optional_params_to_values(params)?;
        self.with_conn_off_gil(py, move |connection| {
            tail(run(connection, query, rust_params)?)
        })
    }

    fn scalar_count(&self, py: Python<'_>, query: &str) -> PyResult<usize> {
        let result = self.with_conn_off_gil(py, |conn| conn.query(query))?;
        match result.rows.first().and_then(|row| row.first()) {
            Some(Value::Int(value)) => usize::try_from(*value).map_err(|_| {
                binding_err_to_py(
                    py,
                    BindingErrorKind::InternalError,
                    "count is out of range".to_string(),
                )
            }),
            _ => Err(binding_err_to_py(
                py,
                BindingErrorKind::InternalError,
                "count query returned an unexpected value".to_string(),
            )),
        }
    }

    fn string_column(&self, py: Python<'_>, query: &str) -> PyResult<Vec<String>> {
        let result = self.with_conn_off_gil(py, |conn| conn.query(query))?;
        result
            .rows
            .iter()
            .map(|row| match row.first() {
                Some(Value::String(value)) => Ok(String::from(&**value)),
                _ => Err(binding_err_to_py(
                    py,
                    BindingErrorKind::InternalError,
                    "introspection query returned an unexpected value".to_string(),
                )),
            })
            .collect()
    }
}

/// `Connection::query_with_params` under the read access mode for the call
/// alone (ADR-0887): the scoped arm restores the connection's mode on every
/// exit, so the flag cannot leak into the next statement.
fn query_read_only(
    conn: &mut RelateConnection,
    query: &str,
    params: std::collections::BTreeMap<String, Value>,
) -> Result<relate::QueryResult, RelateError> {
    conn.with_read_only(|c| c.query_with_params(query, params))
}

#[pymethods]
impl Database {
    #[new]
    #[pyo3(signature = (path = ":memory:".to_string(), namespace = "neo4j".to_string(), *, read_only = false, preview = None, create = "if_missing".to_string()))]
    fn new(
        py: Python<'_>,
        path: String,
        namespace: String,
        read_only: bool,
        preview: Option<String>,
        create: String,
    ) -> PyResult<Self> {
        let options = OpenOptions {
            mode: if read_only {
                OpenMode::ReadOnly
            } else {
                OpenMode::Writable
            },
            create: create_mode_from_py(py, &create)?,
            ..Default::default()
        };
        Self::open_constructed(py, options, preview, &namespace, OpenSource::Path(path))
    }

    /// Open the store a `.rl` bundle's bytes carry as an ephemeral
    /// read-only view (ADR-0835): `data` are the exact contents of a
    /// `.rl` single-file bundle — a downloaded artifact, an attachment,
    /// an in-process buffer — parsed in memory through the same container
    /// validation a `.rl` path open runs, with no host file, no lock and
    /// no filesystem touch. The snapshot loads and any in-bundle WAL past
    /// the checkpoint replays. Read-only by construction: writes and
    /// checkpoints refuse exactly like `read_only=True`, and there is no
    /// mode to ask for. `reset()` refuses — the bytes are released once
    /// the load completes, so there is no source to reopen; a writable
    /// store comes only from `clone_from_bytes`.
    ///
    /// `preview` follows `Database(path, preview=...)` (ADR-0719): the
    /// typed opt-in, unioned at the open with `RELATE_PREVIEW` and the
    /// bundle's in-band `relate.yaml` list.
    #[classmethod]
    #[pyo3(signature = (data, namespace = "neo4j".to_string(), *, preview = None))]
    fn open_bytes(
        _cls: &Bound<'_, PyType>,
        py: Python<'_>,
        data: &Bound<'_, PyAny>,
        namespace: String,
        preview: Option<String>,
    ) -> PyResult<Self> {
        let bytes = bundle_bytes_from_py(data)?;
        Self::open_constructed(
            py,
            OpenOptions::default(),
            preview,
            &namespace,
            OpenSource::BundleBytes(bytes),
        )
    }

    /// Copy the database a `.rl` bundle's bytes carry into a new store
    /// (ADR-0835): the bytes open in memory as the clone's frozen source
    /// — read-only, WAL replayed, container and committed config
    /// validated — and publish through the clone machinery: the
    /// destination format follows its path suffix (`.rl` = bundle,
    /// anything else a directory), the create is exclusive (an existing
    /// destination is refused; a failure removes what it created), and
    /// the source codec is kept unless `to_snapshot_format` names
    /// another. The bytes never receive a host path, and a refused
    /// source never creates the destination. The clone opens nothing:
    /// open `dest` with `Database(dest)` / `relate.connect(dest)` for
    /// the writable store.
    #[classmethod]
    #[pyo3(signature = (data, dest, *, to_snapshot_format = None))]
    fn clone_from_bytes(
        _cls: &Bound<'_, PyType>,
        py: Python<'_>,
        data: &Bound<'_, PyAny>,
        dest: String,
        to_snapshot_format: Option<String>,
    ) -> PyResult<()> {
        let bytes = bundle_bytes_from_py(data)?;
        let to_snapshot_format = to_snapshot_format
            .map(|name| SnapshotCodecKind::from_str(&name).map_err(|e| relate_err_to_py(py, &e)))
            .transpose()?;
        let options = CloneOptions {
            to_snapshot_format,
            ..CloneOptions::default()
        };
        py.detach(move || RelateDatabase::clone_from_bytes(&bytes, &dest, options))
            .map_err(|e| relate_err_to_py(py, &e))
    }

    /// The session namespace this connection's statements run in when they
    /// carry no `USE` clause (ADR-0117 §4): `neo4j` or `system`.
    fn namespace(&self, py: Python<'_>) -> PyResult<String> {
        Ok(self.lock_conn(py)?.namespace().to_string())
    }

    /// Change the session namespace (ADR-0117 §4). Names match
    /// case-insensitively; an unknown name fails with `DatabaseNotFound`.
    /// Fails while a transaction is open: namespaces change only between
    /// transactions (ADR-0116 §5).
    fn set_namespace(&self, py: Python<'_>, name: &str) -> PyResult<()> {
        let mut conn = self.lock_conn(py)?;
        conn.set_namespace(name)
            .map_err(|e| relate_err_to_py(py, &e))?;
        Ok(())
    }

    /// The statement budget in seconds (ADR-0692), or `None` when each
    /// statement runs unbounded (the default).
    fn statement_timeout(&self, py: Python<'_>) -> PyResult<Option<f64>> {
        Ok(self
            .lock_conn(py)?
            .statement_timeout()
            .map(|budget| budget.as_secs_f64()))
    }

    /// Bound each following statement to `seconds` (ADR-0692); `None` or `0`
    /// clears the bound. A statement past its budget is cancelled and
    /// raises with the timeout message; the connection stays usable. A
    /// negative, NaN or infinite value is a `ValueError`.
    #[pyo3(signature = (seconds=None))]
    fn set_statement_timeout(&self, py: Python<'_>, seconds: Option<f64>) -> PyResult<()> {
        let limit = match seconds {
            None => None,
            Some(s) if s.is_finite() && s >= 0.0 => {
                let budget = std::time::Duration::try_from_secs_f64(s).map_err(|_| {
                    pyo3::exceptions::PyValueError::new_err("statement timeout is out of range")
                })?;
                (!budget.is_zero()).then_some(budget)
            }
            Some(_) => {
                return Err(pyo3::exceptions::PyValueError::new_err(
                    "statement timeout must be a non-negative number of seconds",
                ))
            }
        };
        self.lock_conn(py)?.set_statement_timeout(limit);
        Ok(())
    }

    /// End the statement running on this connection at its next poll
    /// (ADR-0906). The one method callable from any thread: it skips the
    /// thread-affinity check and takes no connection lock, so it reaches a
    /// statement another thread is running (the GIL is released around it).
    /// The cancelled statement raises with the cancellation error
    /// (`query cancelled`); a cancel with no statement running is dropped,
    /// never queued, and a closed database ignores it.
    fn cancel(&self) {
        if let Some(engine) = self.engine.as_ref() {
            engine.cancel.cancel();
        }
    }

    /// Execute a Cypher query and return the result. With `read_only` the
    /// statement runs under the read access mode for this call alone
    /// (ADR-0887): a write is refused at admission with the AccessMode error.
    #[pyo3(signature = (query, params=None, read_only=false))]
    fn execute(
        &self,
        py: Python<'_>,
        query: &str,
        params: Option<&Bound<'_, PyAny>>,
        read_only: bool,
    ) -> PyResult<QueryResult> {
        let result = self.run_engine_off_gil(
            py,
            if read_only {
                query_read_only
            } else {
                RelateConnection::query_with_params
            },
            query,
            params,
            Ok,
        )?;
        QueryResult::from_engine(py, result)
    }

    /// Classify a Cypher statement without executing it (ADR-0773): the
    /// `EXPLAIN` run's result shape — no columns or rows, the plan-derived
    /// `query_type`, the structured `plan` and the plan-time
    /// `notifications` — over the statement **as sent**, with `params`
    /// bound so the plan is exactly the run's. A caller-typed `PROFILE`
    /// classifies as the statement it wraps and never runs; a syntax
    /// error echoes the caller's own statement, caret included, exactly
    /// as `execute` reports it.
    #[pyo3(signature = (query, params=None))]
    fn classify(
        &self,
        py: Python<'_>,
        query: &str,
        params: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<QueryResult> {
        let result = self.run_engine_off_gil(py, RelateConnection::classify, query, params, Ok)?;
        QueryResult::from_engine(py, result)
    }

    /// Execute a Cypher query and return the result as Arrow IPC bytes.
    ///
    /// Returns bytes containing an Arrow IPC stream message. Deserialize in Python:
    /// ```python
    /// import pyarrow as pa
    /// buf = db.execute_arrow("MATCH (n) RETURN n.name, n.age")
    /// reader = pa.ipc.open_stream(buf)
    /// batch = reader.read_all()  # pyarrow.Table
    /// df = batch.to_pandas()
    /// ```
    #[pyo3(signature = (query, params=None))]
    fn execute_arrow(
        &self,
        py: Python<'_>,
        query: &str,
        params: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        // Serialize the engine result to Arrow IPC in the same GIL-release
        // window the query ran in.
        let buf = self.run_engine_off_gil(
            py,
            RelateConnection::query_with_params,
            query,
            params,
            |result| {
                let rows = query_result_to_cypher_rows(&result);
                let batch = result_to_record_batch(&result.header.columns, &rows)
                    .map_err(|e| ExecError::Other(format!("Arrow conversion error: {e}")))?;
                let mut buf = Vec::new();
                {
                    let mut writer =
                        arrow_ipc::writer::StreamWriter::try_new(&mut buf, &batch.schema())
                            .map_err(|e| ExecError::Other(format!("IPC writer error: {e}")))?;
                    writer
                        .write(&batch)
                        .map_err(|e| ExecError::Other(format!("IPC write error: {e}")))?;
                    writer
                        .finish()
                        .map_err(|e| ExecError::Other(format!("IPC finish error: {e}")))?;
                }
                Ok(buf)
            },
        )?;

        Ok(PyBytes::new(py, &buf).into_any().unbind())
    }

    /// Whether the backing store provides atomic transactions.
    fn supports_transactions(&self) -> bool {
        true
    }

    /// The store's logical memory charge and its cap (ADR-0042): live graph
    /// plus index logical bytes across every namespace — the meter the
    /// `logical_graph_size_limit` is enforced on, never OS RSS — and the
    /// configured limit (`None` when unlimited). A closed or poisoned
    /// store is a typed error.
    fn memory_usage(&self, py: Python<'_>) -> PyResult<(u64, Option<u64>)> {
        let db = &self.engine(py)?.db;
        off_gil(py, || db.memory_usage())
    }

    /// Whether a transaction is currently active on the backing store.
    fn transaction_active(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(self.lock_conn(py)?.in_transaction())
    }

    /// Begin a transaction on the backing store; with `read_only` every
    /// statement of it runs under the read access mode (ADR-0887).
    #[pyo3(signature = (read_only=false))]
    fn begin_transaction(&self, py: Python<'_>, read_only: bool) -> PyResult<()> {
        self.with_conn_off_gil(py, |conn| {
            if read_only {
                conn.begin_read_only()
            } else {
                conn.begin()
            }
        })
    }

    /// Durably commit the active transaction and return its bookmark
    /// (ADR-0502 §7): the engine's commit sequence spelled `relate:<n>`
    /// (ADR-0310), monotonic per store, or `None` when the transaction
    /// committed nothing (it wrote nothing).
    fn commit_transaction(&self, py: Python<'_>) -> PyResult<Option<String>> {
        self.with_conn_off_gil(py, RelateConnection::commit)
    }

    /// Roll back the active transaction, discarding its changes.
    fn rollback_transaction(&self, py: Python<'_>) -> PyResult<()> {
        self.with_conn_off_gil(py, RelateConnection::rollback)
    }

    /// Flush pending changes to disk (no-op for in-memory and read-only
    /// databases; fails with the typed closed-store error when closed).
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        self.checkpoint(py)
    }

    /// Whether this database handle has been closed (its engine handles
    /// released). Reads only handle liveness and never touches the engine.
    #[getter]
    fn closed(&self) -> bool {
        self.engine.is_none()
    }

    /// Checkpoint pending changes (nothing is written when none are
    /// pending, ADR-0646) and close the database. On a foreign thread this
    /// refuses with the typed thread-affinity error; the deferred cleanup
    /// then happens in `Drop`, which checkpoints safely from any thread.
    /// Closing an already-closed database is a no-op.
    ///
    /// Takes `&mut self` (it replaces the handle pair, which needs the
    /// exclusive borrow) — so a foreign-thread call *concurrent* with an
    /// in-flight query is refused by pyo3's own borrow check rather than by
    /// [`Database::check_owner_thread`]; either way the refusal is a typed,
    /// catchable error, never a panic. The query and introspection paths all
    /// take `&self` precisely so the affinity check is the one that answers.
    fn close(&mut self, py: Python<'_>) -> PyResult<()> {
        self.check_owner_thread(py)?;
        if let Some(engine) = self.engine.take() {
            let checkpoint = Self::close_checkpoint_of(&engine, py);
            // Freeing the in-memory graph touches no Python state; keep the
            // GIL released for the teardown too (GH #1017) — on a failed
            // checkpoint as well, where the store closes either way.
            py.detach(move || drop(engine));
            checkpoint?;
        }
        Ok(())
    }

    /// Reset the database by reopening the same path in the live connection's
    /// current session namespace (ADR-0117 §4). A bundle-bytes open has no
    /// path to reopen — `reset()` on one raises `NotSupportedError` and the
    /// view stays usable (ADR-0835).
    ///
    /// The writer lease (ADR-0136) forces the old handles to be dropped before
    /// the reopen, so a failed reopen leaves the database closed (`engine =
    /// None`) and returns the open error; a successful one is atomic from the
    /// caller's view.
    fn reset(&mut self, py: Python<'_>) -> PyResult<()> {
        // The handle guards first (affinity, closed): a closed or
        // foreign-thread handle answers those refusals whatever its
        // source shape, keeping the binding's error taxonomy uniform.
        self.engine(py)?;
        // The one reopen request this handle carries: a path open's path
        // and open request, or the nothing an ephemeral bundle-bytes open
        // leaves behind — its source is released once the load completes
        // (ADR-0835) — so reset is a typed refusal before any teardown,
        // never a fresh empty store; the view stays usable after the
        // refusal.
        let Origin::Path { path, options } = self.origin.clone() else {
            return Err(binding_err_to_py(
                py,
                BindingErrorKind::NotSupported,
                "reset() is not available on a bundle-bytes open: the bytes are \
                 released once the store is loaded. Clone them into a store with \
                 Database.clone_from_bytes and open that path."
                    .to_string(),
            ));
        };
        // The live connection is the single source of truth for the session
        // namespace; read it (typed, no string round trip) before reopening.
        // The handle accessors carry the affinity and closed checks.
        let namespace = self.lock_conn(py)?.namespace();
        // Checkpoint while the handles are still live — a failed checkpoint
        // leaves the store usable, like every other engine error — then take
        // them once (the accessor above already refused a closed store) and
        // free them off the GIL, the same teardown shape as `close`. The old
        // handles must be gone before the reopen: a second writable open of
        // the same store is refused by the writer lease (ADR-0136). The
        // teardown and the reopen touch no Python state, and `detach` stays
        // on the calling thread (GH #1017).
        self.checkpoint(py)?;
        let old = self
            .engine
            .take()
            .expect("engine live: the handle accessor refused a closed store");
        py.detach(move || drop(old));
        // The construction-time open request rides the reopen: a reset
        // keeps the mode and the dialect (ADR-0719) the caller asked for.
        let engine = Self::open_handles_off_gil(
            py,
            move || RelateDatabase::open_with(&path, options),
            move |db| db.connect_typed(namespace),
        )?;
        self.engine = Some(engine);
        Ok(())
    }

    /// Get the number of nodes in the database.
    fn node_count(&self, py: Python<'_>) -> PyResult<usize> {
        self.scalar_count(py, "MATCH (n) RETURN count(n) AS count")
    }

    /// Get the number of relationships in the database.
    fn relationship_count(&self, py: Python<'_>) -> PyResult<usize> {
        self.scalar_count(py, "MATCH ()-[r]->() RETURN count(r) AS count")
    }

    /// Get all node labels.
    fn labels(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        self.string_column(
            py,
            "CALL db.labels() YIELD label RETURN label ORDER BY label",
        )
    }

    /// Get all relationship types.
    fn relationship_types(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        self.string_column(
            py,
            "CALL db.relationshipTypes() YIELD relationshipType RETURN relationshipType ORDER BY relationshipType",
        )
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        Ok(format!(
            "Database(nodes={}, relationships={})",
            self.node_count(py)?,
            self.relationship_count(py)?
        ))
    }
}

/// Relate native extension module (imported as `relate._native`). The
/// import registers the installed folder codec extensions as the process's
/// codec provider.
#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    relate_codec_host::register(|_| None);
    m.add_class::<Database>()?;
    m.add_class::<QueryResult>()?;
    m.add_class::<Node>()?;
    m.add_class::<Relationship>()?;
    m.add_class::<Path>()?;
    m.add_class::<Point>()?;
    m.add_class::<Temporal>()?;
    m.add_class::<Duration>()?;
    m.add_class::<Vector>()?;
    m.add("RelateNativeError", m.py().get_type::<RelateNativeError>())?;
    Ok(())
}

#[cfg(test)]
mod tests;
