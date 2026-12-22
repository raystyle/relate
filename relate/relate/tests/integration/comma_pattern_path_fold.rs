//! A comma-separated pattern list whose bare node part is reused by a
//! relationship part is the single relationship pattern: the aggregate
//! path fold answers it, exactly as it answers the one-pattern spelling,
//! instead of the walker emitting every binding into the aggregate. So is
//! a plain `MATCH` of one bare node directly followed by a plain `MATCH`
//! whose relationship part reuses it.

use crate::common;

use common::fixtures::connection;
use common::plan::{assert_same_shape, find_map_node, plan, strategy_of};
use common::rows::{run, run_with_params};
use common::values::{int, params};
use relate::Value;

/// `p1` is followed by `p2`, `p3`, `p4`; `p2` by `p3`; `p5` follows nobody
/// and is followed by nobody; a `Bot` (not a `Person`) also follows `p1`,
/// so the bare node's label is load-bearing.
fn graph(conn: &mut relate::Connection) {
    run(
        conn,
        "CREATE (p1:Person {id: 1}), (p2:Person {id: 2}), (p3:Person {id: 3}), \
         (p4:Person {id: 4}), (:Person {id: 5}), (b:Bot {id: 9}), \
         (p2)-[:FOLLOWS]->(p1), (p3)-[:FOLLOWS]->(p1), (p4)-[:FOLLOWS]->(p1), \
         (p3)-[:FOLLOWS]->(p2), (b)-[:FOLLOWS]->(p1), (b)-[:FOLLOWS]->(p2)",
    );
}

/// The statement's rows and the strategy its MATCH planned under: the fold
/// is the `MorselPipeline` rung, the declined shape is the `Walker`.
fn run_strategy(
    conn: &mut relate::Connection,
    query: &str,
    args: &[(&str, Value)],
) -> (Vec<Vec<Value>>, String) {
    let result = run_with_params(conn, &format!("PROFILE {query}"), params(args));
    let strategy = find_map_node(plan(&result), strategy_of)
        .unwrap_or_else(|| panic!("no MATCH strategy line: {query}"))
        .to_string();
    (result.rows.clone(), strategy)
}

/// The `PROFILE` result of `query`, kept whole so two runs' plan trees can
/// be compared with [`assert_same_shape`].
fn profiled(conn: &mut relate::Connection, query: &str) -> relate::QueryResult {
    run_with_params(conn, &format!("PROFILE {query}"), params(&[]))
}

const TAIL: &str = "WITH person, count(follower) AS n ORDER BY n DESC LIMIT 1 \
                    RETURN person.id AS id, n";

#[test]
fn every_spelling_of_the_follower_count_takes_the_one_pattern_fold() {
    let mut conn = connection();
    graph(&mut conn);
    let spellings = [
        ("MATCH (follower:Person)-[:FOLLOWS]->(person:Person)", ""),
        (
            "MATCH (follower:Person), (follower)-[:FOLLOWS]->(person:Person)",
            "",
        ),
        (
            "MATCH (person:Person), (follower:Person)-[:FOLLOWS]->(person)",
            "",
        ),
        (
            "MATCH (follower:Person), (person:Person), (follower)-[:FOLLOWS]->(person)",
            "",
        ),
        (
            "MATCH (follower:Person), (person:Person)<-[:FOLLOWS]-(follower)",
            "",
        ),
        (
            "MATCH (follower:Person), (follower)-[:FOLLOWS]->(person:Person)",
            "WHERE person.id > 0 ",
        ),
        // Two consecutive MATCH clauses: forward, ending on the node,
        // reversed, and with a clause WHERE on the second.
        (
            "MATCH (follower:Person) MATCH (follower)-[:FOLLOWS]->(person:Person)",
            "",
        ),
        (
            "MATCH (person:Person) MATCH (follower:Person)-[:FOLLOWS]->(person)",
            "",
        ),
        (
            "MATCH (follower:Person) MATCH (person:Person)<-[:FOLLOWS]-(follower)",
            "",
        ),
        (
            "MATCH (follower:Person) MATCH (follower)-[:FOLLOWS]->(person:Person)",
            "WHERE person.id > 0 ",
        ),
    ];
    let expected = vec![vec![int(1), int(3)]];
    let (rows, base) = run_strategy(&mut conn, &format!("{} {TAIL}", spellings[0].0), &[]);
    assert_eq!(
        rows, expected,
        "the one-pattern answer: the Bot is no follower"
    );
    assert_eq!(base, "MorselPipeline", "the one-pattern spelling folds");
    let base_plan = profiled(&mut conn, &format!("{} {TAIL}", spellings[0].0));
    for (pattern, filter) in &spellings[1..] {
        let query = format!("{pattern} {filter}{TAIL}");
        let (rows, strategy) = run_strategy(&mut conn, &query, &[]);
        assert_eq!(rows, expected, "{query}");
        assert_eq!(strategy, base, "declined the fold: {query}");
        // Every spelling is the one-pattern plan, operator for operator: no
        // leading scan or join for a part that did not merge. (The
        // WHERE-carrying spelling adds a filter to the same shape, so it
        // is compared with its own one-pattern form below.)
        if filter.is_empty() {
            assert_same_shape(plan(&base_plan), plan(&profiled(&mut conn, &query)));
        }
    }
    let filtered = |pattern: &str| format!("{pattern} WHERE person.id > 0 {TAIL}");
    let filtered_plan = profiled(&mut conn, &filtered(spellings[0].0));
    for pattern in [
        "MATCH (follower:Person) MATCH (follower)-[:FOLLOWS]->(person:Person)",
        "MATCH (follower:Person), (follower)-[:FOLLOWS]->(person:Person)",
    ] {
        assert_same_shape(
            plan(&filtered_plan),
            plan(&profiled(&mut conn, &filtered(pattern))),
        );
    }
}

#[test]
fn a_parameter_filter_and_a_return_fold_agree_across_spellings() {
    let mut conn = connection();
    graph(&mut conn);
    for pattern in [
        "MATCH (follower:Person)-[:FOLLOWS]->(person:Person)",
        "MATCH (follower:Person), (follower)-[:FOLLOWS]->(person:Person)",
        "MATCH (person:Person), (follower:Person)-[:FOLLOWS]->(person)",
        "MATCH (follower:Person) MATCH (follower)-[:FOLLOWS]->(person:Person)",
    ] {
        let query = format!(
            "{pattern} WHERE person.id <> $skip \
             RETURN person.id AS id, count(follower) AS n ORDER BY id"
        );
        let (rows, strategy) = run_strategy(&mut conn, &query, &[("skip", int(1))]);
        assert_eq!(rows, vec![vec![int(2), int(1)]], "{query}");
        assert_eq!(strategy, "MorselPipeline", "declined the fold: {query}");
    }
}

/// An unshared bare node is a cross product, not part of the pattern: the
/// comma list keeps its meaning (every `Person` pairs with every edge).
#[test]
fn an_unshared_bare_node_stays_a_cross_product() {
    let mut conn = connection();
    graph(&mut conn);
    let (rows, _) = run_strategy(
        &mut conn,
        "MATCH (x:Person), (a:Person)-[:FOLLOWS]->(b:Person) RETURN count(*) AS n",
        &[],
    );
    assert_eq!(
        rows,
        vec![vec![int(5 * 4)]],
        "5 Person x 4 Person-Person edges"
    );
}

/// Properties on the bare node constrain the merged node; two property maps
/// on one node decline the merge and the answer stays right.
#[test]
fn bare_node_properties_constrain_the_merged_node() {
    let mut conn = connection();
    graph(&mut conn);
    let (rows, _) = run_strategy(
        &mut conn,
        "MATCH (person:Person {id: 1}), (follower:Person)-[:FOLLOWS]->(person) \
         RETURN count(follower) AS n",
        &[],
    );
    assert_eq!(rows, vec![vec![int(3)]]);
    let (rows, _) = run_strategy(
        &mut conn,
        "MATCH (person:Person {id: 1}), (follower:Person)-[:FOLLOWS]->(person {id: 1}) \
         RETURN count(follower) AS n",
        &[],
    );
    assert_eq!(rows, vec![vec![int(3)]]);
}

/// The leading clause is merged only when it is exactly one plain bare node:
/// a `WHERE`, a relationship, a second pattern, an unshared node, a clause
/// between the two `MATCH`es and an `OPTIONAL` second clause all keep their
/// own meaning, and the answer is the one-pattern answer where it is the
/// same question.
#[test]
fn consecutive_matches_that_are_not_one_bare_node_keep_their_meaning() {
    let mut conn = connection();
    graph(&mut conn);
    let one = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person) RETURN count(*) AS n";
    let (expected, _) = run_strategy(&mut conn, one, &[]);
    assert_eq!(expected, vec![vec![int(4)]]);
    for query in [
        // a WHERE on the leading clause
        "MATCH (follower:Person) WHERE follower.id > 0 \
         MATCH (follower)-[:FOLLOWS]->(person:Person) RETURN count(*) AS n",
        // a WITH between the clauses
        "MATCH (follower:Person) WITH follower \
         MATCH (follower)-[:FOLLOWS]->(person:Person) RETURN count(*) AS n",
        // an inline WHERE on the leading node
        "MATCH (follower:Person WHERE follower.id > 0) \
         MATCH (follower)-[:FOLLOWS]->(person:Person) RETURN count(*) AS n",
    ] {
        let (rows, _) = run_strategy(&mut conn, query, &[]);
        assert_eq!(rows, expected, "{query}");
    }
    // An unshared leading node is a cross product, as in the comma list.
    let (rows, _) = run_strategy(
        &mut conn,
        "MATCH (x:Person) MATCH (a:Person)-[:FOLLOWS]->(b:Person) RETURN count(*) AS n",
        &[],
    );
    assert_eq!(rows, vec![vec![int(5 * 4)]]);
    // An OPTIONAL second clause keeps null rows for a Person that follows
    // nobody; merging it would drop them.
    let (rows, _) = run_strategy(
        &mut conn,
        "MATCH (follower:Person) OPTIONAL MATCH (follower)-[:FOLLOWS]->(person:Person) \
         RETURN count(*) AS n",
        &[],
    );
    assert_eq!(
        rows,
        vec![vec![int(4 + 2)]],
        "p1 and p5 follow nobody: 4 edges + 2 null rows"
    );
}
