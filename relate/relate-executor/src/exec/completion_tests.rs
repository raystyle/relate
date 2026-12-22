//! The completion policy (`completion::Completion`): a `WHERE` filters
//! complete matches only, so a predicate error raised on a candidate the
//! walk later abandons never surfaces, while an error on a row that
//! completes the pattern still raises — over the classic walker, the GPM
//! walk, the scan-predicate gate, and the specialized rungs that hand
//! their error back to the walker.

use relate_core::{Error, Result};

use super::completion::{Admission, Completion};
use super::kernels::with_kernels_disabled;
use super::ladder_facts::walker_rejudges;
use super::predicate_spec::{take_spec_gates, with_spec_disabled};
use super::statement_errors::{ends_the_statement, predicate_error_defers};
use super::test_support::{count_of, exec_autocommit, int_cell, patterns, try_exec_cypher};
use crate::graph::Graph;

fn graph(create: &str) -> Graph {
    let g = Graph::default();
    exec_autocommit(&g, create).unwrap();
    g
}

/// A lone movie whose `released` overflows on `+ 1`, never a sequel's
/// start, beside one sequel pair: the defect's own graph.
fn sequel_graph() -> Graph {
    graph(
        "CREATE (:Movie {released: 9223372036854775807, k: 0}), \
         (:Movie {released: 1, k: 1})-[:SEQUEL_OF]->(:Movie {released: 2, k: 2})",
    )
}

fn count(g: &Graph, query: &str) -> i64 {
    count_of(&try_exec_cypher(g, query).unwrap_or_else(|e| panic!("{query}: {e}")))
}

fn raises(g: &Graph, query: &str, needle: &str) {
    match try_exec_cypher(g, query) {
        Ok(result) => panic!("{query}: expected {needle:?}, got rows {:?}", result.rows),
        Err(error) => assert!(
            error.to_string().contains(needle),
            "{query}: expected {needle:?}, got {error}"
        ),
    }
}

/// Every engine configuration a clause can run under: the kernels on and
/// off, the scan gate on and off.
fn each_engine(mut check: impl FnMut()) {
    check();
    with_kernels_disabled(&mut check);
    with_spec_disabled(&mut check);
    with_kernels_disabled(|| with_spec_disabled(&mut check));
}

#[test]
fn a_partial_bind_defers_an_error_and_a_complete_one_raises_it() {
    let error = || -> Result<bool> { Err(Error::type_error("integer out of range")) };
    assert_eq!(Completion::Partial.admit(error()), Ok(Admission::Deferred));
    assert!(Completion::Partial.verdict(error()).unwrap());
    assert!(Completion::Complete.admit(error()).is_err());
    assert!(Completion::Complete.verdict(error()).is_err());
    // A verdict is never changed: false prunes and true admits at either
    // point.
    for completion in [Completion::Partial, Completion::Complete] {
        assert_eq!(completion.admit(Ok(false)), Ok(Admission::Rejects));
        assert_eq!(completion.admit(Ok(true)), Ok(Admission::Holds));
        assert!(!completion.verdict(Ok(false)).unwrap());
        assert!(completion.verdict(Ok(true)).unwrap());
    }
    assert!(Admission::Holds.holds() && Admission::Deferred.holds());
    assert!(!Admission::Rejects.holds());
    assert_eq!(Completion::Complete.and(true), Completion::Complete);
    assert_eq!(Completion::Complete.and(false), Completion::Partial);
    assert_eq!(Completion::Partial.and(true), Completion::Partial);
}

#[test]
fn only_statement_level_failures_end_the_statement() {
    for fatal in [
        Error::cancelled(),
        Error::capacity_expression(2, 1),
        Error::resource_limit("workspace", 1, true),
    ] {
        assert!(ends_the_statement(&fatal), "{fatal:?}");
    }
    for shape in [
        Error::ty("pattern properties must be a map"),
        Error::Semantic("x".into()),
        Error::Conflict,
    ] {
        assert!(!ends_the_statement(&shape), "{shape:?}");
    }
}

/// Only an error a predicate raises over a candidate's values defers: a
/// value-class failure does, located or not, while a statement-level,
/// store or engine failure stands.
#[test]
fn only_a_predicate_value_error_defers() {
    for value in [
        Error::type_error("integer out of range"),
        Error::ty("expected a number"),
        Error::point_requires_a_map(),
        Error::semantic("normalize() requires an argument"),
        Error::argument_error("InvalidInputValue"),
        Error::Execution("x".into()),
    ] {
        assert!(predicate_error_defers(&value), "{value:?}");
        let located = value.at(relate_model::Span::new(0, 1));
        assert!(predicate_error_defers(&located), "{located:?}");
    }
    for standing in [
        Error::cancelled(),
        Error::capacity_expression(2, 1),
        Error::resource_limit("workspace", 1, true),
        Error::Conflict,
        Error::Storage("x".into()),
        Error::Io("x".into()),
        Error::Internal("x".into()),
        Error::ParameterMissing("p".into()),
    ] {
        assert!(!predicate_error_defers(&standing), "{standing:?}");
    }
}

#[test]
fn an_error_that_ends_the_statement_is_never_deferred() {
    assert_eq!(
        Completion::Partial.admit(Err(Error::Cancelled)),
        Err(Error::Cancelled)
    );
    assert!(matches!(
        Completion::Partial.verdict(Err(Error::Cancelled)),
        Err(Error::Cancelled)
    ));
    let hop = patterns("MATCH (a)-[:R]->(b) RETURN a");
    let comma = patterns("MATCH (a), (b) RETURN a");
    let qpp = patterns("MATCH (()-[:R]->()){1,2} RETURN 1");
    let lone = patterns("MATCH (a) RETURN a");
    let overflow = Error::type_error("integer out of range");
    assert!(walker_rejudges(&hop, &overflow));
    assert!(walker_rejudges(&comma, &overflow));
    assert!(walker_rejudges(&qpp, &overflow));
    assert!(!walker_rejudges(&hop, &Error::Cancelled));
    assert!(!walker_rejudges(&comma, &Error::Cancelled));
    // A single-node single-pattern clause's every binding completes it: its error stands.
    assert!(!walker_rejudges(&lone, &overflow));
}

#[test]
fn a_predicate_on_a_node_that_never_completes_the_pattern_does_not_raise() {
    let g = sequel_graph();
    each_engine(|| {
        for query in [
            "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
            "MATCH (n2:Movie)<-[:SEQUEL_OF]-(n1:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
            "MATCH (n1:Movie WHERE n1.released + 1 > 0)-[:SEQUEL_OF]->(n2:Movie) RETURN count(*) AS c",
            "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie WHERE n2.released + 1 > 0) RETURN count(*) AS c",
            "MATCH (n1:Movie)-[:SEQUEL_OF*1..1]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
            "MATCH (n1:Movie) (()-[:SEQUEL_OF]->()){1,1} (n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
        ] {
            assert_eq!(count(&g, query), 1, "{query}");
        }
        let rows = try_exec_cypher(
            &g,
            "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN n2.k AS k",
        )
        .unwrap()
        .rows;
        let ks: Vec<_> = rows.iter().map(|row| int_cell(&row[0])).collect();
        assert_eq!(ks, [Some(2)]);
    });
}

#[test]
fn a_predicate_error_on_a_completing_row_still_raises() {
    let g = sequel_graph();
    each_engine(|| {
        raises(
            &g,
            "MATCH (n1:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
            "integer out of range",
        );
    });
    let matched = graph(
        "CREATE (:Movie {released: 9223372036854775807})-[:SEQUEL_OF]->(:Movie {released: 1})",
    );
    each_engine(|| {
        for query in [
            "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN count(*) AS c",
            "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) WHERE n1.released + 1 > 0 RETURN n2.released AS r",
            "MATCH (n1:Movie WHERE n1.released + 1 > 0)-[:SEQUEL_OF]->(n2:Movie) RETURN count(*) AS c",
        ] {
            raises(&matched, query, "integer out of range");
        }
    });
}

/// The scan gate (predicate_spec) defers a raising predicate before the
/// path completes, and the completion filter re-raises it on a row that
/// completes: the gate still runs (its fast path is kept) and agrees with
/// the generic walk.
#[test]
fn the_scan_gate_defers_before_completion_and_agrees_with_the_generic_walk() {
    let g = graph(
        "CREATE (:Movie {s: 'garbage'}), \
         (:Movie {s: '2001-01-01'})-[:SEQUEL_OF]->(:Movie {s: '2002-01-01'})",
    );
    let query = "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) \
                 WHERE date(n1.s) > date('2000-01-01') RETURN count(*) AS c";
    with_kernels_disabled(|| {
        let _ = take_spec_gates();
        assert_eq!(count(&g, query), 1);
        assert!(take_spec_gates() > 0, "the scan gate must still run");
        assert_eq!(with_spec_disabled(|| count(&g, query)), 1);
    });
    let matched = graph("CREATE (:Movie {s: 'garbage'})-[:SEQUEL_OF]->(:Movie {s: '2002-01-01'})");
    each_engine(|| raises(&matched, query, "cannot be parsed"));
}

/// Division by zero, overflow and raising functions on the start node,
/// a middle node and a relationship of a two-hop pattern: each is judged
/// only on rows that complete the pattern.
#[test]
fn errors_on_every_element_of_a_multi_hop_pattern_wait_for_completion() {
    // (0)-[w:MAX]->(1:Other) never completes a Movie chain; (2)->(3)->(4)
    // does, with rel weights 1.
    let g = graph(
        "CREATE (:Movie {v: 9223372036854775807, z: 0, s: 'x'})-[:SEQUEL_OF {w: 9223372036854775807}]->(:Other), \
         (a:Movie {v: 1, z: 1, s: '2001-01-01'})-[:SEQUEL_OF {w: 1}]->(b:Movie {v: 2, z: 1, s: '2002-01-01'}) \
         -[:SEQUEL_OF {w: 1}]->(:Movie {v: 3, z: 1, s: '2003-01-01'}), \
         (b)-[:SEQUEL_OF {w: 9223372036854775807}]->(:Dead {v: 9223372036854775807, z: 0})",
    );
    let chain = "MATCH (a:Movie)-[r1:SEQUEL_OF]->(b:Movie)-[r2:SEQUEL_OF]->(c:Movie) WHERE";
    each_engine(|| {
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
            assert_eq!(
                count(&g, &format!("{chain} {predicate} RETURN count(*) AS c")),
                1,
                "{predicate}"
            );
        }
    });
}

/// A non-finite coordinate raises in `point()`; on a node no match
/// completes it never surfaces, on a completing one it does.
#[test]
fn a_point_over_a_non_finite_rating_waits_for_completion() {
    let g = graph(
        "CREATE (:Movie {rating: 0.0 / 0.0}), (:Movie {rating: 1.0 / 0.0}), \
         (:Movie {rating: 1.5})-[:SEQUEL_OF]->(:Movie {rating: 2.5})",
    );
    let pair = "MATCH (n1:Movie)-[:SEQUEL_OF]->(n2:Movie) \
                WHERE point({x: n1.rating, y: 0}).x > 0 RETURN count(*) AS c";
    each_engine(|| {
        assert_eq!(count(&g, pair), 1);
        raises(
            &g,
            "MATCH (n1:Movie) WHERE point({x: n1.rating, y: 0}).x > 0 RETURN count(*) AS c",
            "point",
        );
    });
}

/// A comma list's earlier pattern completes its own path, not the
/// clause's match: its raising conjunct waits for the clause.
#[test]
fn an_earlier_comma_pattern_defers_to_the_clause() {
    let g = graph(
        "CREATE (:A {v: 9223372036854775807})-[:R]->(:B {k: 1}), \
         (:A {v: 1})-[:R]->(b:B {k: 2})<-[:S]-(:C {v: 1})",
    );
    each_engine(|| {
        for query in [
            "MATCH (a:A)-[:R]->(b:B), (c:C)-[:S]->(b) WHERE a.v + 1 > 0 RETURN count(*) AS c",
            "MATCH (c:C)-[:S]->(b:B), (a:A)-[:R]->(b) WHERE a.v + 1 > 0 RETURN count(*) AS c",
        ] {
            assert_eq!(count(&g, query), 1, "{query}");
        }
        // Two unconnected patterns: every `a` completes the clause.
        raises(
            &g,
            "MATCH (a:A), (c:C) WHERE a.v + 1 > 0 RETURN count(*) AS c",
            "integer out of range",
        );
    });
}

/// A single-node comma pattern's inline `WHERE` completes its own path,
/// not the clause's match: it waits for the clause, so the overflowing
/// node no `:C` joins never raises, and one a `:C` joins does. The node
/// is unlabeled: a labeled node's self-contained inline `WHERE` is
/// hoisted into the clause's `WHERE` at planning, and the walker reads
/// only an unhoisted one at the node's bind.
#[test]
fn an_inline_where_on_an_earlier_comma_node_defers_to_the_clause() {
    let query = "MATCH (a WHERE a.v + 1 > 0), (c:C {k: a.v}) RETURN a.v AS v";
    let g = graph("CREATE ({v: 9223372036854775807}), ({v: 1}), (:C {k: 1})");
    each_engine(|| {
        let rows = try_exec_cypher(&g, query)
            .unwrap_or_else(|e| panic!("{query}: {e}"))
            .rows;
        let vs: Vec<_> = rows.iter().map(|row| int_cell(&row[0])).collect();
        assert_eq!(vs, [Some(1)], "{query}");
    });
    let completing = graph("CREATE ({v: 9223372036854775807}), (:C {k: 9223372036854775807})");
    each_engine(|| raises(&completing, query, "integer out of range"));
}

/// The relationship id-range scan serves a comma list's first pattern
/// (unlabeled endpoints, an `id(r)` bound): it binds that whole path, yet
/// the clause still waits on the second pattern, so the scan's raising
/// conjunct on an `a` whose `b` no `c` joins never surfaces.
#[test]
fn a_rel_id_scan_comma_pattern_defers_to_the_clause() {
    let g = graph(
        "CREATE ({v: 9223372036854775807})-[:R]->({k: 1}), \
         ({v: 1})-[:R]->(b {k: 2})<-[:S]-(:C {v: 1})",
    );
    let query = "MATCH (a)-[r]->(b), (c:C {v: b.k - 1}) WHERE id(r) >= 0 AND a.v + 1 > 0 \
                 RETURN count(*) AS c";
    each_engine(|| assert_eq!(count(&g, query), 2, "{query}"));
    let matched = graph("CREATE ({v: 9223372036854775807})-[:R]->({k: 1}), (:C {v: 0})");
    each_engine(|| raises(&matched, query, "integer out of range"));
}

/// The junction split joins a fixed leg to a var-length one: either leg's
/// finished path is still a partial match of the clause, so a raising
/// conjunct on a fixed-leg start that joins nothing never surfaces.
#[test]
fn a_junction_split_leg_defers_to_the_joined_row() {
    let g = graph(
        "CREATE (:A {v: 9223372036854775807})-[:R]->(:B), \
         (:A {v: 1})-[:R]->(:B)-[:S]->(:C {k: 2})",
    );
    let query = "MATCH (a:A)-[:R]->(b:B)-[:S*1..2]->(c:C) WHERE a.v + 1 > 0 RETURN c.k AS c";
    super::join::with_hash_join_forced(|| {
        let _ = super::join::take_hash_join_engagements();
        assert_eq!(count(&g, query), 2);
        assert!(
            super::join::take_hash_join_engagements() >= 1,
            "the junction split engaged"
        );
    });
    let matched = graph("CREATE (:A {v: 9223372036854775807})-[:R]->(:B)-[:S]->(:C {k: 2})");
    super::join::with_hash_join_forced(|| raises(&matched, query, "integer out of range"));
}

/// A junction split over a clause with no `WHERE` still decides the inline
/// predicate a leg deferred: the joined row re-runs it, so a write clause
/// with no reduce tail raises on a completing row instead of writing it,
/// and an overflowing end the fixed leg never reaches raises nothing.
#[test]
fn a_junction_split_without_a_where_decides_a_deferred_inline_predicate() {
    let query = "MATCH (a:A)-[:R]->(b:B)-[:S*1..2]->(c:C WHERE c.k + 1 > 0) CREATE (c)-[:X]->(:Y)";
    let ys = "MATCH (y:Y) RETURN count(*) AS c";
    let g = graph(
        "CREATE (:B)-[:S]->(:C {k: 9223372036854775807}), \
         (:A)-[:R]->(:B)-[:S]->(:C {k: 2})",
    );
    super::join::with_hash_join_forced(|| {
        let _ = super::join::take_hash_join_engagements();
        exec_autocommit(&g, query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert!(
            super::join::take_hash_join_engagements() >= 1,
            "the junction split engaged"
        );
    });
    assert_eq!(count(&g, ys), 1);
    let matched = graph("CREATE (:A)-[:R]->(:B)-[:S]->(:C {k: 9223372036854775807})");
    super::join::with_hash_join_forced(|| {
        let Err(error) = exec_autocommit(&matched, query) else {
            panic!("{query}: a completing row raises");
        };
        assert!(
            error.to_string().contains("integer out of range"),
            "{error}"
        );
    });
    assert_eq!(count(&matched, ys), 0);
}
