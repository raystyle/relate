//! A POINT-index start in the plan tree (ADR-0838): a `point.distance` /
//! `point.withinBBox` window the label's POINT index serves narrates as a
//! `NodeIndexSeekByRange` naming the index, priced at the window's own
//! candidate count — so the eager-aggregation and estimation-miss notices,
//! which read the estimate, no longer fire from the label's size.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, plan};
use common::rows::{has_notification, run, run_with_params};
use relate::Value;
use relate_model::wire::NotificationKind;

/// Label rows: above the 100000-row eager threshold, so a whole-label
/// estimate would raise `EagerAggregation` on a counting aggregation.
const LABEL_ROWS: i64 = 110_000;

/// A store of `LABEL_ROWS` southern-hemisphere cities plus three near New
/// York; the POINT index is created when `indexed`.
fn city_store(indexed: bool) -> relate::Connection {
    let mut conn = connection();
    run(
        &mut conn,
        &format!(
            "UNWIND range(0, {}) AS i CREATE (:City {{id: i, \
             location: point({{latitude: -60.0 + (i % 100), longitude: 100.0 + (i % 70)}})}})",
            LABEL_ROWS - 4
        ),
    );
    run(
        &mut conn,
        "UNWIND [0.0, 0.1, 0.2] AS d CREATE (:City {id: -1, \
         location: point({latitude: 40.7 + d, longitude: -74.0})})",
    );
    if indexed {
        run(
            &mut conn,
            "CREATE POINT INDEX city_loc FOR (c:City) ON (c.location)",
        );
    }
    conn
}

const NYC: &str = "point({latitude: 40.7128, longitude: -74.0060})";

/// The windows the POINT index serves, each a syntactic perturbation of
/// the same start: `<`, `<=`, the mirrored operand order, a `$param`
/// bound, a swapped `point.distance` argument order, a clause `WHERE` and
/// the node pattern's inline `WHERE`, and the bounding box.
fn served_windows() -> Vec<(String, BTreeMap<String, Value>)> {
    let count = "RETURN count(c) AS n";
    let none = BTreeMap::new;
    vec![
        (
            format!("MATCH (c:City) WHERE point.distance(c.location, {NYC}) < 100000 {count}"),
            none(),
        ),
        (
            format!("MATCH (c:City) WHERE point.distance(c.location, {NYC}) <= 100000 {count}"),
            none(),
        ),
        (
            format!("MATCH (c:City) WHERE 100000 > point.distance(c.location, {NYC}) {count}"),
            none(),
        ),
        (
            format!("MATCH (c:City) WHERE point.distance({NYC}, c.location) < 100000 {count}"),
            none(),
        ),
        (
            format!("MATCH (c:City) WHERE point.distance(c.location, {NYC}) < $max {count}"),
            BTreeMap::from([("max".to_string(), Value::Int(100_000))]),
        ),
        (
            format!("MATCH (c:City WHERE point.distance(c.location, {NYC}) < 100000) {count}"),
            none(),
        ),
        (
            "MATCH (c:City) WHERE point.withinBBox(c.location, \
             point({latitude: 40.0, longitude: -75.0}), \
             point({latitude: 41.5, longitude: -73.0})) RETURN count(c) AS n"
                .to_string(),
            none(),
        ),
    ]
}

/// Every window plans on the POINT index seek: the operator, the index in
/// the details, the window's own estimate, and neither notice.
#[test]
fn a_point_index_window_narrates_an_index_seek_priced_at_its_window() {
    let mut conn = city_store(true);
    for (query, params) in served_windows() {
        let explained = run_with_params(&mut conn, &format!("EXPLAIN {query}"), params.clone());
        let tree = plan(&explained);
        let seek = find_node(tree, "NodeIndexSeekByRange")
            .unwrap_or_else(|| panic!("{query}: the POINT index seeks: {tree:?}"));
        assert!(
            seek.details.contains("POINT INDEX c:City(location) WHERE "),
            "{query}: the details name the index: {:?}",
            seek.details
        );
        let estimate = seek
            .estimated_rows()
            .unwrap_or_else(|| panic!("{query}: the seek is priced"));
        assert!(
            (3..1_000).contains(&estimate),
            "{query}: priced at the window, not the {LABEL_ROWS}-row label: {estimate}"
        );
        assert!(
            find_node(tree, "NodeByLabelScan").is_none(),
            "{query}: no label scan beside the seek: {tree:?}"
        );
        assert!(
            !has_notification(&explained, NotificationKind::EagerAggregation),
            "{query}: no eager notice from the label size: {:?}",
            explained.notifications()
        );

        let profiled = run_with_params(&mut conn, &format!("PROFILE {query}"), params);
        assert!(
            !has_notification(&profiled, NotificationKind::EstimationMiss),
            "{query}: no estimation miss: {:?}",
            profiled.notifications()
        );
        assert!(
            find_node(plan(&profiled), "NodeIndexSeekByRange").is_some(),
            "{query}: PROFILE narrates the same seek: {:?}",
            plan(&profiled)
        );
    }
}

/// Without a POINT index the same statements keep the fused label scan,
/// priced at the label — the plan never claims a seek that is not there.
#[test]
fn without_a_point_index_the_start_stays_a_label_scan() {
    let mut conn = city_store(false);
    for (query, params) in served_windows() {
        let explained = run_with_params(&mut conn, &format!("EXPLAIN {query}"), params);
        let tree = plan(&explained);
        assert!(
            find_node(tree, "NodeIndexSeekByRange").is_none(),
            "{query}: no index, no seek: {tree:?}"
        );
        let scan = find_node(tree, "NodeByLabelScan")
            .unwrap_or_else(|| panic!("{query}: the label scan stays: {tree:?}"));
        assert_eq!(
            scan.estimated_rows(),
            Some(LABEL_ROWS as u64),
            "{query}: priced at the label: {scan:?}"
        );
    }
}

/// A predicate outside the served set — a distance lower bound, a
/// row-bound origin — keeps the fused label scan even with the index.
#[test]
fn an_unserved_spatial_predicate_keeps_the_label_scan() {
    let mut conn = city_store(true);
    for query in [
        format!("MATCH (c:City) WHERE point.distance(c.location, {NYC}) > 100000 RETURN count(c)"),
        "MATCH (c:City) WHERE point.distance(c.location, c.location) < 1 RETURN count(c)"
            .to_string(),
    ] {
        let explained = run(&mut conn, &format!("EXPLAIN {query}"));
        let tree = plan(&explained);
        assert!(
            find_node(tree, "NodeIndexSeekByRange").is_none(),
            "{query}: not a window the index serves: {tree:?}"
        );
        let scan = find_node(tree, "NodeByLabelScan")
            .unwrap_or_else(|| panic!("{query}: the label scan stays: {tree:?}"));
        assert_eq!(
            scan.estimated_rows(),
            Some(LABEL_ROWS as u64),
            "{query}: priced at the label: {scan:?}"
        );
    }
}

/// When a RANGE seek and a POINT window both apply, the RANGE seek names
/// the start — the order the executor funnel serves.
#[test]
fn a_range_seek_outranks_a_point_window() {
    let mut conn = city_store(true);
    run(
        &mut conn,
        "CREATE RANGE INDEX city_id FOR (c:City) ON (c.id)",
    );
    let explained = run(
        &mut conn,
        &format!(
            "EXPLAIN MATCH (c:City) WHERE c.id < 0 \
             AND point.distance(c.location, {NYC}) < 100000 RETURN count(c)"
        ),
    );
    let tree = plan(&explained);
    let seek = find_node(tree, "NodeIndexSeekByRange").expect("the RANGE seek names the start");
    assert!(
        seek.details.contains("RANGE INDEX c:City(id)") && !seek.details.contains("POINT INDEX"),
        "{:?}",
        seek.details
    );
}
