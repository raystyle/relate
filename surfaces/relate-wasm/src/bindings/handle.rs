//! Handle lifecycle for [`super::RelateDb`]: the live/closed state machine,
//! store openers, and reset transitions.

use std::sync::Arc;

use relate::{CloneOptions, Connection, Database, OpenOptions, PreviewWarning};
use relate_storage::Vfs;
use wasm_bindgen::prelude::*;

use super::to_js_err;
use crate::opfs::OpfsVfs;

pub(super) const READ_ONLY_REFUSAL: &str = "database is read-only";
pub(super) const FAILED_RESET_REFUSAL: &str = "database is closed after a failed reset";

/// Live `(Connection, Database)` pair.
///
/// Field order is load-bearing: `conn` drops before `db` so any open
/// transaction rolls back before the database shuts down.
struct Session {
    conn: Connection,
    db: Database,
}

/// Per-connection statement limits carried across `reset()` (ADR-0815,
/// ADR-0870). Add any new per-connection knob here so resets preserve it.
struct StatementPolicy {
    statement_timeout: Option<std::time::Duration>,
    cancel_signal: Option<relate::CancelSignal>,
}

impl Session {
    fn policy(&self) -> StatementPolicy {
        StatementPolicy {
            statement_timeout: self.conn.statement_timeout(),
            cancel_signal: self.conn.cancel_signal().cloned(),
        }
    }

    fn apply_policy(&mut self, policy: StatementPolicy) {
        self.conn.set_statement_timeout(policy.statement_timeout);
        self.conn.set_cancel_signal(policy.cancel_signal);
    }
}

pub(super) enum OpenBacking<'a> {
    Memory,
    Opfs(Arc<OpfsVfs>),
    Bundle(&'a [u8]),
    /// The clone's post-prepare tail (ADR-0836): bytes materialize into the
    /// prepared pool with failed-exit cleanup owned by the engine. Plain Rust
    /// so unit tests can drive it on a fake-slot pool without JS `prepareOpfs`.
    CloneBundle {
        bytes: &'a [u8],
        vfs: Arc<OpfsVfs>,
    },
}

impl OpenBacking<'_> {
    pub(super) fn open(self, options: OpenOptions) -> Result<LiveHandle, JsError> {
        let read_only = options.mode.is_read_only();
        let workspace_limit = options.concurrent_logical_workspace_limit;
        match self {
            Self::Memory => {
                let session = open_memory(options.clone())?;
                let source = Source::for_mode(read_only, || Resettable::Memory(options));
                Ok(LiveHandle {
                    session,
                    source,
                    workspace_limit,
                })
            }
            Self::Opfs(vfs) => {
                let session = open_opfs(&vfs, options.clone())?;
                let source = Source::for_mode(read_only, || Resettable::Opfs { vfs, options });
                Ok(LiveHandle {
                    session,
                    source,
                    workspace_limit,
                })
            }
            Self::Bundle(bytes) => {
                let session = session_from(Database::open_bundle_bytes(bytes, options))?;
                Ok(LiveHandle {
                    session,
                    source: Source::Fixed,
                    workspace_limit,
                })
            }
            Self::CloneBundle { bytes, vfs } => {
                let (conn, db) = Database::clone_from_bytes_into_vfs(
                    bytes,
                    Arc::clone(&vfs) as Arc<dyn Vfs>,
                    options.clone(),
                    CloneOptions::default(),
                )
                .map_err(to_js_err)?;
                let source = Source::for_mode(read_only, || Resettable::Opfs { vfs, options });
                Ok(LiveHandle {
                    session: Session { conn, db },
                    source,
                    workspace_limit,
                })
            }
        }
    }
}

/// Writable backing that supports `reset()`.
pub(super) enum Resettable {
    Memory(OpenOptions),
    Opfs {
        vfs: Arc<OpfsVfs>,
        options: OpenOptions,
    },
}

impl Resettable {
    /// Attempt to reopen the backing for `reset()`. Returns `Some(live)` when
    /// a live handle survives (either freshly opened, or the intact `:memory:`
    /// store after a failed reopen), and `None` once an OPFS reset has dropped
    /// the live session before wiping or reopening.
    fn reopen(self, session: Session) -> (Option<Box<LiveHandle>>, Result<(), JsError>) {
        match self {
            Self::Memory(options) => reopen_memory(session, options),
            Self::Opfs { vfs, options } => reopen_opfs(session, vfs, options),
        }
    }
}

/// Reset capability of a live handle.
///
/// `LiveHandle` is already heap-allocated inside `HandleState::Live`, so
/// keeping `Resettable` inline avoids a second indirection.
#[allow(clippy::large_enum_variant)]
pub(super) enum Source {
    Resettable(Resettable),
    Fixed,
}

impl Source {
    fn for_mode(read_only: bool, backing: impl FnOnce() -> Resettable) -> Self {
        if read_only {
            Self::Fixed
        } else {
            Self::Resettable(backing())
        }
    }
}

/// Live handle payload.
///
/// Field order is load-bearing: `session` (`conn`, then `db`) drops before
/// `source` so an OPFS `vfs` outlives any database checkpoint and sync access
/// handles close last.
pub(super) struct LiveHandle {
    session: Session,
    source: Source,
    pub(super) workspace_limit: Option<u64>,
}

impl LiveHandle {
    pub(super) fn preview_warnings(&self) -> &[PreviewWarning] {
        self.session.db.preview_warnings()
    }
}

/// Explicit handle lifecycle state.
pub(super) enum HandleState {
    Live(Box<LiveHandle>),
    FailedReset,
}

impl HandleState {
    pub(super) fn live(live: LiveHandle) -> Self {
        Self::Live(Box::new(live))
    }

    pub(super) fn conn_mut(&mut self) -> Result<&mut Connection, JsError> {
        match self {
            Self::Live(live) => Ok(&mut live.session.conn),
            Self::FailedReset => Err(failed_reset_refusal()),
        }
    }

    pub(super) fn workspace_limit(&self) -> Option<u64> {
        match self {
            Self::Live(live) => live.workspace_limit,
            Self::FailedReset => None,
        }
    }

    #[cfg(test)]
    pub(super) fn source(&self) -> Option<&Source> {
        match self {
            Self::Live(live) => Some(&live.source),
            Self::FailedReset => None,
        }
    }

    pub(super) fn reset(&mut self) -> Result<(), JsError> {
        let (session, resettable) = match std::mem::replace(self, Self::FailedReset) {
            Self::FailedReset => return Err(failed_reset_refusal()),
            Self::Live(live) => match live.source {
                Source::Fixed => {
                    *self = Self::Live(live);
                    return Err(read_only_refusal());
                }
                Source::Resettable(resettable) => (live.session, resettable),
            },
        };
        let (next, outcome) = resettable.reopen(session);
        if let Some(live) = next {
            *self = Self::Live(live);
        }
        outcome
    }

    /// The export verdict (ADR-0935): export reads and never writes, so
    /// every live handle serves its database — an in-memory store, a live
    /// OPFS store, and the ephemeral read-only bundle view alike. A parked
    /// (failed-reset) handle hands back no bytes: the database it can see
    /// is the throwaway read-only sink, never a store the caller opened,
    /// so it refuses with the shared read-only refusal rather than
    /// exporting an empty image that looks like the caller's store.
    pub(super) fn export_database(&self) -> Result<&Database, JsError> {
        match self {
            Self::Live(live) => Ok(&live.session.db),
            Self::FailedReset => Err(read_only_refusal()),
        }
    }
}

fn session_from(opened: relate::Result<Database>) -> Result<Session, JsError> {
    let db = opened.map_err(to_js_err)?;
    let conn = db.connect().map_err(to_js_err)?;
    Ok(Session { conn, db })
}

fn open_memory(options: OpenOptions) -> Result<Session, JsError> {
    session_from(Database::open_with(":memory:", options))
}

fn open_opfs(vfs: &Arc<OpfsVfs>, options: OpenOptions) -> Result<Session, JsError> {
    session_from(Database::open_vfs(Arc::clone(vfs) as Arc<dyn Vfs>, options))
}

fn reopen_memory(
    session: Session,
    options: OpenOptions,
) -> (Option<Box<LiveHandle>>, Result<(), JsError>) {
    let workspace_limit = options.concurrent_logical_workspace_limit;
    let request = options.reopen_request();
    let source = Source::Resettable(Resettable::Memory(options));
    let (session, outcome) = match open_memory(request) {
        Ok(mut fresh) => {
            fresh.apply_policy(session.policy());
            drop(session);
            (fresh, Ok(()))
        }
        Err(err) => (session, Err(err)),
    };
    (
        Some(Box::new(LiveHandle {
            session,
            source,
            workspace_limit,
        })),
        outcome,
    )
}

fn reopen_opfs(
    session: Session,
    vfs: Arc<OpfsVfs>,
    options: OpenOptions,
) -> (Option<Box<LiveHandle>>, Result<(), JsError>) {
    let workspace_limit = options.concurrent_logical_workspace_limit;
    let policy = session.policy();
    drop(session);
    if let Err(err) = vfs.wipe().map_err(to_js_err) {
        return (None, Err(err));
    }
    match open_opfs(&vfs, options.reopen_request()) {
        Ok(mut fresh) => {
            fresh.apply_policy(policy);
            (
                Some(Box::new(LiveHandle {
                    session: fresh,
                    source: Source::Resettable(Resettable::Opfs { vfs, options }),
                    workspace_limit,
                })),
                Ok(()),
            )
        }
        Err(err) => (None, Err(err)),
    }
}

fn read_only_refusal() -> JsError {
    JsError::new(READ_ONLY_REFUSAL)
}

fn failed_reset_refusal() -> JsError {
    JsError::new(FAILED_RESET_REFUSAL)
}
