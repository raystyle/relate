//! Index-hint fulfillability end to end: the hints Neo4j refuses at compile
//! time — a `USING TEXT INDEX` hint compared against a value known not to be
//! a string, a hint whose property occurs only under `XOR`, and a hint whose
//! label no disjunction arm carries — fail with the unfulfillable-hint
//! error, while the hinted queries Neo4j serves keep their answers and
//! their plans — a hint on one arm of a pattern label disjunction among
//! them (live Neo4j 2026.11).

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, find_nodes_where, metrics, plan};
use common::rows::{assert_ce_rejection, run, run_with_params, scalar_one};
use common::values::{int, params, string};

fn hinted_store() -> relate::Connection {
    let mut conn = connection();
    for statement in [
        "CREATE (:Person {name: 'Alice', age: 30}), (:Person {name: 'Bob', age: 40}), \
         (:Movie {title: 'Heat'}), (:Movie {title: 'Alien'}), (:Genre {title: 'Heat'}), \
         (:PtC {id: 1, v: point({x: 1.0, y: 2.0})}), (:PtC {id: 4, v: point({x: 1.0, y: 2.0})}), \
         (:Comp {id: 1, a: 1, b: 'a'}), (:Comp {id: 2, a: 1, b: 'b'}), \
         (:Comp {id: 3, a: 1, b: 'c'})",
        "CREATE RANGE INDEX FOR (n:Person) ON (n.age)",
        "CREATE TEXT INDEX FOR (n:Person) ON (n.name)",
        "CREATE TEXT INDEX FOR (n:Movie) ON (n.title)",
        "CREATE RANGE INDEX FOR (n:Movie) ON (n.title)",
        "CREATE POINT INDEX p_PtC FOR (n:PtC) ON (n.v)",
        "CREATE RANGE INDEX comp_ab FOR (n:Comp) ON (n.a, n.b)",
    ] {
        run(&mut conn, statement);
    }
    conn
}

/// A TEXT hint compared against a non-string, a TEXT hint over an `IN` list
/// holding a non-string, a plain hint whose property occurs only under
/// `XOR`, and a plain hint whose label no pattern disjunction arm carries
/// (a foreign label, a case-mismatched one, or one under a negation) are
/// each refused, naming the hint as written. Each statement runs twice —
/// the second run takes the plan cache's template path — and the integer
/// statement is followed by another integer sharing its template.
#[test]
fn unservable_hints_are_refused() {
    let mut conn = hinted_store();
    for (statement, hint) in [
        (
            "MATCH (n:Person) USING TEXT INDEX n:Person(age) WHERE n.age = 30 \
             RETURN count(*) AS c",
            "USING TEXT INDEX n:Person(age)",
        ),
        (
            "MATCH (n:Person) USING TEXT INDEX n:Person(age) WHERE n.age = 40 \
             RETURN count(*) AS c",
            "USING TEXT INDEX n:Person(age)",
        ),
        (
            "MATCH (n:Person) USING TEXT INDEX n:Person(name) \
             WHERE n.name IN ['Alice', null] RETURN count(*) AS c",
            "USING TEXT INDEX n:Person(name)",
        ),
        (
            "MATCH (n:Movie) USING INDEX n:Movie(title) \
             WHERE (false XOR n.title = 'Heat') RETURN count(*) AS c",
            "USING INDEX n:Movie(title)",
        ),
        (
            "MATCH (n:Person|Genre) USING INDEX n:Movie(title) WHERE n.title = 'Heat' \
             RETURN count(*) AS c",
            "USING INDEX n:Movie(title)",
        ),
        (
            "MATCH (n:movie|Genre) USING INDEX n:Movie(title) WHERE n.title = 'Heat' \
             RETURN count(*) AS c",
            "USING INDEX n:Movie(title)",
        ),
        (
            "MATCH (n:!Movie|Genre) USING INDEX n:Movie(title) WHERE n.title = 'Heat' \
             RETURN count(*) AS c",
            "USING INDEX n:Movie(title)",
        ),
        (
            "MATCH (n:PtC) USING POINT INDEX n:PtC(v) WHERE n.v IS NOT NULL \
             RETURN count(*) AS c",
            "USING POINT INDEX n:PtC(v)",
        ),
        (
            "MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
             WHERE point.distance(n.v, point({x: 1.0, y: 2.0})) > 1.0 \
             RETURN count(*) AS c",
            "USING POINT INDEX n:PtC(v)",
        ),
    ] {
        for _ in 0..2 {
            assert_ce_rejection(
                &mut conn,
                statement,
                &format!("the hint(s) {hint} cannot be fulfilled"),
                "SyntaxError",
            );
        }
    }
}

/// The servable neighbours keep their answers: a TEXT hint against a string
/// (literal or parameter), a plain hint reached through `OR` or `NOT`, a
/// plain hint served by `IS NOT NULL` alone, and a hint on one arm of a
/// pattern label disjunction (the plain, RANGE and TEXT spellings, and the
/// `IS NOT NULL` composition) — each answers what its unhinted twin does.
#[test]
fn servable_hints_keep_their_answers() {
    let mut conn = hinted_store();
    for (statement, expected) in [
        (
            "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name = 'Alice' \
             RETURN count(*) AS c",
            1,
        ),
        (
            "MATCH (n:Person) USING TEXT INDEX n:Person(age) WHERE n.age = '30' \
             RETURN count(*) AS c",
            0,
        ),
        (
            "MATCH (n:Person) USING TEXT INDEX n:Person(name) \
             WHERE n.name IN ['Alice', 'Bob'] RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Movie) USING INDEX n:Movie(title) \
             WHERE n.title = 'Heat' OR n.title = 'Alien' RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Movie) USING INDEX n:Movie(title) WHERE NOT (n.title = 'Heat') \
             RETURN count(*) AS c",
            1,
        ),
        (
            "MATCH (n:Person) USING INDEX n:Person(age) WHERE n.age IS NOT NULL \
             RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) WHERE n.title = 'Heat' \
             RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Movie|Genre) USING RANGE INDEX n:Movie(title) \
             WHERE n.title = 'Heat' RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Movie|Genre) USING TEXT INDEX n:Movie(title) \
             WHERE n.title CONTAINS 'e' RETURN count(*) AS c",
            3,
        ),
        (
            "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) WHERE n.title IS NOT NULL \
             RETURN count(*) AS c",
            3,
        ),
        (
            "MATCH (n:PtC) USING POINT INDEX n:PtC(v) WHERE n.v = point({x: 1.0, y: 2.0}) \
             RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
             WHERE point.withinBBox(n.v, point({x: 0.0, y: 0.0}), point({x: 2.0, y: 3.0})) \
             RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
             WHERE point.distance(n.v, point({x: 1.0, y: 2.0})) <= 1.0 \
             RETURN count(*) AS c",
            2,
        ),
    ] {
        assert_eq!(
            scalar_one(&mut conn, statement),
            int(expected),
            "{statement}"
        );
    }
    let parameterized = run_with_params(
        &mut conn,
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name = $name \
         RETURN count(*) AS c",
        params(&[("name", string("Bob"))]),
    );
    assert_eq!(parameterized.rows, vec![vec![int(1)]]);
}

/// A composite hint needs a predicate on every hinted key: one key alone is
/// refused, while both keys — from WHERE, an inline map, or both — answer
/// what the unhinted query does (live Neo4j 2026.11).
#[test]
fn a_composite_hint_needs_every_key() {
    let mut conn = hinted_store();
    for (statement, hint) in [
        (
            "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.a = 1 RETURN n.id AS id ORDER BY id",
            "USING INDEX n:Comp(a, b)",
        ),
        (
            "MATCH (n:Comp {a: 1}) USING RANGE INDEX n:Comp(a, b) RETURN n.id AS id",
            "USING RANGE INDEX n:Comp(a, b)",
        ),
    ] {
        assert_ce_rejection(
            &mut conn,
            statement,
            &format!("the hint(s) {hint} cannot be fulfilled"),
            "SyntaxError",
        );
    }
    for statement in [
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.a = 1 AND n.b = 'b' \
         RETURN n.id AS id",
        "MATCH (n:Comp {a: 1}) USING INDEX n:Comp(a, b) WHERE n.b = 'b' RETURN n.id AS id",
        "MATCH (n:Comp {a: 1, b: 'b'}) USING INDEX n:Comp(a, b) RETURN n.id AS id",
        "MATCH (n:Comp {b: 'b'}) USING RANGE INDEX n:Comp(b, a) WHERE n.a = 1 \
         RETURN n.id AS id",
    ] {
        assert_eq!(scalar_one(&mut conn, statement), int(2), "{statement}");
    }
}

/// The operator names of a PROFILE plan, pre-order.
fn operator_names(profiled: &relate::QueryResult) -> Vec<String> {
    find_nodes_where(plan(profiled), |_| true)
        .into_iter()
        .map(|node| node.operator.clone())
        .collect()
}

/// Node reads reported by the single leaf operator of a PROFILE plan.
fn leaf_node_reads(profiled: &relate::QueryResult, ctx: &str) -> u64 {
    let leaf = find_nodes_where(plan(profiled), |n| n.children.is_empty());
    assert_eq!(leaf.len(), 1, "{ctx}: {:?}", plan(profiled));
    metrics(leaf[0])
        .expect("PROFILE leaf metrics")
        .reads
        .node_reads
}

/// The hint is validation only: a servable hinted query plans exactly the
/// operators its unhinted twin plans, across the syntactic perturbations
/// (hint spelling, mirrored comparison, parentheses, `$param` vs literal,
/// `OR`/`NOT` wrapping) — the range-index equality on the index seek, the
/// text-index shapes on the plan the unhinted query takes, and the
/// disjunction-arm hint on its twin's plan (plain and RANGE spellings).
#[test]
fn a_servable_hint_keeps_the_unhinted_plan() {
    let mut conn = hinted_store();
    let range_seek = "PROFILE MATCH (n:Person) WHERE n.age = 30 RETURN count(*) AS c";
    let disjunction_seek =
        "PROFILE MATCH (n:Movie|Genre) WHERE n.title = 'Heat' RETURN count(*) AS c";
    let profiled = run(&mut conn, range_seek);
    assert!(
        find_node(plan(&profiled), "NodeIndexSeek").is_some(),
        "the range equality seeks: {:?}",
        plan(&profiled)
    );
    for (unhinted, hinted) in [
        (
            range_seek,
            "PROFILE MATCH (n:Person) USING INDEX n:Person(age) WHERE n.age = 30 \
             RETURN count(*) AS c",
        ),
        (
            range_seek,
            "PROFILE MATCH (n:Person) USING RANGE INDEX n:Person(age) WHERE n.age = 30 \
             RETURN count(*) AS c",
        ),
        (
            range_seek,
            "PROFILE MATCH (n:Person) USING INDEX n:Person(age) WHERE 30 = n.age \
             RETURN count(*) AS c",
        ),
        (
            range_seek,
            "PROFILE MATCH (n:Person) USING INDEX n:Person(age) WHERE (n.age = 30) \
             RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:Person) WHERE n.name = 'Alice' RETURN count(*) AS c",
            "PROFILE MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name = 'Alice' \
             RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:Person) WHERE 'Alice' = n.name RETURN count(*) AS c",
            "PROFILE MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE 'Alice' = n.name \
             RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:Person) WHERE n.name CONTAINS 'li' RETURN count(*) AS c",
            "PROFILE MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name CONTAINS 'li' \
             RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:Movie) WHERE n.title = 'Heat' OR n.title = 'Alien' \
             RETURN count(*) AS c",
            "PROFILE MATCH (n:Movie) USING INDEX n:Movie(title) \
             WHERE n.title = 'Heat' OR n.title = 'Alien' RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:Movie) WHERE NOT (n.title = 'Heat') RETURN count(*) AS c",
            "PROFILE MATCH (n:Movie) USING INDEX n:Movie(title) WHERE NOT (n.title = 'Heat') \
             RETURN count(*) AS c",
        ),
        (
            disjunction_seek,
            "PROFILE MATCH (n:Movie|Genre) USING INDEX n:Movie(title) \
             WHERE n.title = 'Heat' RETURN count(*) AS c",
        ),
        (
            disjunction_seek,
            "PROFILE MATCH (n:Movie|Genre) USING RANGE INDEX n:Movie(title) \
             WHERE n.title = 'Heat' RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:PtC) WHERE n.v = point({x: 1.0, y: 2.0}) RETURN count(*) AS c",
            "PROFILE MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
             WHERE n.v = point({x: 1.0, y: 2.0}) RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:PtC) \
             WHERE point.withinBBox(n.v, point({x: 0.0, y: 0.0}), point({x: 2.0, y: 3.0})) \
             RETURN count(*) AS c",
            "PROFILE MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
             WHERE point.withinBBox(n.v, point({x: 0.0, y: 0.0}), point({x: 2.0, y: 3.0})) \
             RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:PtC) \
             WHERE point.distance(n.v, point({x: 1.0, y: 2.0})) < 1.0 \
             RETURN count(*) AS c",
            "PROFILE MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
             WHERE point.distance(n.v, point({x: 1.0, y: 2.0})) < 1.0 \
             RETURN count(*) AS c",
        ),
        // Valid index-only multi-hint neighbours keep the exact unhinted plan.
        (
            range_seek,
            "PROFILE MATCH (n:Person) USING INDEX n:Person(age) USING INDEX n:Person(age) \
             WHERE n.age = 30 RETURN count(*) AS c",
        ),
        (
            range_seek,
            "PROFILE MATCH (n:Person) USING INDEX n:Person(age) USING JOIN ON n \
             WHERE n.age = 30 RETURN count(*) AS c",
        ),
        (
            "PROFILE MATCH (n:Person) WHERE n.name = 'Bob' OR n.age = 30 RETURN count(*) AS c",
            "PROFILE MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
             WHERE n.name = 'Bob' OR n.age = 30 RETURN count(*) AS c",
        ),
        (
            disjunction_seek,
            "PROFILE MATCH (n:Movie|Genre) USING INDEX n:Movie(title) USING INDEX n:Genre(title) \
             WHERE n.title = 'Heat' RETURN count(*) AS c",
        ),
    ] {
        assert_eq!(
            operator_names(&run(&mut conn, hinted)),
            operator_names(&run(&mut conn, unhinted)),
            "{hinted}"
        );
    }
    let age = || params(&[("age", int(30))]);
    let unhinted = run_with_params(
        &mut conn,
        "PROFILE MATCH (n:Person) WHERE n.age = $age RETURN count(*) AS c",
        age(),
    );
    let hinted = run_with_params(
        &mut conn,
        "PROFILE MATCH (n:Person) USING INDEX n:Person(age) WHERE n.age = $age \
         RETURN count(*) AS c",
        age(),
    );
    assert_eq!(operator_names(&hinted), operator_names(&unhinted));
    assert_eq!(operator_names(&hinted), operator_names(&profiled));
}

/// REL8-3188: conflicting leaf-plan hints on one variable within a query
/// graph (index+scan of every index spelling, index+index under conjunction
/// or differing only in kind/SEEK, relationship conflicts, consecutive
/// `MATCH` clauses, and nested `CALL`/`EXISTS` bodies) plus unfulfillable
/// `USING SCAN` hints are refused with 42N76 (`SyntaxError`). Each rejected
/// statement runs twice so the plan-cache template path is exercised too.
#[test]
fn conflicting_and_unfulfillable_scan_hints_are_refused() {
    let mut conn = hinted_store();
    for statement in [
        "CREATE (:Int {id: 2, v: 2, w: 3}), (:Int {id: 4, v: 2, w: 5})",
        "CREATE RANGE INDEX r_Int FOR (n:Int) ON (n.v)",
        "CREATE (:Person:VIP {name: 'Cara', age: 30})",
        "CREATE (:A)-[:REL {a: 1, b: 2}]->(:B)",
    ] {
        run(&mut conn, statement);
    }

    for (statement, expected_fragment) in [
        // Exact REL8-3188 repro: index + scan on one variable.
        (
            "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int WHERE n.v = 2 \
             RETURN n.id AS id",
            "the hint(s) USING INDEX n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        (
            "MATCH (n:Int) USING SCAN n:Int USING INDEX n:Int(v) WHERE n.v = 2 \
             RETURN n.id AS id",
            "the hint(s) USING INDEX n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        // Every typed index spelling + SEEK against USING SCAN.
        (
            "MATCH (n:Int) USING RANGE INDEX n:Int(v) USING SCAN n:Int WHERE n.v = 2 \
             RETURN n.id AS id",
            "the hint(s) USING RANGE INDEX n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        (
            "MATCH (n:Person) USING TEXT INDEX n:Person(name) USING SCAN n:Person \
             WHERE n.name = 'Alice' RETURN n.name",
            "the hint(s) USING TEXT INDEX n:Person(name), USING SCAN n:Person cannot be fulfilled",
        ),
        (
            "MATCH (n:PtC) USING POINT INDEX n:PtC(v) USING SCAN n:PtC \
             WHERE n.v = point({x: 1.0, y: 2.0}) RETURN n.id",
            "the hint(s) USING POINT INDEX n:PtC(v), USING SCAN n:PtC cannot be fulfilled",
        ),
        (
            "MATCH (n:Int) USING INDEX SEEK n:Int(v) USING SCAN n:Int WHERE n.v = 2 \
             RETURN n.id AS id",
            "the hint(s) USING INDEX SEEK n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        // Index + scan on different labels of a conjunctive multi-label node.
        (
            "MATCH (n:Person&VIP) USING INDEX n:Person(age) USING SCAN n:VIP \
             WHERE n.age = 30 RETURN n.name",
            "the hint(s) USING INDEX n:Person(age), USING SCAN n:VIP cannot be fulfilled",
        ),
        // Index + scan when every OR arm already serves the index hint.
        (
            "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
             WHERE n.v = 2 OR n.v = 4 RETURN n.id",
            "the hint(s) USING INDEX n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        // Distinct index hints on one variable under AND.
        (
            "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
             WHERE n.name = 'Alice' AND n.age = 30 RETURN n.name",
            "the hint(s) USING INDEX n:Person(name), USING INDEX n:Person(age) cannot be fulfilled",
        ),
        // Same label+property, different index kind or SEEK modifier.
        (
            "MATCH (n:Int) USING INDEX n:Int(v) USING RANGE INDEX n:Int(v) \
             WHERE n.v = 2 RETURN n.id",
            "the hint(s) USING INDEX n:Int(v), USING RANGE INDEX n:Int(v) cannot be fulfilled",
        ),
        (
            "MATCH (n:Int) USING INDEX n:Int(v) USING INDEX SEEK n:Int(v) \
             WHERE n.v = 2 RETURN n.id",
            "the hint(s) USING INDEX n:Int(v), USING INDEX SEEK n:Int(v) cannot be fulfilled",
        ),
        // Relationship conflicting hints.
        (
            "MATCH ()-[r:REL]->() USING INDEX r:REL(a) USING SCAN r:REL \
             WHERE r.a = 1 RETURN r.a",
            "the hint(s) USING INDEX r:REL(a), USING SCAN r:REL cannot be fulfilled",
        ),
        (
            "MATCH ()-[r:REL]->() USING INDEX r:REL(a) USING INDEX r:REL(b) \
             WHERE r.a = 1 AND r.b = 2 RETURN r.a",
            "the hint(s) USING INDEX r:REL(a), USING INDEX r:REL(b) cannot be fulfilled",
        ),
        // Consecutive non-optional MATCH clauses share one query graph.
        (
            "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
             MATCH (n:Int) USING SCAN n:Int RETURN n.id",
            "the hint(s) USING INDEX n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        // Nested subquery body (`CALL { ... }` and `EXISTS { ... }`).
        (
            "CALL { MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
             WHERE n.v = 2 RETURN n.id AS id } RETURN id",
            "the hint(s) USING INDEX n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        (
            "RETURN EXISTS { MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
             WHERE n.v = 2 } AS e",
            "the hint(s) USING INDEX n:Int(v), USING SCAN n:Int cannot be fulfilled",
        ),
        // Unfulfillable `USING SCAN` (missing label).
        (
            "MATCH (n:Person) USING SCAN n:Movie RETURN count(*) AS c",
            "the hint(s) USING SCAN n:Movie cannot be fulfilled",
        ),
    ] {
        for _ in 0..2 {
            assert_ce_rejection(&mut conn, statement, expected_fragment, "SyntaxError");
        }
    }
    // Undefined variable on `USING SCAN` is 42N62.
    assert_ce_rejection(
        &mut conn,
        "MATCH (n:Person) USING SCAN m:Person RETURN count(*) AS c",
        "not defined",
        "SyntaxError",
    );
}

/// Valid multi-hint neighbours keep their exact unhinted answers: exact
/// duplicate index hints, scan+scan on multi-label nodes, disjunction-separated
/// index+index and index+scan pairs (both WHERE `OR` and pattern label
/// disjunction), index/scan + `USING JOIN ON`, hints on distinct variables,
/// and hints in separate query graphs across `WITH`.
#[test]
fn valid_multi_hint_neighbours_keep_answers() {
    let mut conn = hinted_store();
    for statement in [
        "CREATE (:Int {id: 2, v: 2, w: 3}), (:Int {id: 4, v: 9, w: 3})",
        "CREATE RANGE INDEX r_Int FOR (n:Int) ON (n.v)",
        "CREATE (:Person:VIP {name: 'Cara', age: 30})",
    ] {
        run(&mut conn, statement);
    }

    for (hinted, unhinted, expected) in [
        // Exact duplicate index hint collapses.
        (
            "MATCH (n:Person) USING INDEX n:Person(age) USING INDEX n:Person(age) \
             WHERE n.age = 30 RETURN count(*) AS c",
            "MATCH (n:Person) WHERE n.age = 30 RETURN count(*) AS c",
            2,
        ),
        // Multiple `USING SCAN` hints (same label or distinct labels).
        (
            "MATCH (n:Person) USING SCAN n:Person USING SCAN n:Person \
             WHERE n.age = 30 RETURN count(*) AS c",
            "MATCH (n:Person) WHERE n.age = 30 RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Person&VIP) USING SCAN n:Person USING SCAN n:VIP RETURN count(*) AS c",
            "MATCH (n:Person&VIP) RETURN count(*) AS c",
            1,
        ),
        // Distinct index hints separated by top-level WHERE `OR`.
        (
            "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
             WHERE n.name = 'Bob' OR n.age = 30 RETURN count(*) AS c",
            "MATCH (n:Person) WHERE n.name = 'Bob' OR n.age = 30 RETURN count(*) AS c",
            3,
        ),
        // Index + scan separated by top-level WHERE `OR`.
        (
            "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
             WHERE n.v = 2 OR n.w = 3 RETURN count(*) AS c",
            "MATCH (n:Int) WHERE n.v = 2 OR n.w = 3 RETURN count(*) AS c",
            2,
        ),
        // Label disjunction separating index+index and index+scan.
        (
            "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) USING INDEX n:Genre(title) \
             WHERE n.title = 'Heat' RETURN count(*) AS c",
            "MATCH (n:Movie|Genre) WHERE n.title = 'Heat' RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) USING SCAN n:Genre \
             WHERE n.title = 'Heat' RETURN count(*) AS c",
            "MATCH (n:Movie|Genre) WHERE n.title = 'Heat' RETURN count(*) AS c",
            2,
        ),
        // `USING JOIN ON` alongside index or scan.
        (
            "MATCH (n:Person) USING INDEX n:Person(age) USING JOIN ON n \
             WHERE n.age = 30 RETURN count(*) AS c",
            "MATCH (n:Person) WHERE n.age = 30 RETURN count(*) AS c",
            2,
        ),
        (
            "MATCH (n:Person) USING SCAN n:Person USING JOIN ON n \
             WHERE n.age = 30 RETURN count(*) AS c",
            "MATCH (n:Person) WHERE n.age = 30 RETURN count(*) AS c",
            2,
        ),
        // Hints on different variables in the same MATCH.
        (
            "MATCH (n:Person), (m:Person) USING INDEX n:Person(age) USING SCAN m:Person \
             WHERE n.age = 30 AND m.age = 40 RETURN count(*) AS c",
            "MATCH (n:Person), (m:Person) WHERE n.age = 30 AND m.age = 40 \
             RETURN count(*) AS c",
            2,
        ),
        // Separate query graphs across `WITH`.
        (
            "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
             WITH n.id AS id MATCH (n:Int) USING SCAN n:Int WHERE n.w = 3 \
             RETURN count(*) AS c",
            "MATCH (n:Int) WHERE n.v = 2 WITH n.id AS id \
             MATCH (n:Int) WHERE n.w = 3 RETURN count(*) AS c",
            2,
        ),
    ] {
        assert_eq!(scalar_one(&mut conn, hinted), int(expected), "{hinted}");
        assert_eq!(scalar_one(&mut conn, unhinted), int(expected), "{unhinted}");
    }
}

/// Valid `USING SCAN` neighbours (alone, duplicated, or paired with
/// `USING JOIN ON`) and split-variable index+scan queries keep their expected
/// plan shapes and leaf node-read counts.
#[test]
fn valid_scan_and_split_var_hints_keep_expected_node_reads() {
    let mut conn = hinted_store();
    run(&mut conn, "CREATE (:Person:VIP {name: 'Cara', age: 30})");

    // 1. Valid `USING SCAN` neighbours all take the same plan shape and scan
    //    every `:Person` node (`node_reads == 3`).
    let scan_queries = [
        "PROFILE MATCH (n:Person) USING SCAN n:Person WHERE n.age = 30 RETURN count(*) AS c",
        "PROFILE MATCH (n:Person) USING SCAN n:Person USING SCAN n:Person \
         WHERE n.age = 30 RETURN count(*) AS c",
        "PROFILE MATCH (n:Person) USING SCAN n:Person USING JOIN ON n \
         WHERE n.age = 30 RETURN count(*) AS c",
    ];
    let scan_base = run(&mut conn, scan_queries[0]);
    let scan_base_ops = operator_names(&scan_base);
    assert_eq!(
        leaf_node_reads(&scan_base, scan_queries[0]),
        3,
        "{}: USING SCAN should scan all 3 :Person nodes",
        scan_queries[0]
    );
    for scan_query in &scan_queries[1..] {
        let profiled = run(&mut conn, scan_query);
        assert_eq!(operator_names(&profiled), scan_base_ops, "{scan_query}");
        assert_eq!(
            leaf_node_reads(&profiled, scan_query),
            3,
            "{scan_query}: USING SCAN should scan all 3 :Person nodes"
        );
    }

    // 2. Separate variables in one MATCH keep the exact operator shape of the
    //    unhinted query while `m` honours `USING SCAN` (reading all 3 `:Person`
    //    nodes instead of the 1 matching index entry: 2 + 3 = 5 vs 2 + 1 = 3).
    let split_unhinted = run(
        &mut conn,
        "PROFILE MATCH (n:Person), (m:Person) WHERE n.age = 30 AND m.age = 40 \
         RETURN count(*) AS c",
    );
    let split = run(
        &mut conn,
        "PROFILE MATCH (n:Person), (m:Person) USING INDEX n:Person(age) USING SCAN m:Person \
         WHERE n.age = 30 AND m.age = 40 RETURN count(*) AS c",
    );
    assert_eq!(operator_names(&split), operator_names(&split_unhinted));
    assert_eq!(leaf_node_reads(&split_unhinted, "split_unhinted"), 3);
    assert_eq!(leaf_node_reads(&split, "split"), 5);
}
