//! The native error construction: the one [`RelateNativeError`] type,
//! the engine-error and binding-level failure constructors, and the
//! binding-level kind vocabulary — everything that turns a typed
//! failure into a raised Python exception, in one place, with no
//! `Database` coupling.

use pyo3::create_exception;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use relate::{
    binding_error_metadata, embedded_message, error_info, Error as RelateError, ErrorInfo,
};

create_exception!(
    _native,
    RelateNativeError,
    PyRuntimeError,
    "A Relate engine error. Carries `.kind` and `.tck_class` string \
     attributes drawn from the typed engine error, which the `relate` \
     package maps onto the DB-API 2.0 exception tree, and the engine's \
     classification: `.neo4j_code`, `.gql_status`, `.stage` \
     (`compile`/`runtime`/`internal`) and `.retryable` — all `None` on a \
     binding-level failure, which the engine never classified."
);

/// Build a [`RelateNativeError`] from a typed Relate error, attaching the
/// `.kind` and `.tck_class` attributes so the Python package can map onto the
/// DB-API exception tree without parsing the message, and the engine's
/// [`ErrorInfo`] facts (ADR-0502 §2). The message is the in-process
/// embedder's policy text (ADR-0745) — the engine's own Display text
/// through the one `embedded_message` helper, the same message the C ABI
/// and wasm surface.
///
/// `relate::binding_error_metadata` is the single source of truth for
/// the binding vocabulary — it already resolves OpenCypher error names nested
/// inside an outer message (e.g. `ConstraintVerificationFailed` under a
/// semantic wrapper), so no message re-scanning happens here — and
/// `relate::error_info` is the single source of the Neo4j code,
/// GQLSTATUS, stage and retryable verdict: the binding holds no
/// kind-to-code table. Crate-visible so the result assembly raises the
/// same error shape a failed statement does (the plan-wire budget's
/// post-execution refusal, ADR-0628).
pub(super) fn relate_err_to_py(py: Python<'_>, e: &RelateError) -> PyErr {
    let (kind, tck_class) = binding_error_metadata(e);
    native_error(
        py,
        embedded_message(e),
        kind,
        Some(tck_class),
        Some(error_info(e)),
        e.position(),
    )
}

/// Set one attribute on a fresh [`RelateNativeError`] — the invariant
/// [`native_error`] documents.
fn set_error_attr<'py>(value: &Bound<'py, PyAny>, name: &str, attr: impl IntoPyObject<'py>) {
    value
        .setattr(name, attr)
        .expect("setting attributes on a fresh RelateNativeError");
}

/// The binding-level error kinds, spelled exactly once: each string must
/// byte-match a key of `relate.exceptions._KIND_TO_EXCEPTION`, which maps
/// it onto the DB-API tree. Closing the set at this boundary means a
/// misspelling fails to compile instead of silently misclassifying.
#[derive(Clone, Copy)]
pub(super) enum BindingErrorKind {
    /// A connection used from a thread other than the one that opened it.
    WrongThread,
    /// A connection used after `close()`.
    ConnectionClosed,
    /// A binding-level invariant violation (Arrow conversion, introspection).
    InternalError,
    /// A method that does not apply to this handle's shape (`reset` on a
    /// bundle-bytes open, whose source is released at load).
    NotSupported,
    /// A bad keyword value at the open boundary (ADR-0890's `create=`,
    /// which is not one of the three modes) — a caller misuse, never an
    /// engine condition.
    ProgrammingError,
}

impl BindingErrorKind {
    fn as_str(self) -> &'static str {
        match self {
            BindingErrorKind::WrongThread => "WrongThread",
            BindingErrorKind::ConnectionClosed => "ConnectionClosed",
            // The engine table's own spelling (ADR-0745): the binding's
            // internal kind and an engine-internal failure's kind are one
            // vocabulary, never two literals.
            BindingErrorKind::InternalError => relate::INTERNAL_ERROR_KIND,
            // The DB-API vocabulary's own name (NotSupportedError): the
            // engine table has no engine counterpart, so the binding
            // spells it once here and the Python package maps it by kind.
            BindingErrorKind::NotSupported => "NotSupported",
            // Same spelling discipline for the misuse class: the DB-API
            // vocabulary's own name, mapped by kind in the package.
            BindingErrorKind::ProgrammingError => "ProgrammingError",
        }
    }
}

/// Build a [`RelateNativeError`] for a binding-level failure — one raised
/// by the binding itself, not carried out of the engine. `tck_class` is
/// absent (`None` on the attribute, the same absence encoding the
/// [`ErrorInfo`] facts use): a binding-level failure has no openCypher
/// error class, so the Python package maps it by `kind` alone through
/// the same `exception_for(kind, tck_class)` path. The engine never
/// classified it, so its [`ErrorInfo`] facts are absent (`None` in
/// Python), never fabricated.
pub(super) fn binding_err_to_py(py: Python<'_>, kind: BindingErrorKind, message: String) -> PyErr {
    native_error(py, message, kind.as_str(), None, None, None)
}

/// The one native-error constructor: build a [`RelateNativeError`] and
/// attach the `.kind` / `.tck_class` metadata the Python package's
/// `exception_for(kind, tck_class)` mapping reads, plus the four
/// [`ErrorInfo`] facts (`.neo4j_code`, `.gql_status`, `.stage`,
/// `.retryable`; each `None` when `info` is — the one absence encoding,
/// `tck_class` included). Engine failures ([`relate_err_to_py`]) and
/// binding-level failures ([`binding_err_to_py`]) both pass through
/// here, so the attribute set has exactly one home.
///
/// Setting attributes on a fresh instance of our own exception type cannot
/// fail (a heap type with a `__dict__`, plain `str`/`bool`/`None` values) —
/// a failure would mean the error contract itself is broken, so it is an
/// invariant, never a silently dropped classification.
fn native_error(
    py: Python<'_>,
    message: String,
    kind: &str,
    tck_class: Option<&str>,
    info: Option<ErrorInfo>,
    position: Option<&relate::Position>,
) -> PyErr {
    let err = RelateNativeError::new_err(message);
    let value = err.value(py).as_any();
    set_error_attr(value, "kind", kind);
    set_error_attr(value, "tck_class", tck_class);
    set_error_attr(value, "neo4j_code", info.map(|i| i.neo4j_code));
    set_error_attr(value, "gql_status", info.map(|i| i.gql_status));
    set_error_attr(value, "stage", info.map(|i| i.stage.as_str()));
    set_error_attr(value, "retryable", info.map(|i| i.retryable));
    // ADR-0824: where a located error points, `None` otherwise.
    set_error_attr(value, "line", position.map(|p| p.line));
    set_error_attr(value, "column", position.map(|p| p.column));
    set_error_attr(value, "offset", position.map(|p| p.offset));
    err
}
