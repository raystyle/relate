//! Early-stop and `PROFILE` plan-shape pins for `WITH ... WHERE` and `FILTER`
//! followed by `LIMIT` (REL8-2878).

use relate::{Database, PlanNode, QueryResult, Value};

fn find_operator<'a>(node: &'a PlanNode, op: &str) -> Option<&'a PlanNode> {
    if node.operator == op {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_operator(child, op))
}

fn total_db_hits(node: &PlanNode) -> u64 {
    let own = node.metrics.as_ref().map_or(0, |m| m.db_hits);
    own + node.children.iter().map(total_db_hits).sum::<u64>()
}

fn ints(res: &QueryResult) -> Vec<i64> {
    res.rows
        .iter()
        .map(|row| match &row[0] {
            Value::Int(n) => *n,
            other => panic!("expected Int, got {other:?}"),
        })
        .collect()
}

#[test]
fn unwind_with_where_and_filter_stop_early_under_limit() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();

    // Row 1 passes immediately: adaptive ramp pulls exactly 1 upstream row.
    for query in [
        "PROFILE UNWIND range(1, 50000) AS x WITH x WHERE x = 1 RETURN x LIMIT 1",
        "PROFILE UNWIND range(1, 50000) AS x FILTER x = 1 RETURN x LIMIT 1",
    ] {
        let res = conn.query(query).unwrap();
        assert_eq!(ints(&res), vec![1], "{query}");
        let root = &res.plan.as_ref().expect("PROFILE").root;
        let unwind = find_operator(root, "Unwind").expect("Unwind operator");
        let unwind_rows = unwind.metrics.as_ref().and_then(|m| m.rows).unwrap();
        assert_eq!(
            unwind_rows, 1,
            "{query}: expected Unwind to stop at 1 row, saw {unwind_rows}"
        );
    }

    // 1-in-10 predicate: stops within a tiny adaptive window (<= 32 rows),
    // never pulling 10,240 rows to fill a 1024-row batch of passing rows.
    for query in [
        "PROFILE UNWIND range(1, 50000) AS x WITH x WHERE x % 10 = 0 RETURN x LIMIT 1",
        "PROFILE UNWIND range(1, 50000) AS x FILTER x % 10 = 0 RETURN x LIMIT 1",
    ] {
        let res = conn.query(query).unwrap();
        assert_eq!(ints(&res), vec![10], "{query}");
        let root = &res.plan.as_ref().expect("PROFILE").root;
        let unwind = find_operator(root, "Unwind").expect("Unwind operator");
        let unwind_rows = unwind.metrics.as_ref().and_then(|m| m.rows).unwrap();
        assert!(
            unwind_rows <= 32,
            "{query}: expected Unwind to stop early (<= 32), saw {unwind_rows}"
        );
    }

    // SKIP + LIMIT and DISTINCT + LIMIT differential parity.
    let skipped = conn
        .query("UNWIND range(1, 1000) AS x WITH x WHERE x % 3 = 0 RETURN x SKIP 5 LIMIT 3")
        .unwrap();
    assert_eq!(ints(&skipped), vec![18, 21, 24]);

    let distinct = conn
        .query("UNWIND [1, 1, 2, 2, 3, 3, 4, 4] AS x WITH x WHERE x > 1 RETURN DISTINCT x LIMIT 2")
        .unwrap();
    assert_eq!(ints(&distinct), vec![2, 3]);
}

#[test]
fn match_with_where_and_filter_stop_early_under_limit() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();

    conn.execute(
        "UNWIND range(1, 2000) AS i \
         CREATE (n:Item {v: i})-[:TAG]->(:Tag {t: i})",
    )
    .unwrap();

    // Pure pass-through WITH / FILTER (including RETURN *) push into MATCH
    // and match `MATCH ... WHERE ... RETURN ... LIMIT 1` (emitting 1 row and
    // reading only 1 node instead of evaluating the predicate on all 2000).
    let baseline = conn
        .query("PROFILE MATCH (n:Item) WHERE n.v >= 1 RETURN n.v LIMIT 1")
        .unwrap();
    let baseline_hits = total_db_hits(&baseline.plan.as_ref().expect("PROFILE").root);

    for query in [
        "PROFILE MATCH (n:Item) WITH n WHERE n.v >= 1 RETURN n.v LIMIT 1",
        "PROFILE MATCH (n:Item) FILTER n.v >= 1 RETURN n.v LIMIT 1",
        "PROFILE MATCH (n:Item) FILTER n.v >= 1 RETURN n LIMIT 1",
    ] {
        let res = conn.query(query).unwrap();
        assert_eq!(res.rows.len(), 1, "{query}");
        let root = &res.plan.as_ref().expect("PROFILE").root;
        let hits = total_db_hits(root);
        assert_eq!(
            hits, baseline_hits,
            "{query}: expected same db_hits as MATCH ... WHERE ({baseline_hits}), saw {hits}"
        );
        let scan = find_operator(root, "NodeByLabelScan")
            .or_else(|| find_operator(root, "Filter"))
            .expect("scan operator");
        let scan_rows = scan.metrics.as_ref().and_then(|m| m.rows).unwrap();
        assert_eq!(
            scan_rows, 1,
            "{query}: expected scan to stop at 1 row under LIMIT 1, saw {scan_rows}"
        );
    }

    // Computed WITH (cannot push into MATCH): even though MATCH hands a held
    // stream of 2000 nodes, WITH ... WHERE streams adaptively under LIMIT 1
    // and evaluates EXISTS { (n)-[:TAG]->() } on only 1 row instead of 2000.
    let computed = conn
        .query(
            "PROFILE MATCH (n:Item) \
             WITH n, n.v + 1 AS shifted \
             WHERE shifted > 0 AND EXISTS { (n)-[:TAG]->() } \
             RETURN n.v, shifted LIMIT 1",
        )
        .unwrap();
    assert_eq!(computed.rows.len(), 1);
    let root = &computed.plan.as_ref().expect("PROFILE").root;
    let with_node = find_operator(root, "Projection")
        .or_else(|| find_operator(root, "Filter"))
        .expect("WITH operator");
    let with_rows = with_node.metrics.as_ref().and_then(|m| m.rows).unwrap();
    assert_eq!(
        with_rows, 1,
        "computed WITH ... WHERE under LIMIT 1 must emit 1 row, saw {with_rows}"
    );
}
