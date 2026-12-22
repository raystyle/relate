//! The store-opening concern of the `Database` class: the reopen source
//! a handle carries ([`Origin`]), the one source-shape value an open
//! hands in ([`OpenSource`]), the create-mode keyword's table and parse
//! ([`create_mode_from_py`]), the bundle grammars' argument rule
//! ([`bundle_bytes_from_py`]), and the one off-GIL construction path
//! both public constructors share — extracted beside `errors.rs` so the
//! root module stays the pyclass surface.

use pyo3::prelude::*;
use relate::{
    Connection as RelateConnection, CreateMode, Database as RelateDatabase, Error as RelateError,
    OpenOptions,
};

use crate::errors::{binding_err_to_py, BindingErrorKind};
use crate::{Database, EngineHandles};

/// The reopen source a [`Database`] carries, with everything `reset()`
/// needs to repeat the open it was constructed with: the path form holds
/// the path and its open request; the bytes form (ADR-0835) holds
/// nothing — the ephemeral open releases its source once the load
/// completes, so the one typed refusal in `reset` is the whole answer.
/// The `Path` variant dwarfs `BundleBytes` (an [`OpenOptions`] beside
/// the path) — the handle is a heap-allocated pyclass and the one clone
/// per `reset` is trivial, so the size trade is taken deliberately
/// (clippy's `large_enum_variant`).
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub(super) enum Origin {
    Path { path: String, options: OpenOptions },
    BundleBytes,
}

/// The one source-shape value an open hands in: which engine open to
/// run. The whole request — mode, create intent, preview — arrives
/// beside it as one resolved [`OpenOptions`] record built at the Python
/// boundary, so the open action and the reopen request derive from one
/// value and cannot disagree (ADR-0835's two grammars, one spelling
/// each).
pub(super) enum OpenSource {
    Path(String),
    BundleBytes(Vec<u8>),
}

/// ADR-0890's create-mode keyword spellings — the one table the lookup
/// and the refusal message are both derived from, so a new mode or a
/// rename is one edit.
const CREATE_MODES: [(&str, CreateMode); 3] = [
    ("if_missing", CreateMode::IfMissing),
    ("must_exist", CreateMode::MustExist),
    ("must_not_exist", CreateMode::MustNotExist),
];

/// The create-mode keyword, parsed once at this boundary — the string
/// spelling the other keyword values use, so a bad value is a
/// `ProgrammingError` naming the accepted ones, never an engine error.
pub(super) fn create_mode_from_py(py: Python<'_>, create: &str) -> PyResult<CreateMode> {
    if let Some((_, mode)) = CREATE_MODES.iter().find(|(name, _)| *name == create) {
        return Ok(*mode);
    }
    let accepted = CREATE_MODES
        .iter()
        .map(|(name, _)| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(binding_err_to_py(
        py,
        BindingErrorKind::ProgrammingError,
        format!("create must be one of {accepted}, not {create:?}"),
    ))
}

impl OpenSource {
    /// The reopen request the opened handle carries.
    fn origin(&self, options: OpenOptions) -> Origin {
        match self {
            OpenSource::Path(path) => Origin::Path {
                path: path.clone(),
                options,
            },
            OpenSource::BundleBytes(_) => Origin::BundleBytes,
        }
    }

    /// The engine open itself — the bytes form's read-only mode comes
    /// from the engine primitive (ADR-0835), whatever the request says.
    fn open(self, options: OpenOptions) -> Result<RelateDatabase, RelateError> {
        match self {
            OpenSource::Path(path) => RelateDatabase::open_with(&path, options),
            OpenSource::BundleBytes(bytes) => RelateDatabase::open_bundle_bytes(&bytes, options),
        }
    }
}

/// The bundle grammars' one argument rule (ADR-0835): the shared
/// bytes-like extraction — `bytes` or `bytearray`, the two forms a
/// fetched `.rl` bundle body arrives in — taken owned, because the open
/// hand-off carries the buffer off the GIL where no Python object may
/// be borrowed; anything else is refused with a `TypeError` naming what
/// a bundle's bytes are and never reaches the engine.
pub(super) fn bundle_bytes_from_py(data: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    crate::convert::py_bytes_like(data)
        .map(std::borrow::Cow::into_owned)
        .ok_or_else(|| {
            pyo3::exceptions::PyTypeError::new_err(
                "bundle data must be bytes or bytearray: the exact contents of a .rl bundle file",
            )
        })
}

impl Database {
    /// The off-GIL store open behind `open_constructed` and `reset` — the
    /// sibling of `run_engine_off_gil` and `checkpoint_of`: one spelling
    /// of the detach + open + connect + pair-assembly hand-off, with the
    /// caller's own open action (a path open or a bundle-bytes open) —
    /// the one place the handle pair is ever built, never one handle
    /// without the other. The open loads the whole store, so it must not
    /// hold the GIL (GH #1017); the handles carry no Python state, and
    /// `detach` runs on the calling thread, so the owner-thread record
    /// the callers keep is this same thread's id.
    pub(super) fn open_handles_off_gil(
        py: Python<'_>,
        open: impl FnOnce() -> Result<RelateDatabase, RelateError> + Send,
        connect: impl FnOnce(&RelateDatabase) -> Result<RelateConnection, RelateError> + Send,
    ) -> PyResult<EngineHandles> {
        super::off_gil(py, move || {
            let db = open()?;
            let conn = connect(&db)?;
            Ok::<_, RelateError>(EngineHandles {
                db,
                cancel: conn.cancel_handle(),
                conn: std::sync::Mutex::new(conn),
            })
        })
    }

    /// Test seam: assemble the handle around an engine pair a test opened
    /// itself (a VFS fixture), with the same owner-thread record the open
    /// path keeps, so the handle has the one construction body.
    #[cfg(test)]
    pub(super) fn from_engine_handles(engine: EngineHandles, origin: Origin) -> Self {
        Self::assemble(engine, origin)
    }

    /// The one open-construction path both public constructors share —
    /// `new` (a path open) and `open_bytes` (the bundle-bytes open,
    /// ADR-0835): parses `preview=`, applies it to [`OpenOptions`], runs
    /// the open off the GIL, emits preview warnings to `stderr`, and
    /// assembles the handle. The create intent is construction-only:
    /// the reopen request `reset()` carries drops it, so a
    /// `must_not_exist` handle reopens the store it created instead of
    /// refusing it.
    pub(super) fn open_constructed(
        py: Python<'_>,
        mut options: OpenOptions,
        preview: Option<String>,
        namespace: &str,
        source: OpenSource,
    ) -> PyResult<Self> {
        let parsed_preview = relate::PreviewFeatures::parse_optional("preview", preview.as_deref());
        options.preview = parsed_preview.features();
        let open_options = options.clone();
        let origin = source.origin(options.reopen_request());
        let engine = Self::open_handles_off_gil(
            py,
            move || source.open(open_options),
            |db: &RelateDatabase| db.connect_namespace(namespace),
        )?;
        for warning in parsed_preview
            .warnings()
            .iter()
            .chain(engine.db.preview_warnings())
        {
            eprintln!("{warning}");
        }
        Ok(Self::assemble(engine, origin))
    }

    fn assemble(engine: EngineHandles, origin: Origin) -> Self {
        Database {
            engine: Some(engine),
            origin,
            owner: std::thread::current().id(),
        }
    }
}
