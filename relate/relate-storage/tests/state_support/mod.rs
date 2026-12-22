//! The canonical comparable form of a graph state, shared by the property
//! suites (through `proptest_support`) and the crash-model suite, which needs
//! this one pure function and not the strategy alphabet.

use relate_core::Value;
use relate_executor::Graph;
use serde_json::{json, Value as JsonValue};

/// Canonical fingerprint of the observable graph state — live nodes and
/// relationships (with their tagged property maps), the commit timestamp, and
/// the allocation counters — in the engine's own tagged value encoding
/// ([`Value::to_json_tagged`]).
///
/// This is the single state representation for both suites. The tagged value
/// encoding is the stronger of the two historical forms: it renders every
/// [`Value`] canonically (normalising `NaN`, ±Infinity, signed zero) so values
/// the WAL/checkpoint codecs legitimately normalise still compare by
/// representation, whereas a `Debug` string depends on the value types'
/// `Debug` impls.
///
/// Used by the WAL and recovery suites only; dead in the state-machine suite.
#[allow(dead_code)]
pub fn state_json(graph: &Graph) -> JsonValue {
    let nodes: Vec<JsonValue> = graph
        .all_node_ids()
        .into_iter()
        .map(|id| graph.node(id).expect("listed node is live"))
        .map(|n| {
            // A node's labels are a set: their listed order follows the order
            // the names were first interned, which differs between a live
            // store and a recovered one, so the fingerprint sorts them.
            let mut labels = n.labels().to_vec();
            labels.sort();
            json!({
                "id": n.id,
                "labels": labels,
                "props": Value::map((*n.properties()).clone()).to_json_tagged(),
            })
        })
        .collect();
    let rels: Vec<JsonValue> = graph
        .all_rel_ids()
        .into_iter()
        .map(|id| graph.rel(id).expect("listed relationship is live"))
        .map(|r| {
            json!({
                "id": r.id,
                "start": r.start,
                "end": r.end,
                "type": r.rel_type(),
                "props": Value::map((*r.properties()).clone()).to_json_tagged(),
            })
        })
        .collect();
    json!({
        "commit_ts": graph.commit_ts(),
        "next_node_id": graph.next_node_id(),
        "next_rel_id": graph.next_rel_id(),
        "nodes": nodes,
        "rels": rels,
    })
}
