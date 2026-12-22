//! A read-only engine implements only the base [`QueryEngine`] trait: no
//! graph export or import, no transaction scratch, no redo.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_engine_api::{
    QueryEngine, ReadRequest, SchemaSnapshot, ShowSchema, StatementContext, TheaterData,
};
use relate_planner::{LogicalPlan, NoPatternStats, PatternStats};

/// Answers every read with the snapshot timestamp it was asked at.
struct FrozenSnapshotEngine;

impl QueryEngine for FrozenSnapshotEngine {
    type Output = u64;

    fn pattern_stats<'a>(
        &'a self,
        _params: &'a BTreeMap<String, Value>,
    ) -> Box<dyn PatternStats + 'a> {
        Box::new(NoPatternStats)
    }

    fn execute_read(&self, request: ReadRequest<'_>) -> Result<u64> {
        Ok(request.snapshot_ts)
    }
}

/// Facade-shaped caller: bound by the base trait alone.
fn read_at<E: QueryEngine>(engine: &E, snapshot_ts: u64) -> Result<E::Output> {
    let schema = SchemaSnapshot {
        indexes: Vec::new(),
        constraints: Vec::new(),
        show: ShowSchema::capture(BTreeMap::new(), &TheaterData::default()),
    };
    let plan = LogicalPlan {
        value_defs: Vec::new(),
        parts: Vec::new(),
        union_all: Vec::new(),
        next: None,
        authored_alias_calls: Vec::new(),
        use_target: None,
    };
    let params = BTreeMap::new();
    engine.execute_read(ReadRequest {
        snapshot_ts,
        schema: &schema,
        statement: StatementContext {
            plan: &plan,
            params: &params,
            query_text: "",
            principal: None,
            cancel: None,
            ontology_document: None,
            tx_registry: None,
            query_progress: None,
        },
    })
}

#[test]
fn a_read_only_engine_serves_reads_through_the_base_trait() {
    assert_eq!(read_at(&FrozenSnapshotEngine, 42).unwrap(), 42);
}

#[test]
fn a_read_only_engine_supplies_planner_statistics() {
    let params = BTreeMap::new();
    let stats = FrozenSnapshotEngine.pattern_stats(&params);
    let token = relate_names::unresolved(relate_names::SmallName::from_name("Person"));
    assert_eq!(stats.label_rows(&token), None);
}
