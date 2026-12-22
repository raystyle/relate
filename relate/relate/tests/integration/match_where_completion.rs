//! A `MATCH … WHERE` filters complete matches: a predicate that raises on a
//! candidate no match completes (an overflow, a division by zero, a
//! raising function) never surfaces, while the same error on a row that
//! completes the pattern still raises. The raise-free predicates keep
//! their pushdown — the chain kernel still serves the clause, whatever the
//! predicate's spelling.

use relate_test_support::plan_rung::{
    three_hop_inline_head, THREE_HOP_CORRIDOR, THREE_HOP_PATTERN,
};

use crate::common;

use common::fixtures::connection;
use common::plan::{plan, rung, served};
use common::rows::{assert_rejected, column_ints, run, run_with_params};
use common::values::{int, ints, params};

const MAX: i64 = i64::MAX;

fn sequels(conn: &mut relate::Connection) {
    run(
        conn,
        &format!(
            "CREATE (:Movie {{released: {MAX}, k: 0}}), \
             (:Movie {{released: 1, k: 1}})-[:SEQUEL_OF]->(:Movie {{released: 2, k: 2}})"
        ),
    );
}

#[test]
fn a_predicate_on_a_node_no_match_completes_does_not_raise() {
    let mut conn = connection();
    sequels(&mut conn);
    for query in [
        "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
        "MATCH (n1:Movie WHERE n1.released + 1 > 0)-[:SEQUEL_OF]->(n2:Movie) RETURN count(*) AS c",
        "MATCH (n2:Movie)<-[:SEQUEL_OF]-(n1:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
        "MATCH (n1:Movie)-[:SEQUEL_OF]-(n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) / 2 AS c",
        "MATCH (n1:Movie)-[:SEQUEL_OF]->+(n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
    ] {
        assert_eq!(column_ints(&mut conn, query), [1], "{query}");
    }
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 \
             RETURN n2.k AS k"
        ),
        [2]
    );
    // A lone node completes its pattern at every binding: the overflowing
    // `Movie` matches, so its error stands.
    assert_rejected(
        &mut conn,
        "MATCH (n1:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
        "integer out of range",
    );
}

#[test]
fn the_same_error_on_a_completing_row_raises() {
    let mut matched = connection();
    run(
        &mut matched,
        &format!("CREATE (:Movie {{released: {MAX}}})-[:SEQUEL_OF]->(:Movie {{released: 1}})"),
    );
    for query in [
        "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
        "MATCH (n1:Movie WHERE n1.released + 1 > 0)-[:SEQUEL_OF]->(n2:Movie) RETURN count(*) AS c",
        "MATCH (n1:Movie)-[r:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN n2.released AS r",
    ] {
        assert_rejected(&mut matched, query, "integer out of range");
    }
}

#[test]
fn a_point_over_a_non_finite_rating_waits_for_completion() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (:Movie {rating: 0.0 / 0.0}), (:Movie {rating: 1.0 / 0.0}), \
         (:Movie {rating: 1.5})-[:SEQUEL_OF]->(:Movie {rating: 2.5})",
    );
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) \
             WHERE point({x: n1.rating, y: 0}).x > 0 RETURN count(*) AS c"
        ),
        [1]
    );
    assert_rejected(
        &mut conn,
        "MATCH (n1:Movie) WHERE point({x: n1.rating, y: 0}).x > 0 RETURN count(*) AS c",
        "point",
    );
}

/// Overflow, division by zero and raising functions on the start node, a
/// middle node and either relationship of a two-hop chain: the dead-end
/// branches carry the raising values, the one complete chain does not.
#[test]
fn errors_on_every_element_of_a_two_hop_chain_wait_for_completion() {
    let mut conn = connection();
    run(
        &mut conn,
        &format!(
            "CREATE (:Movie {{v: {MAX}, z: 0, s: 'x'}})-[:SEQUEL_OF {{w: {MAX}}}]->(:Other), \
             (a:Movie {{v: 1, z: 1, s: '2001-01-01'}})-[:SEQUEL_OF {{w: 1}}]->\
             (b:Movie {{v: 2, z: 1, s: '2002-01-01'}})-[:SEQUEL_OF {{w: 1}}]->\
             (:Movie {{v: 3, z: 1, s: '2003-01-01'}}), \
             (b)-[:SEQUEL_OF {{w: {MAX}}}]->(:Dead {{v: {MAX}, z: 0}})"
        ),
    );
    let chain = "MATCH (a:Movie)-[r1:SEQUEL_OF]->(b:Movie)-[r2:SEQUEL_OF]->(c:Movie)";
    for predicate in [
        "a.v + 1 > 0",
        "b.v + 1 > 0",
        "r1.w + 1 > 0",
        "r2.w + 1 > 0",
        "1 / a.z > 0",
        "1 / b.z > 0",
        "date(a.s) > date('2000-01-01')",
        "abs(r1.w * 2) > 0",
    ] {
        let clause = format!("{chain} WHERE {predicate} RETURN count(*) AS c");
        assert_eq!(column_ints(&mut conn, &clause), [1], "{clause}");
    }
}

fn chain_served(conn: &mut relate::Connection, query: &str, bindings: &[(&str, relate::Value)]) {
    let result = run_with_params(conn, &format!("PROFILE {query}"), params(bindings));
    let node = served(plan(&result)).unwrap_or_else(|| panic!("no rung served: {query}"));
    assert_eq!(
        rung(node),
        Some(relate::KernelRung::Chain { hops: 3 }),
        "{query}"
    );
}

/// Every raise-free predicate spelling stays on the chain kernel: the
/// completion policy changed when an error surfaces, never where a
/// predicate is evaluated.
#[test]
fn raise_free_predicates_keep_the_chain_kernel() {
    let mut conn = connection();
    run(&mut conn, THREE_HOP_CORRIDOR);
    for predicate in [
        "a.k >= 1",
        "a.k > 0",
        "a.id = 'a1'",
        "a.k >= 1 AND d.name CONTAINS 'o'",
        "a.k = 1 OR a.k = 2",
        "NOT a.k = 1",
        "a.k IN [1, 2]",
        "a.id STARTS WITH 'a'",
        "a.k >= 1 AND a.k <= 2",
    ] {
        let query = format!("{THREE_HOP_PATTERN} WHERE {predicate} RETURN a.k AS ak LIMIT 99");
        chain_served(&mut conn, &query, &[]);
    }
    let inline = format!(
        "{} RETURN a.k AS ak LIMIT 99",
        three_hop_inline_head("a.k >= 1")
    );
    chain_served(&mut conn, &inline, &[]);
    chain_served(
        &mut conn,
        &format!("{THREE_HOP_PATTERN} WHERE a.k >= $lo RETURN a.k AS ak LIMIT 99"),
        &[("lo", int(1))],
    );
    chain_served(
        &mut conn,
        &format!("{THREE_HOP_PATTERN} WHERE a.k IN $ks RETURN a.k AS ak LIMIT 99"),
        &[("ks", ints(&[1, 2]))],
    );
}

/// The raising spelling over the corridor, with one more `Alpha` whose
/// `k` overflows on `+ 1` and that starts no chain, answers the complete
/// chains only, inline or clause `WHERE`, and raises once the overflowing
/// `Alpha` completes one.
#[test]
fn a_raising_predicate_over_the_corridor_answers_complete_chains() {
    let mut conn = connection();
    run(&mut conn, THREE_HOP_CORRIDOR);
    run(
        &mut conn,
        &format!("CREATE (:Alpha {{id: 'a3', k: {MAX}}})"),
    );
    for query in [
        format!("{THREE_HOP_PATTERN} WHERE a.k + 1 > 1 RETURN a.k AS ak ORDER BY ak LIMIT 99"),
        format!(
            "{} RETURN a.k AS ak ORDER BY ak LIMIT 99",
            three_hop_inline_head("a.k + 1 > 1")
        ),
    ] {
        assert_eq!(column_ints(&mut conn, &query), [1, 2], "{query}");
    }
    run(
        &mut conn,
        "MATCH (a:Alpha {id: 'a3'}), (b:Beta {id: 'b1'}) CREATE (a)-[:R]->(b)",
    );
    assert_rejected(
        &mut conn,
        &format!("{THREE_HOP_PATTERN} WHERE a.k + 1 > 1 RETURN a.k AS ak LIMIT 99"),
        "integer out of range",
    );
}

/// A comma list's earlier pattern completes its own path, not the
/// clause's match: its raising conjunct waits for the whole clause.
#[test]
fn an_earlier_comma_pattern_waits_for_the_clause() {
    let mut conn = connection();
    run(
        &mut conn,
        &format!(
            "CREATE (:A {{v: {MAX}}})-[:R]->(:B {{k: 1}}), \
             (:A {{v: 1}})-[:R]->(b:B {{k: 2}})<-[:S]-(:C {{v: 1}})"
        ),
    );
    for query in [
        "MATCH (a:A)-[:R]->(b:B), (c:C)-[:S]->(b) WHERE a.v + 1 > 0 RETURN b.k AS k",
        "MATCH (a:A)-[:R]->(b:B), (c:C)-[:S]->(b) USING JOIN ON b WHERE a.v + 1 > 0 RETURN b.k AS k",
        "MATCH (c:C)-[:S]->(b:B), (a:A)-[:R]->(b) WHERE a.v + 1 > 0 RETURN b.k AS k",
        "MATCH (a:A)-[r:R WHERE a.v + 1 > 0]->(b:B), (c:C)-[:S]->(b) RETURN b.k AS k",
        "MATCH (a:A WHERE a.v + 1 > 0)-[:R]->(b:B), (c:C)-[:S]->(b) RETURN b.k AS k",
    ] {
        assert_eq!(column_ints(&mut conn, query), [2], "{query}");
    }
    // A comma list of single-node patterns also defers when no later
    // pattern completes, whether routed through a count fold or row walk.
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (a:A), (c:C) WHERE c.v = 999 AND a.v + 1 > 0 RETURN count(*) AS c",
        ),
        [0]
    );
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (a:A), (c:C) WHERE c.v = 999 AND a.v + 1 > 0 RETURN c.v AS v",
        ),
        Vec::<i64>::new()
    );
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (a:A), (c:NoSuchLabel) WHERE a.v + 1 > 0 RETURN count(*) AS c",
        ),
        [0]
    );
    assert_rejected(
        &mut conn,
        "MATCH (a:A), (c:C) WHERE a.v + 1 > 0 RETURN count(*) AS c",
        "integer out of range",
    );
}

/// `EXISTS { MATCH ... }` must agree with `MATCH`: a raising predicate on a
/// candidate that completes no match returns `false` (including when the
/// exists kernel arm engages and declines), and raises once a completing row
/// exists — for clause `WHERE`, inline element `WHERE`, and comma lists.
#[test]
fn exists_probe_defers_non_completing_errors_and_raises_on_completion() {
    let mut conn = connection();
    run(&mut conn, &format!("CREATE (:A {{v: {MAX}}})"));
    for query in [
        "RETURN EXISTS { MATCH (a)-[:R]->(b) WHERE a.v + 1 > 0 } AS hit",
        "RETURN EXISTS { MATCH (a:A)-[:R]->(b:B) WHERE a.v + 1 > 0 } AS hit",
        "RETURN EXISTS { MATCH (a WHERE a.v + 1 > 0)-[:R]->(b) } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R]->(b:B) } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R*1..2]->(b:B) } AS hit",
    ] {
        let result = conn.execute(query).expect(query);
        assert_eq!(
            result.rows,
            vec![vec![relate::Value::Bool(false)]],
            "{query}"
        );
    }
    // Complete `(a)-[:R]->(b)`: single-pattern EXISTS must now raise (both
    // clause WHERE and unlabeled/labeled inline WHERE on classic and GPM probes),
    // while comma-list EXISTS still returns false while no `:C` exists.
    run(&mut conn, "MATCH (a:A) CREATE (a)-[:R]->(:B)");
    for query in [
        "RETURN EXISTS { MATCH (a)-[:R]->(b) WHERE a.v + 1 > 0 } AS hit",
        "RETURN EXISTS { MATCH (a:A)-[:R]->(b:B) WHERE a.v + 1 > 0 } AS hit",
        "RETURN EXISTS { MATCH (a WHERE a.v + 1 > 0)-[:R]->(b) } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R]->(b:B) } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R*1..2]->(b:B) } AS hit",
    ] {
        assert_rejected(&mut conn, query, "integer out of range");
    }
    for query in [
        "RETURN EXISTS { MATCH (a:A)-[:R]->(b:B), (c:C) WHERE a.v + 1 > 0 } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R]->(b:B), (c:C) } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R*1..2]->(b:B), (c:C) } AS hit",
    ] {
        let result = conn.execute(query).expect(query);
        assert_eq!(
            result.rows,
            vec![vec![relate::Value::Bool(false)]],
            "{query}"
        );
    }
    // Complete `(c:C)`: the comma-list EXISTS must now raise too.
    run(&mut conn, "CREATE (:C)");
    for query in [
        "RETURN EXISTS { MATCH (a:A)-[:R]->(b:B), (c:C) WHERE a.v + 1 > 0 } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R]->(b:B), (c:C) } AS hit",
        "RETURN EXISTS { MATCH (a:A WHERE a.v + 1 > 0)-[:R*1..2]->(b:B), (c:C) } AS hit",
    ] {
        assert_rejected(&mut conn, query, "integer out of range");
    }
}
