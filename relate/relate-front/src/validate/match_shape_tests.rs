//! `match_shape.rs`'s unit tests, a child of it so they keep its private
//! items in scope.

use super::*;

fn validate(query: &str) -> Result<(), String> {
    crate::validate::parse_and_validate(query, validate_match_shape)
}

fn validate_tree(query: &str) -> Result<(), String> {
    crate::validate::parse_and_validate_tree(query)
}

/// 42I04: `shortestPath()`/`allShortestPaths()` and explicit path modes
/// are MATCH-only (live Neo4j 2026.09).
#[test]
fn shortest_path_and_path_modes_are_rejected_in_create_and_merge() {
    for query in [
        "MATCH (a), (b) MERGE shortestPath((a)-[:T]->(b))",
        "MATCH (a), (b) MERGE allShortestPaths((a)-[:T]->(b))",
        "MATCH (a), (b) CREATE shortestPath((a)-[:T]->(b))",
        "MATCH (a), (b) MERGE TRAIL (a)-[:T]->(b)",
        "MATCH (a), (b) CREATE ACYCLIC (a)-[:T]->(b)",
    ] {
        let err = validate(query).unwrap_err();
        assert!(err.contains("cannot be used in a"), "{query}: {err}");
    }
    // The same shapes stay legal in MATCH.
    assert!(validate("MATCH p = shortestPath((a)-[:T]->(b)) RETURN p").is_ok());
    assert!(validate("MATCH TRAIL (a)-[:T]->(b) RETURN a").is_ok());
}

/// 42N56: relationship properties are not supported inside
/// `shortestPath()`/`allShortestPaths()`.
#[test]
fn shortest_path_relationship_properties_are_rejected() {
    for query in [
        "MATCH (a), (b), shortestPath((a)-[r* {x: 1}]->(b)) RETURN *",
        "MATCH (a), (b), allShortestPaths((a)-[*1..3 {x: 1}]->(b)) RETURN *",
        // An empty map is a written specification too (live-verified:
        // Neo4j answers 42N56 for `-[{}]-` exactly as for `-[{x: 1}]-`).
        "MATCH (a), (b), shortestPath((a)-[{}]->(b)) RETURN *",
    ] {
        let err = validate(query).unwrap_err();
        assert!(err.contains("properties"), "{query}: {err}");
    }
    assert!(validate("MATCH (a), (b), shortestPath((a)-[*]->(b)) RETURN *").is_ok());

    // The expression form carries the same rule (live Neo4j 2026.10.1,
    // `42001` `SyntaxError` for both spellings and the empty map).
    for query in [
        "MATCH (a), (b) RETURN shortestPath((a)-[:T {x: 1}]->(b)) AS p",
        "MATCH (a), (b) RETURN allShortestPaths((a)-[:T*0..1 {x: 1}]->(b)) AS p",
        "MATCH (a), (b) RETURN shortestPath((a)-[{}]->(b)) AS p",
    ] {
        let err = validate_tree(query).unwrap_err();
        assert!(err.contains("properties"), "{query}: {err}");
    }
}

/// 42N40 / 42I08: a `shortestPath()`/`allShortestPaths()` pattern has
/// exactly one relationship, and its lower bound is 0 or 1 (live Neo4j
/// 2026.10.1, `42001` `SyntaxError`).
#[test]
fn shortest_path_function_pattern_shape_is_rejected() {
    for (query, message) in [
        (
            "MATCH p = shortestPath((n)) RETURN p",
            "shortestPath(...) requires a pattern containing a single relationship",
        ),
        (
            "MATCH p = allShortestPaths((n)) RETURN p",
            "allShortestPaths(...) requires a pattern containing a single relationship",
        ),
        (
            "MATCH p = shortestPath((a)--()--(b)) RETURN p",
            "shortestPath(...) requires a pattern containing a single relationship",
        ),
        (
            "MATCH p = allShortestPaths((a)--()--(b)) RETURN p",
            "allShortestPaths(...) requires a pattern containing a single relationship",
        ),
        (
            "MATCH p = shortestPath((a)-[*2..3]->(b)) RETURN p",
            "shortestPath(...) does not support a minimal length different from 0 or 1",
        ),
        (
            "MATCH p = allShortestPaths((a)-[*2..3]->(b)) RETURN p",
            "allShortestPaths(...) does not support a minimal length different from 0 or 1",
        ),
    ] {
        let err = validate(query).unwrap_err();
        assert!(err.contains(message), "{query}: {err}");
    }
    // A zero lower bound and a fixed one-relationship pattern stay legal.
    assert!(validate("MATCH p = shortestPath((a)-[*0..3]->(b)) RETURN p").is_ok());
    assert!(validate("MATCH p = allShortestPaths((a)-[:T]->(b)) RETURN p").is_ok());

    // The expression form carries the same rule (live Neo4j 2026.10.1).
    for (query, message) in [
        (
            "MATCH (a) RETURN shortestPath((a)) AS p",
            "shortestPath(...) requires a pattern containing a single relationship",
        ),
        (
            "MATCH (a) RETURN allShortestPaths((a)) AS p",
            "allShortestPaths(...) requires a pattern containing a single relationship",
        ),
        (
            "MATCH (a), (b), (c) RETURN shortestPath((a)-[:T]-(b)-[:T]-(c)) AS p",
            "shortestPath(...) requires a pattern containing a single relationship",
        ),
        (
            "MATCH (a), (b) RETURN shortestPath((a)-[:T*2..3]-(b)) AS p",
            "shortestPath(...) does not support a minimal length different from 0 or 1",
        ),
    ] {
        let err = validate_tree(query).unwrap_err();
        assert!(err.contains(message), "{query}: {err}");
    }
    assert!(validate_tree("MATCH (a), (b) RETURN shortestPath((a)-[:T*0..3]-(b)) AS p").is_ok());
}

/// 42001: outside a `MATCH` clause both endpoint node patterns of a
/// shortest-path expression must name a variable (live Neo4j 2026.10.1).
#[test]
fn shortest_path_expression_requires_bound_endpoints() {
    for query in [
        "MATCH (bound:A) RETURN length(shortestpath((bound)-[*1..3]-(:B))) AS dist",
        "MATCH (bound:A) WHERE length(shortestpath((bound)-[*1..3]-(:B))) < 3 RETURN bound",
        "MATCH (bound:A) WITH shortestpath((bound)-[*1..3]-(:B)) AS p RETURN length(p)",
    ] {
        let err = validate_tree(query).unwrap_err();
        assert!(
            err.contains("requires bound nodes when not part of a MATCH clause"),
            "{query}: {err}"
        );
    }
    // The all-shortest spelling echoes its own name (live's text).
    let err = validate_tree(
        "MATCH (bound:A) RETURN length(allshortestpaths((bound)-[*1..3]-(:B))) AS dist",
    )
    .unwrap_err();
    assert!(
        err.contains("A allShortestPaths(...) requires bound nodes"),
        "{err}"
    );
    // Both endpoints bound: legal, wherever the expression sits.
    assert!(validate_tree(
        "MATCH (a:A), (b:B) RETURN length(shortestpath((a)-[*1..3]-(b))) AS dist"
    )
    .is_ok());
}

/// 42N59 & 42I21 under REPEATABLE ELEMENTS: variables bound in a prior
/// clause or also bound as a boundary node of the selective path pattern
/// may be shared with sibling path patterns, while newly introduced strict
/// interior variables and sibling-only predicate references stay rejected.
#[test]
fn repeatable_elements_shared_variables_respect_prior_scope_and_boundaries() {
    let selective_selectors = [
        "ANY",
        "ANY 2 PATHS",
        "SHORTEST 1 PATH",
        "SHORTEST 2 PATHS",
        "ALL SHORTEST PATHS",
        "SHORTEST 1 PATH GROUP",
    ];
    let all_selectors = [
        "ALL",
        "ANY",
        "ANY 2 PATHS",
        "SHORTEST 1 PATH",
        "ALL SHORTEST PATHS",
    ];

    for sel in selective_selectors {
        for other in all_selectors {
            // Previously bound `x`: allowed in both orders.
            for query in [
                format!(
                    "MATCH (x) MATCH REPEATABLE ELEMENTS \
                     p1 = {sel} (a)-->{{1, 32}}(x)-->(c), \
                     p2 = {other} (x)-->{{1, 32}}(y)-->(z) \
                     RETURN count(*)"
                ),
                format!(
                    "MATCH (x) MATCH REPEATABLE ELEMENTS \
                     p2 = {other} (x)-->{{1, 32}}(y)-->(z), \
                     p1 = {sel} (a)-->{{1, 32}}(x)-->(c) \
                     RETURN count(*)"
                ),
            ] {
                assert!(validate(&query).is_ok(), "should accept: {query}");
            }

            // Newly introduced strict interior `x`: must stay rejected in both orders.
            for query in [
                format!(
                    "MATCH REPEATABLE ELEMENTS \
                     p1 = {sel} (a)-->{{1, 32}}(x)-->(c), \
                     p2 = {other} (x)-->{{1, 32}}(y)-->(z) \
                     RETURN count(*)"
                ),
                format!(
                    "MATCH REPEATABLE ELEMENTS \
                     p2 = {other} (x)-->{{1, 32}}(y)-->(z), \
                     p1 = {sel} (a)-->{{1, 32}}(x)-->(c) \
                     RETURN count(*)"
                ),
            ] {
                let err = validate(&query).unwrap_err();
                assert!(
                    err.contains("already declared"),
                    "should reject with VariableAlreadyDefined: {query}: {err}"
                );
            }
        }
    }

    // `WITH` advances scope: projected `x` is previously bound; dropped `x` is not.
    assert!(validate(
        "MATCH (n) WITH n AS x MATCH REPEATABLE ELEMENTS \
         p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
         p2 = ALL (x)-->{1, 32}(y)-->(z) RETURN count(*)"
    )
    .is_ok());
    assert!(validate(
        "MATCH (x) WITH 1 AS k MATCH REPEATABLE ELEMENTS \
         p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
         p2 = ALL (x)-->{1, 32}(y)-->(z) RETURN count(*)"
    )
    .unwrap_err()
    .contains("already declared"));

    // Interior node that is ALSO a boundary node of the selective pattern: allowed.
    for query in [
        "MATCH REPEATABLE ELEMENTS \
         p2 = ANY 2 PATHS (x)-->{1, 32}(y)-->(y), \
         p1 = ALL SHORTEST PATHS (a)-->{1, 32}(y)-->(y) RETURN count(*)",
        "MATCH REPEATABLE ELEMENTS \
         (b)-[r3:R1]->(c), \
         ALL SHORTEST (a)((n1)-[r1:R1]->(n2)){1,5}(b)-[r2:R2]->{2,3}(b) RETURN count(*)",
        "MATCH (y) MATCH REPEATABLE ELEMENTS \
         p2 = SHORTEST 1 PATH (x)-->{1, 32}(y)-->(z), \
         p1 = ALL SHORTEST PATHS (a)-->{1, 32}(y)-->(y) RETURN count(*)",
    ] {
        assert!(validate(query).is_ok(), "should accept: {query}");
    }

    // Still rejected when `y` is strictly interior to one of the selective patterns.
    assert!(validate(
        "MATCH REPEATABLE ELEMENTS \
         p2 = ANY 2 PATHS (x)-->{1, 32}(y)-->(z), \
         p1 = ALL SHORTEST PATHS (a)-->{1, 32}(y)-->(y) RETURN count(*)"
    )
    .unwrap_err()
    .contains("already declared"));

    // Leading QPP: the node after a leading QPP is interior unless it is the last element.
    assert!(validate(
        "MATCH REPEATABLE ELEMENTS \
         ALL SHORTEST (()-[:R]->()){1,3}(x)-[:R]->(c), (x)-->(y) RETURN count(*)"
    )
    .unwrap_err()
    .contains("already declared"));
    assert!(validate(
        "MATCH REPEATABLE ELEMENTS \
         ALL SHORTEST (()-[:R]->()){1,3}(b), (b)-->(y) RETURN count(*)"
    )
    .is_ok());

    // 42I21: group WHERE may reference a variable bound in a prior clause
    // or declared by the selective pattern itself, even if also in a sibling.
    assert!(validate(
        "MATCH (a)-[:R]->(e) MATCH REPEATABLE ELEMENTS \
         (a)--(b), ALL SHORTEST ((b)--{2,3}(c)--{,2}(d) WHERE c.p = a.p) RETURN *"
    )
    .is_ok());
    assert!(validate(
        "MATCH REPEATABLE ELEMENTS \
         (a)--(b), ALL SHORTEST ((b)-[r2]->{2,3}(c) WHERE b.p = 1) RETURN *"
    )
    .is_ok());
    assert!(validate(
        "MATCH REPEATABLE ELEMENTS \
         (a)--(b), ALL SHORTEST ((b)-[r2]->{2,3}(c) WHERE b.p = a.p) RETURN *"
    )
    .unwrap_err()
    .contains("not allowed to reference `a`"));
}

/// 42N59 & 42I21 inside nested bodies: `EXISTS`/`COUNT`/`COLLECT`, `CALL`,
/// `NEXT`, `WHEN`/`ELSE`, `UNION`, and comprehension binders must all see the
/// enclosing scope accurately rather than starting from an empty scope.
#[test]
fn repeatable_elements_respects_enclosing_scope_in_nested_bodies() {
    // EXISTS / COUNT / COLLECT: outer `x` is previously bound (both 42N59 and 42I21).
    for query in [
        "MATCH (x) WHERE EXISTS { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) \
         } RETURN x",
        "MATCH (a) WHERE EXISTS { \
             MATCH REPEATABLE ELEMENTS \
                 (a)--(b), \
                 ALL SHORTEST ((b)--{2,3}(c)--{,2}(d) WHERE c.p = a.p) \
             RETURN c \
         } RETURN a",
        "MATCH (x) RETURN COUNT { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) \
         } AS n",
        "MATCH (x) RETURN COLLECT { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = SHORTEST 1 PATH (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN c \
         } AS cs",
        // Comprehension binder `x` is in scope inside a nested COUNT subquery.
        "MATCH (n) RETURN [x IN [n] | COUNT { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) \
         }] AS counts",
    ] {
        assert!(validate_tree(query).is_ok(), "should accept: {query}");
    }

    // Unbound `w` inside EXISTS / COUNT / COLLECT stays rejected.
    for query in [
        "MATCH (x) WHERE EXISTS { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY (a)-->{1, 32}(w)-->(c), \
                 p2 = ALL (w)-->{1, 32}(y)-->(z) \
             RETURN count(*) \
         } RETURN x",
        "MATCH (x) RETURN COUNT { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY (a)-->{1, 32}(w)-->(c), \
                 p2 = ALL (w)-->{1, 32}(y)-->(z) \
             RETURN count(*) \
         } AS n",
        "MATCH (x) RETURN COLLECT { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY (a)-->{1, 32}(w)-->(c), \
                 p2 = ALL (w)-->{1, 32}(y)-->(z) \
             RETURN c \
         } AS cs",
    ] {
        let err = validate_tree(query).unwrap_err();
        assert!(err.contains("already declared"), "{query}: {err}");
    }

    // CALL (x), CALL (*), and naked CALL { WITH x ... }: imported `x` is in scope.
    for query in [
        "MATCH (x) CALL (x) { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) AS c \
         } RETURN c",
        // Scope-clause import `x` stays visible even after a local `WITH`.
        "MATCH (x) CALL (x) { \
             WITH 1 AS k \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) AS c \
         } RETURN c",
        "MATCH (x) CALL (*) { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) AS c \
         } RETURN c",
        "MATCH (x) CALL { \
             WITH x \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) AS c \
         } RETURN c",
    ] {
        assert!(validate_tree(query).is_ok(), "should accept: {query}");
    }

    // CALL () and naked CALL without importing WITH do NOT import outer `x`.
    for query in [
        "MATCH (x) CALL () { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) AS c \
         } RETURN c",
        "MATCH (x) CALL { \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
                 p2 = ALL (x)-->{1, 32}(y)-->(z) \
             RETURN count(*) AS c \
         } RETURN c",
    ] {
        let err = validate_tree(query).unwrap_err();
        assert!(err.contains("already declared"), "{query}: {err}");
    }

    // NEXT carries projected stage exports forward and drops unprojected names.
    for query in [
        "MATCH (x) RETURN x \
         NEXT \
         MATCH REPEATABLE ELEMENTS \
             p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
             p2 = ALL (x)-->{1, 32}(y)-->(z) \
         RETURN count(*)",
        "MATCH (n) RETURN n AS x \
         NEXT \
         MATCH REPEATABLE ELEMENTS \
             p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
             p2 = ALL (x)-->{1, 32}(y)-->(z) \
         RETURN count(*)",
    ] {
        assert!(validate_tree(query).is_ok(), "should accept: {query}");
    }
    let err = validate_tree(
        "MATCH (x) RETURN 1 AS k \
         NEXT \
         MATCH REPEATABLE ELEMENTS \
             p1 = ANY 2 PATHS (a)-->{1, 32}(x)-->(c), \
             p2 = ALL (x)-->{1, 32}(y)-->(z) \
         RETURN count(*)",
    )
    .unwrap_err();
    assert!(err.contains("already declared"), "{err}");

    // WHEN / THEN / ELSE branches inherit the enclosing scope.
    assert!(validate_tree(
        "MATCH (x) CALL (x) { \
             WHEN true THEN { \
                 MATCH REPEATABLE ELEMENTS \
                     p1 = ANY (a)-->{1, 32}(x)-->(c), \
                     p2 = ALL (x)-->{1, 32}(y)-->(z) \
                 RETURN count(*) AS c \
             } \
             ELSE { \
                 MATCH REPEATABLE ELEMENTS \
                     p1 = ANY (a)-->{1, 32}(x)-->(c), \
                     p2 = ALL (x)-->{1, 32}(y)-->(z) \
                 RETURN count(*) AS c \
             } \
         } RETURN c"
    )
    .is_ok());
    let err = validate_tree(
        "MATCH (x) CALL (x) { \
             WHEN true THEN { RETURN 1 AS c } \
             ELSE { \
                 MATCH REPEATABLE ELEMENTS \
                     p1 = ANY (a)-->{1, 32}(w)-->(c), \
                     p2 = ALL (w)-->{1, 32}(y)-->(z) \
                 RETURN count(*) AS c \
             } \
         } RETURN c",
    )
    .unwrap_err();
    assert!(err.contains("already declared"), "{err}");

    // UNION arms are isolated: a variable bound in arm 1 is NOT in scope in arm 2.
    let err = validate_tree(
        "MATCH (x) RETURN count(*) AS c \
         UNION \
         MATCH REPEATABLE ELEMENTS \
             p1 = ANY (a)-->{1, 32}(x)-->(c), \
             p2 = ALL (x)-->{1, 32}(y)-->(z) \
         RETURN count(*) AS c",
    )
    .unwrap_err();
    assert!(err.contains("already declared"), "{err}");
}
