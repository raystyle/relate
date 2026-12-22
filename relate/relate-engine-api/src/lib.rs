//! Contracts a query engine and a write engine share.
//!
//! The in-memory query engine and the local write engine are the only
//! implementations. A query engine is a read-only base ([`QueryEngine`])
//! plus an optional writable extension ([`WritableQueryEngine`]). A later
//! engine implements these traits in its own crate.
//! Nothing here names a concrete graph or a concrete log.

#![forbid(unsafe_code)]

pub mod graph_type;
pub mod redo;
mod tx_registry;

mod catalog_image;
mod commit;
mod engines;
mod export;
mod promoted;
mod property_counts;
mod query;
mod writable;
mod write;

pub use catalog_image::{
    map_put_database, CheckpointTheater, DatabaseEntry, SchemaSnapshot, ShowSchema, TheaterData,
};
pub use commit::CommitRecord;
pub use engines::{
    EngineIds, QueryEngineId, WriteEngineId, LOCAL_WRITE_ENGINE, MEMORY_QUERY_ENGINE,
};
pub use export::{CheckpointDirty, CheckpointDirtyMarks, GraphExport, GraphImport, SnapshotGraph};
pub use graph_type::{canonical_default_clause, DefaultValue, GraphTypeSpec};
pub use promoted::{counts_toward_stats, FlatShape, KeyShape};
pub use property_counts::{GlobalCounts, KeyCounts, ValueShape};
pub use query::{QueryEngine, ReadRequest, StatementContext};
pub use redo::{
    legacy_property_encoding, props_from_json, props_json, split_legacy_property_encoding,
    CatalogName, IndexDetailSpec, IndexKindSpec, OntologyOp, PullKind, RedoOp, WriteTarget,
    MAX_ONTOLOGY_SPEC_BYTES,
};
pub use tx_registry::{
    canonical_transaction_id, format_transaction_id, parse_transaction_id, LiveQueryProgress,
    LiveQuerySnapshot, LiveTransactionSnapshot, QueryProgressSnapshot, QueryStatus,
    TerminateOutcome, TransactionRegistry, TransactionStatus,
};
pub use writable::{WritableQueryEngine, WriteRequest};
pub use write::{CommitGroup, CommittedSlot, FollowBatch, WriteEngine};
