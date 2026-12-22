//! A quantified group predicate over a singleton declared after the group
//! (`((a)-[e]->(b) WHERE a.h > u.h)+ (u)`) is evaluated per iteration
//! against that singleton's final binding — the answer Neo4j gives
//! (verified on 2026.09.0 and 2026.10.2) — and the
//! base query and its syntactic perturbations land on the same plan: the
//! per-row walker, never a fast operator that cannot hold the deferral.

use crate::common;

/// `a(h5) -> b(h1) -> u(h3)`.
const CHAIN: &str =
    "CREATE (a:N {id:'a', h:5})-[:R]->(b:N {id:'b', h:1})-[:R]->(u:N {id:'u', h:3})";

/// The group spellings of one predicate: the pattern-level `WHERE`, the
/// same predicate on the inner node, and on the inner relationship.
fn spellings(pred: &str) -> [String; 3] {
    [
        format!("MATCH ((a)-[e]->(b) WHERE {pred})+ (u)"),
        format!("MATCH ((a WHERE {pred})-[e]->(b))+ (u)"),
        format!("MATCH ((a)-[e WHERE {pred}]->(b))+ (u)"),
    ]
}

/// The kernel rung a `PROFILE` names, when it names one.
fn rung(conn: &mut relate::Connection, query: &str) -> Option<relate::KernelRung> {
    fn find(node: &relate::PlanNode) -> Option<relate::KernelRung> {
        node.metrics
            .as_ref()
            .and_then(|m| m.kernel)
            .or_else(|| node.children.iter().find_map(find))
    }
    let result = conn
        .query(&format!("PROFILE {query} RETURN count(*) AS c"))
        .unwrap();
    find(common::plan::plan(&result))
}

#[test]
fn a_group_predicate_reads_the_later_singleton_final_binding() {
    {
        let engine = "default";
        let conn = &mut common::fixtures::connection();
        conn.query(CHAIN).unwrap();
        // (predicate, rows): `u.h IS NULL` never holds once `u` is bound;
        // every trail passes `IS NOT NULL`; `a.h > u.h` leaves the one
        // iteration ending at `u = b`.
        for (pred, rows) in [
            ("u.h IS NULL", 0),
            ("u.h IS NOT NULL", 3),
            ("a.h > u.h", 1),
            ("u.h < a.h", 1),
            ("NOT (a.h <= u.h)", 1),
            ("a.h > u.h OR false", 1),
        ] {
            for query in spellings(pred) {
                assert_eq!(
                    common::rows::count(conn, &format!("{query} RETURN count(*) AS c")),
                    rows,
                    "{engine}: {query}"
                );
                assert_eq!(
                    rung(conn, &query),
                    Some(relate::KernelRung::Walker),
                    "{engine}: {query} stays on the walker"
                );
            }
        }
    }
}

#[test]
fn the_per_iteration_answer_survives_the_other_tails() {
    {
        let engine = "default";
        let conn = &mut common::fixtures::connection();
        conn.query(CHAIN).unwrap();
        let rows = |conn: &mut relate::Connection, tail: &str| {
            conn.query(&format!(
                "MATCH (x)((a)-[e]->(b) WHERE a.h > u.h)+ (u) {tail}"
            ))
            .unwrap()
            .rows
        };
        let b = vec![vec![relate::Value::String("b".into())]];
        assert_eq!(rows(conn, "RETURN u.id ORDER BY u.id"), b, "{engine}");
        assert_eq!(rows(conn, "RETURN u.id LIMIT 1"), b, "{engine}");
        assert_eq!(
            rows(conn, "RETURN count(DISTINCT u) AS c"),
            vec![vec![relate::Value::Int(1)]],
            "{engine}"
        );
    }
}

/// An all-anonymous group binds no element name, yet its deferred
/// predicate still runs once per accepted iteration.
#[test]
fn an_anonymous_group_still_checks_its_deferred_predicate() {
    {
        let engine = "default";
        let conn = &mut common::fixtures::connection();
        conn.query(CHAIN).unwrap();
        let q = |pred: &str| format!("MATCH (x:N)((:N)-[:R]->(:N) WHERE {pred}){{1,2}} (u:N)");
        assert_eq!(
            common::rows::count(
                conn,
                &format!("{} RETURN count(*) AS c", q("u.h IS NOT NULL"))
            ),
            3,
            "{engine}"
        );
        assert_eq!(
            common::rows::count(conn, &format!("{} RETURN count(*) AS c", q("u.h > 4"))),
            0,
            "{engine}"
        );
        assert_eq!(
            common::rows::count(conn, &format!("{} RETURN count(*) AS c", q("u.h < 4"))),
            3,
            "{engine}"
        );
    }
}

/// A quantification nested in another is refused at parse time, with the
/// typed error — before a deferred predicate could ride an inner group.
#[test]
fn a_nested_quantification_is_refused_at_parse_time() {
    let mut conn = common::fixtures::connection();
    let err = conn
        .query("MATCH ((a)((b)-->(c) WHERE u.h > 1)*-->(d))* (u) RETURN count(*) AS c")
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("nest"),
        "a typed nested-quantification refusal: {err}"
    );
}
