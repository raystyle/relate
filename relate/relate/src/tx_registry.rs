//! Store-wide live transaction and query registry (ADR-0948).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use relate_core::{CancelToken, Value};
use relate_engine_api::{
    LiveQueryProgress, LiveQuerySnapshot, LiveTransactionSnapshot, TerminateOutcome,
    TransactionRegistry, TransactionStatus,
};
use relate_executor::TxMetadata;

thread_local! {
    static CURRENT_TXN_ID: Cell<Option<u64>> = const { Cell::new(None) };
}

/// State of the currently executing query within a transaction.
struct ActiveQueryState {
    query_id: u64,
    query_text: String,
    parameters: BTreeMap<String, Value>,
    start_time_utc_nanos: i128,
    started_at: web_time::Instant,
    progress: Arc<LiveQueryProgress>,
    cancel: CancelToken,
}

impl ActiveQueryState {
    fn new(
        query_id: u64,
        query_text: String,
        parameters: BTreeMap<String, Value>,
        progress: Arc<LiveQueryProgress>,
        cancel: CancelToken,
    ) -> Self {
        Self {
            query_id,
            query_text,
            parameters,
            start_time_utc_nanos: relate_core::TransactionClock::begin().epoch_nanos(),
            started_at: web_time::Instant::now(),
            progress,
            cancel,
        }
    }

    fn snapshot(&self) -> LiveQuerySnapshot {
        LiveQuerySnapshot {
            query_id: format!("query-{}", self.query_id),
            query_text: self.query_text.clone(),
            parameters: self.parameters.clone(),
            start_time_utc_nanos: self.start_time_utc_nanos,
            elapsed_nanos: self.started_at.elapsed().as_nanos(),
            status: relate_engine_api::QueryStatus::Running,
            progress: self.progress.snapshot(),
        }
    }
}

/// Explicit state machine for a transaction's active query slot.
enum TxnQuerySlot {
    Idle,
    Running(ActiveQueryState),
}

/// Registration-kind specific state for a live transaction entry.
enum TxnRegistration {
    Explicit {
        metadata: TxMetadata,
        terminated: Arc<AtomicBool>,
    },
    Autocommit,
}

/// A registered open transaction in the store-wide registry.
struct LiveTransactionEntry {
    txn_id: u64,
    database: &'static str,
    username: Option<String>,
    protocol: &'static str,
    start_time_utc_nanos: i128,
    started_at: web_time::Instant,
    status: TransactionStatus,
    status_details: &'static str,
    registration: TxnRegistration,
    query: TxnQuerySlot,
}

impl LiveTransactionEntry {
    fn open(
        txn_id: u64,
        database: &'static str,
        username: Option<String>,
        start_time_utc_nanos: i128,
        started_at: web_time::Instant,
        registration: TxnRegistration,
        query: TxnQuerySlot,
    ) -> Self {
        Self {
            txn_id,
            database,
            username,
            protocol: "embedded",
            start_time_utc_nanos,
            started_at,
            status: TransactionStatus::Running,
            status_details: "",
            registration,
            query,
        }
    }

    fn snapshot(&self) -> LiveTransactionSnapshot {
        let current_query = match &self.query {
            TxnQuerySlot::Idle => None,
            TxnQuerySlot::Running(q) => Some(q.snapshot()),
        };
        let meta_data = match &self.registration {
            TxnRegistration::Explicit { metadata, .. } => metadata.to_btree_map(),
            TxnRegistration::Autocommit => BTreeMap::new(),
        };
        LiveTransactionSnapshot {
            transaction_id: relate_engine_api::format_transaction_id(self.database, self.txn_id),
            database: self.database.to_owned(),
            username: self.username.as_deref().unwrap_or("").to_owned(),
            connection_id: String::new(),
            client_address: None,
            protocol: self.protocol.to_owned(),
            start_time_utc_nanos: self.start_time_utc_nanos,
            elapsed_nanos: self.started_at.elapsed().as_nanos(),
            status: self.status,
            status_details: self.status_details.to_owned(),
            meta_data,
            outer_transaction_id: None,
            current_query,
        }
    }
}

/// In-memory store-wide live transaction and query registry.
pub(crate) struct LiveTransactionRegistry {
    entries: Mutex<BTreeMap<u64, LiveTransactionEntry>>,
    next_tx_id: AtomicU64,
    next_query_id: AtomicU64,
}

impl Default for LiveTransactionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveTransactionRegistry {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
            next_tx_id: AtomicU64::new(1),
            next_query_id: AtomicU64::new(1),
        }
    }

    fn lock_entries(&self) -> MutexGuard<'_, BTreeMap<u64, LiveTransactionEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn remove_entry(&self, txn_id: u64) {
        self.lock_entries().remove(&txn_id);
    }

    /// Register an explicit transaction started via `BEGIN`.
    pub(crate) fn register_explicit(
        self: &Arc<Self>,
        database: &'static str,
        principal: Option<&str>,
        start_time_utc_nanos: i128,
        metadata: TxMetadata,
    ) -> ExplicitTxnRegistration {
        let txn_id = self.next_tx_id.fetch_add(1, Ordering::Relaxed);
        let terminated = Arc::new(AtomicBool::new(false));
        let entry = LiveTransactionEntry::open(
            txn_id,
            database,
            principal.map(ToOwned::to_owned),
            start_time_utc_nanos,
            web_time::Instant::now(),
            TxnRegistration::Explicit {
                metadata,
                terminated: Arc::clone(&terminated),
            },
            TxnQuerySlot::Idle,
        );
        self.lock_entries().insert(txn_id, entry);
        ExplicitTxnRegistration {
            registry: Arc::clone(self),
            txn_id,
            terminated,
        }
    }

    /// Attach an executing query to an already-registered explicit transaction.
    pub(crate) fn enter_explicit_query(
        self: &Arc<Self>,
        txn_id: u64,
        cypher: &str,
        parameters: BTreeMap<String, Value>,
        cancel: CancelToken,
    ) -> ActiveQueryGuard {
        let query_id = self.next_query_id.fetch_add(1, Ordering::Relaxed);
        let progress = Arc::new(LiveQueryProgress::new());
        let state = ActiveQueryState::new(
            query_id,
            cypher.to_owned(),
            parameters,
            Arc::clone(&progress),
            cancel,
        );
        {
            let mut entries = self.lock_entries();
            let entry = entries
                .get_mut(&txn_id)
                .expect("explicit transaction must remain registered while active");
            entry.query = TxnQuerySlot::Running(state);
        }
        let prev_txn_id = CURRENT_TXN_ID.with(|cell| cell.replace(Some(txn_id)));
        ActiveQueryGuard {
            registry: Arc::clone(self),
            txn_id,
            progress,
            scope: ActiveQueryScope::Explicit { query_id },
            prev_txn_id,
        }
    }

    /// Register a statement-scoped autocommit transaction and its query.
    pub(crate) fn enter_autocommit_query(
        self: &Arc<Self>,
        database: &'static str,
        principal: Option<&str>,
        cypher: &str,
        parameters: BTreeMap<String, Value>,
        cancel: CancelToken,
    ) -> ActiveQueryGuard {
        let txn_id = self.next_tx_id.fetch_add(1, Ordering::Relaxed);
        let query_id = self.next_query_id.fetch_add(1, Ordering::Relaxed);
        let progress = Arc::new(LiveQueryProgress::new());
        let state = ActiveQueryState::new(
            query_id,
            cypher.to_owned(),
            parameters,
            Arc::clone(&progress),
            cancel,
        );
        let entry = LiveTransactionEntry::open(
            txn_id,
            database,
            principal.map(ToOwned::to_owned),
            state.start_time_utc_nanos,
            state.started_at,
            TxnRegistration::Autocommit,
            TxnQuerySlot::Running(state),
        );
        self.lock_entries().insert(txn_id, entry);
        let prev_txn_id = CURRENT_TXN_ID.with(|cell| cell.replace(Some(txn_id)));
        ActiveQueryGuard {
            registry: Arc::clone(self),
            txn_id,
            progress,
            scope: ActiveQueryScope::AutoCommit,
            prev_txn_id,
        }
    }
}

impl TransactionRegistry for LiveTransactionRegistry {
    fn list_transactions(&self) -> Vec<LiveTransactionSnapshot> {
        self.lock_entries()
            .values()
            .map(LiveTransactionEntry::snapshot)
            .collect()
    }

    fn terminate_transaction(&self, canonical_id: &str) -> TerminateOutcome {
        let canonical_target = relate_engine_api::canonical_transaction_id(canonical_id);
        let Some((db_lower, txn_id)) = relate_engine_api::parse_transaction_id(canonical_id) else {
            return TerminateOutcome::NotFound {
                transaction_id: canonical_target,
            };
        };

        let mut entries = self.lock_entries();
        let Some(entry) = entries
            .get_mut(&txn_id)
            .filter(|e| e.database.eq_ignore_ascii_case(&db_lower))
        else {
            return TerminateOutcome::NotFound {
                transaction_id: canonical_target,
            };
        };

        entry.status = TransactionStatus::Terminated;
        match &entry.registration {
            TxnRegistration::Explicit { terminated, .. } => {
                terminated.store(true, Ordering::Release);
            }
            TxnRegistration::Autocommit => {}
        }

        let is_self = CURRENT_TXN_ID.with(|cell| cell.get() == Some(entry.txn_id));
        if !is_self {
            if let TxnQuerySlot::Running(ref q) = entry.query {
                q.cancel.cancel();
            }
        }

        TerminateOutcome::Terminated {
            transaction_id: canonical_target,
            username: entry.username.as_deref().unwrap_or("").to_owned(),
        }
    }
}

/// RAII registration of an explicit transaction in the store-wide registry.
pub(crate) struct ExplicitTxnRegistration {
    registry: Arc<LiveTransactionRegistry>,
    txn_id: u64,
    terminated: Arc<AtomicBool>,
}

impl ExplicitTxnRegistration {
    pub(crate) fn registry_id(&self) -> u64 {
        self.txn_id
    }

    pub(crate) fn is_terminated(&self) -> bool {
        self.terminated.load(Ordering::Acquire)
    }
}

impl Drop for ExplicitTxnRegistration {
    fn drop(&mut self) {
        self.registry.remove_entry(self.txn_id);
    }
}

enum ActiveQueryScope {
    Explicit { query_id: u64 },
    AutoCommit,
}

/// RAII guard representing statement execution within a transaction.
pub(crate) struct ActiveQueryGuard {
    registry: Arc<LiveTransactionRegistry>,
    txn_id: u64,
    progress: Arc<LiveQueryProgress>,
    scope: ActiveQueryScope,
    prev_txn_id: Option<u64>,
}

impl ActiveQueryGuard {
    pub(crate) fn progress(&self) -> &Arc<LiveQueryProgress> {
        &self.progress
    }
}

impl Drop for ActiveQueryGuard {
    fn drop(&mut self) {
        CURRENT_TXN_ID.with(|cell| cell.set(self.prev_txn_id));
        match &self.scope {
            ActiveQueryScope::Explicit { query_id } => {
                let mut entries = self.registry.lock_entries();
                if let Some(entry) = entries.get_mut(&self.txn_id) {
                    if let TxnQuerySlot::Running(ref q) = entry.query {
                        if q.query_id == *query_id {
                            entry.query = TxnQuerySlot::Idle;
                        }
                    }
                }
            }
            ActiveQueryScope::AutoCommit => {
                self.registry.remove_entry(self.txn_id);
            }
        }
    }
}
