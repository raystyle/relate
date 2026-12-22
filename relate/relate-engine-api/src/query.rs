//! The read-only query engine base. One call per statement. Row-at-a-time
//! execution stays inside the engine. The writable extension lives in
//! `writable.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{CancelToken, Result, Value};
use relate_planner::{LogicalPlan, PatternStats};

use crate::catalog_image::SchemaSnapshot;
use crate::tx_registry::{LiveQueryProgress, TransactionRegistry};

/// What every request names about the statement it runs: the plan the
/// facade has already planned and the inputs it ran with.
pub struct StatementContext<'a> {
    pub plan: &'a LogicalPlan,
    pub params: &'a BTreeMap<String, Value>,
    pub query_text: &'a str,
    pub principal: Option<&'a str>,
    pub cancel: Option<&'a CancelToken>,
    pub ontology_document: Option<&'a str>,
    pub tx_registry: Option<&'a dyn TransactionRegistry>,
    pub query_progress: Option<&'a Arc<LiveQueryProgress>>,
}

/// A read the facade has already planned and admitted.
pub struct ReadRequest<'a> {
    pub snapshot_ts: u64,
    pub schema: &'a SchemaSnapshot,
    pub statement: StatementContext<'a>,
}

/// The read-only base every query engine implements: plan costing and read
/// execution over a frozen snapshot. An engine that never writes through
/// Relate (its data arrives from outside) implements only this trait. It
/// needs no graph export or import, no transaction scratch, and no redo.
pub trait QueryEngine {
    /// Rows, counters, and effect. The concrete engine names the result
    /// type so the facade does not depend on a per-row trait.
    type Output;

    /// Planner cost input for one statement. Estimates that read `params`
    /// must not outlive this borrow.
    fn pattern_stats<'a>(
        &'a self,
        params: &'a BTreeMap<String, Value>,
    ) -> Box<dyn PatternStats + 'a>;

    fn execute_read(&self, request: ReadRequest<'_>) -> Result<Self::Output>;
}
