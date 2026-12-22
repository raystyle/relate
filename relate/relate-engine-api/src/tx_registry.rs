//! Live transaction and query registry contracts.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use relate_core::Value;

macro_rules! define_query_progress {
    ($( $field:ident: $add:ident ),* $(,)?) => {
        /// Lock-free atomic counters for live query progress.
        pub struct LiveQueryProgress {
            $( $field: AtomicU64, )*
        }

        impl LiveQueryProgress {
            pub const fn new() -> Self {
                Self {
                    $( $field: AtomicU64::new(0), )*
                }
            }

            $(
                pub fn $add(&self, count: u64) {
                    self.$field.fetch_add(count, Ordering::Relaxed);
                }
            )*

            pub fn snapshot(&self) -> QueryProgressSnapshot {
                QueryProgressSnapshot {
                    $( $field: self.$field.load(Ordering::Relaxed), )*
                }
            }
        }

        impl Default for LiveQueryProgress {
            fn default() -> Self {
                Self::new()
            }
        }

        /// Frozen snapshot of query progress counters.
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct QueryProgressSnapshot {
            $( pub $field: u64, )*
        }
    };
}

define_query_progress! {
    nodes_created: add_nodes_created,
    nodes_deleted: add_nodes_deleted,
    relationships_created: add_relationships_created,
    relationships_deleted: add_relationships_deleted,
    properties_set: add_properties_set,
    labels_added: add_labels_added,
    labels_removed: add_labels_removed,
    file_lines_read: add_file_lines_read,
    transactions_started: add_transactions_started,
    transactions_committed: add_transactions_committed,
    transactions_rolled_back: add_transactions_rolled_back,
}

/// Format a canonical transaction ID string for `<database>-transaction-<id>`.
pub fn format_transaction_id(database: &str, txn_id: u64) -> String {
    format!("{}-transaction-{txn_id}", database.to_lowercase())
}

/// Canonicalize a transaction ID: lowercases database prefix before `"-transaction-"`,
/// keeping the rest as written.
pub fn canonical_transaction_id(id: &str) -> String {
    if let Some((db, rest)) = id.split_once("-transaction-") {
        format!("{}-transaction-{rest}", db.to_lowercase())
    } else {
        id.to_string()
    }
}

/// Parse `<database>-transaction-<id>` into `(database_lowercased, u64_id)`.
pub fn parse_transaction_id(id: &str) -> Option<(String, u64)> {
    let (db, rest) = id.split_once("-transaction-")?;
    let txn_id = rest.parse::<u64>().ok()?;
    Some((db.to_lowercase(), txn_id))
}

/// Status of an actively running query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryStatus {
    Running,
}

impl QueryStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
        }
    }
}

/// Status of a live transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionStatus {
    Running,
    Terminated,
}

impl TransactionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Terminated => "Terminated",
        }
    }
}

/// Snapshot of an actively running query within a transaction.
#[derive(Clone, Debug)]
pub struct LiveQuerySnapshot {
    pub query_id: String,
    pub query_text: String,
    pub parameters: BTreeMap<String, Value>,
    pub start_time_utc_nanos: i128,
    pub elapsed_nanos: u128,
    pub status: QueryStatus,
    pub progress: QueryProgressSnapshot,
}

/// Snapshot of an open transaction across the database.
#[derive(Clone, Debug)]
pub struct LiveTransactionSnapshot {
    pub transaction_id: String,
    pub database: String,
    pub username: String,
    pub connection_id: String,
    pub client_address: Option<String>,
    pub protocol: String,
    pub start_time_utc_nanos: i128,
    pub elapsed_nanos: u128,
    pub status: TransactionStatus,
    pub status_details: String,
    pub meta_data: BTreeMap<String, Value>,
    pub outer_transaction_id: Option<String>,
    pub current_query: Option<LiveQuerySnapshot>,
}

/// Outcome of attempting to terminate a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminateOutcome {
    Terminated {
        transaction_id: String,
        username: String,
    },
    NotFound {
        transaction_id: String,
    },
}

impl TerminateOutcome {
    pub const NOT_FOUND_MESSAGE: &'static str = "Transaction not found.";

    pub const fn message(&self) -> &'static str {
        match self {
            Self::Terminated { .. } => "Transaction terminated.",
            Self::NotFound { .. } => Self::NOT_FOUND_MESSAGE,
        }
    }

    pub fn transaction_id(&self) -> &str {
        match self {
            Self::Terminated { transaction_id, .. } | Self::NotFound { transaction_id } => {
                transaction_id
            }
        }
    }

    pub fn username(&self) -> Option<&str> {
        match self {
            Self::Terminated { username, .. } => Some(username),
            Self::NotFound { .. } => None,
        }
    }
}

/// Store-wide registry of active transactions and queries.
pub trait TransactionRegistry: Send + Sync {
    fn list_transactions(&self) -> Vec<LiveTransactionSnapshot>;
    fn terminate_transaction(&self, canonical_id: &str) -> TerminateOutcome;
}
