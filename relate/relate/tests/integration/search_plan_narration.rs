//! The `SEARCH`-driven plan start (#1136: EXPLAIN reports `AllNodesScan`
//! for a SEARCH whose plan starts from the index). A `SEARCH` bound to a
//! lone node supplies the node from its index, so the clause never reads
//! the node store: the label-less scan's `AllNodesScan` plan warning is a
//! false positive, labeled or not, vector or fulltext, literal or
//! parameter, with or without a `WHERE`. A genuine label-less scan keeps
//! the warning.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node_where, metrics, plan, served};
use common::rows::{has_notification, run, run_with_params};
use relate::Value;
use relate_model::wire::NotificationKind;

/// The store the search suites plan against: a fulltext and a vector index
/// on `:Person`, one matching person, and enough unindexed `:Other` nodes
/// that a node-store scan would show in the PROFILE read count.
fn search_store() -> relate::Connection {
    let mut conn = connection();
    seed_search_store(&mut conn);
    conn
}

/// The seeding `search_store` runs, for a connection a test opens itself
/// (a preview-gated one).
fn seed_search_store(conn: &mut relate::Connection) {
    run(
        conn,
        "CREATE FULLTEXT INDEX names FOR (n:Person) ON EACH [n.name]",
    );
    run(conn, "CREATE VECTOR INDEX embeds FOR (p:Person) ON p.embed");
    run(conn, "CALL db.awaitIndexes()");
    run(conn, "UNWIND range(1, 500) AS i CREATE (:Other {i: i})");
    run(
        conn,
        "CREATE (:Person {name: 'Delta Norte', embed: [1.0, 0.0]})",
    );
}

/// Whether any plan node carries the `AllNodesScan` warning.
fn warns_all_nodes_scan(node: &relate::PlanNode) -> bool {
    find_node_where(node, |node| {
        node.warnings
            .iter()
            .any(|warning| matches!(warning, relate::PlanWarning::AllNodesScan))
    })
    .is_some()
}

/// The MATCH clause's operator — the node whose metrics name the traversal
/// rung (the walker the SEARCH MATCH always reports, LABS-1117).
fn match_operator(tree: &relate::PlanNode) -> &relate::PlanNode {
    served(tree).expect("the MATCH operator ran")
}

/// A SEARCH-driven statement plans and profiles without the `AllNodesScan`
/// warning: the index seeds the start, so the label-less node shape never
/// scans the node store. The labeled form agrees (it never warned), and
/// PROFILE's one store read proves both start from the index rather than
/// the 501-node store. `params` binds a `$param` spelling; the empty map is
/// the literal form, so every spelling gets the same assertion set.
fn assert_search_drives_the_start(
    conn: &mut relate::Connection,
    query: &str,
    params: BTreeMap<String, Value>,
) {
    let explained = run_with_params(conn, &format!("EXPLAIN {query}"), params.clone());
    let tree = plan(&explained);
    assert!(
        !warns_all_nodes_scan(tree),
        "{query}: a SEARCH-driven start carries no AllNodesScan warning: {tree:?}",
    );
    assert!(
        !has_notification(&explained, NotificationKind::AllNodesScan),
        "{query}: no AllNodesScan notification: {:?}",
        explained.notifications(),
    );

    let profiled = run_with_params(conn, &format!("PROFILE {query}"), params);
    let operator = match_operator(plan(&profiled));
    assert_eq!(
        metrics(operator).expect("stamped metrics").db_hits,
        1,
        "{query}: the search index answers the clause in one store read, not a \
         501-node scan: {operator:?}",
    );
    assert!(
        !warns_all_nodes_scan(plan(&profiled)),
        "{query}: PROFILE carries no AllNodesScan warning: {:?}",
        plan(&profiled),
    );
}

#[test]
fn a_fulltext_search_drives_the_start_and_carries_no_scan_warning() {
    let mut conn = search_store();
    // Base shape: a label-less node the SEARCH binds.
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n) SEARCH n IN (FULLTEXT INDEX names FOR 'delta' LIMIT 5) RETURN n.name",
        BTreeMap::new(),
    );
    // Syntactic perturbation: the label the index is declared on.
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n:Person) SEARCH n IN (FULLTEXT INDEX names FOR 'delta' LIMIT 5) RETURN n.name",
        BTreeMap::new(),
    );
    // With an outer WHERE (the entity-side post-filter).
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n) SEARCH n IN (FULLTEXT INDEX names FOR 'delta' LIMIT 5) \
         WHERE n.name <> 'other' RETURN n.name",
        BTreeMap::new(),
    );
    // A parameterized query string has the same plan.
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n) SEARCH n IN (FULLTEXT INDEX names FOR $q LIMIT 5) RETURN n.name",
        BTreeMap::from([("q".to_string(), Value::String("delta".into()))]),
    );
}

#[test]
fn a_vector_search_drives_the_start_and_carries_no_scan_warning() {
    let mut conn = search_store();
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n) SEARCH n IN (VECTOR INDEX embeds FOR [1.0, 0.0] LIMIT 5) RETURN n.name",
        BTreeMap::new(),
    );
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n:Person) SEARCH n IN (VECTOR INDEX embeds FOR [1.0, 0.0] LIMIT 5) RETURN n.name",
        BTreeMap::new(),
    );
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n) SEARCH n IN (VECTOR INDEX embeds FOR [1.0, 0.0] LIMIT 5) \
         WHERE n.name <> 'other' RETURN n.name",
        BTreeMap::new(),
    );
    // The query vector as a parameter, the spelling hosts use.
    assert_search_drives_the_start(
        &mut conn,
        "MATCH (n) SEARCH n IN (VECTOR INDEX embeds FOR $v LIMIT 5) RETURN n.name",
        BTreeMap::from([(
            "v".to_string(),
            Value::List(vec![Value::Float(1.0), Value::Float(0.0)].into()),
        )]),
    );
}

#[test]
fn an_optional_search_drives_the_start_and_carries_no_scan_warning() {
    let mut conn = search_store();
    assert_search_drives_the_start(
        &mut conn,
        "OPTIONAL MATCH (n) SEARCH n IN (FULLTEXT INDEX names FOR 'delta' LIMIT 5) RETURN n.name",
        BTreeMap::new(),
    );
}

/// The negative half: a genuine label-less scan still warns, with and
/// without a `WHERE`, while the store carries a property index. Suppression
/// is the SEARCH's, never the label-less shape's.
#[test]
fn a_genuine_label_less_scan_still_warns_all_nodes_scan() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE INDEX person_name FOR (n:Person) ON (n.name)",
    );
    for query in [
        "MATCH (n) RETURN n",
        "MATCH (n) WHERE n.name = 'ada' RETURN n",
    ] {
        let explained = run(&mut conn, &format!("EXPLAIN {query}"));
        assert!(
            warns_all_nodes_scan(plan(&explained)),
            "{query}: the label-less scan keeps its AllNodesScan warning: {:?}",
            plan(&explained),
        );
        assert!(
            has_notification(&explained, NotificationKind::AllNodesScan),
            "{query}: and its notification: {:?}",
            explained.notifications(),
        );
    }
}

/// The details line of the MATCH operator (EXPLAIN) and the same line under
/// PROFILE: the fused scan keeps its operator name, and the details name the
/// index the candidates come from, so a reader never takes the clause for a
/// label scan (#1743).
fn assert_search_details(conn: &mut relate::Connection, query: &str, expected: &str) {
    for verb in ["EXPLAIN", "PROFILE"] {
        let result = run(conn, &format!("{verb} {query}"));
        let operator = find_node_where(plan(&result), |node| node.details.contains(", SEARCH"))
            .expect("the SEARCH operator is in the plan");
        assert!(
            operator.details.contains(expected),
            "{verb} {query}: details should contain {expected:?}: {:?}",
            operator.details,
        );
    }
}

#[test]
fn a_search_names_its_index_in_the_details() {
    let mut conn = search_store();
    // Vector and fulltext, labeled and label-less, the same narration.
    assert_search_details(
        &mut conn,
        "MATCH (n:Person) SEARCH n IN (VECTOR INDEX embeds FOR [1.0, 0.0] LIMIT 5) RETURN n.name",
        "(n:Person), SEARCH VECTOR INDEX embeds, strategy: Walker",
    );
    assert_search_details(
        &mut conn,
        "MATCH (n) SEARCH n IN (VECTOR INDEX embeds FOR [1.0, 0.0] LIMIT 5) RETURN n.name",
        ", SEARCH VECTOR INDEX embeds",
    );
    assert_search_details(
        &mut conn,
        "MATCH (n:Person) SEARCH n IN (FULLTEXT INDEX names FOR 'delta' LIMIT 5) RETURN n.name",
        "(n:Person), SEARCH FULLTEXT INDEX names, strategy: Walker",
    );
    // With an outer WHERE the index still leads the narration.
    assert_search_details(
        &mut conn,
        "MATCH (n:Person) SEARCH n IN (VECTOR INDEX embeds FOR [1.0, 0.0] LIMIT 5) \
         WHERE n.name <> 'x' RETURN n.name",
        ", SEARCH VECTOR INDEX embeds, WHERE filter",
    );
}

#[test]
fn a_combine_search_names_every_source_in_the_details() {
    let mut conn = common::fixtures::gated_connection(&[relate::PreviewFeature::HybridSearch]);
    seed_search_store(&mut conn);
    assert_search_details(
        &mut conn,
        "MATCH (n:Person) SEARCH n IN (COMBINE (\
         VECTOR INDEX embeds FOR [1.0, 0.0] LIMIT 5 WEIGHT 0.7, \
         FULLTEXT INDEX names FOR 'delta' LIMIT 5 WEIGHT 0.3) USING WRRF LIMIT 5) \
         RETURN n.name",
        ", SEARCH COMBINE (VECTOR INDEX embeds, FULLTEXT INDEX names)",
    );
}
