//! MATCH-shape validation (V1 harness wave): the CIP-73 path-selector,
//! REPEATABLE ELEMENTS, quantified-path-pattern, LIMIT/SKIP, subquery-body,
//! CREATE self-reference and CIP-60 match-mode-position shapes Neo4j
//! 2026 rejects at compile time.
//!
//! One test per newly rejected shape, beside the other engine-level
//! validation suites. Each test also pins the allowed neighbouring form so
//! the rule cannot widen silently.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_rejected, err_text, run, scalar_one};
use relate::Value;

// ---- 42N42: a named parenthesized group needs a selective path search ----

#[test]
fn named_parenthesized_group_requires_a_selective_path_search() {
    let mut conn = connection();
    // Non-selective (ALL, or the implicit selector): sub-path assignment is
    // not supported.
    for query in [
        "MATCH ALL (p = ()-->*()) RETURN *",
        "MATCH (p = ()-->()) RETURN *",
        "MATCH ALL (p = (a)-->*(b) WHERE a.p > b.p) RETURN *",
    ] {
        assert_rejected(&mut conn, query, "UnsupportedSubPathBinding");
    }
    // A selective search accepts the named group, and so does an unnamed
    // group under ALL.
    run(&mut conn, "MATCH ANY (p = (:A)-->+(:B)) RETURN p");
    run(&mut conn, "MATCH ALL ((:A)-->+(:B)) RETURN 1");
}

// ---- 42N34: no path variable bound inside a quantified path pattern ----

#[test]
fn path_variable_cannot_be_bound_in_a_quantified_path_pattern() {
    let mut conn = connection();
    for selector in [
        "ANY SHORTEST",
        "SHORTEST 1",
        "ALL SHORTEST",
        "SHORTEST 1 GROUP",
        "ANY 1",
    ] {
        let query = format!("MATCH {selector} (p = (:A)--(:B))+ RETURN *");
        assert_rejected(&mut conn, &query, "path cannot be bound in a quantified");
    }
    // The plain named-QPP form is the CIP-28/CIP-40 stretch extension
    // (documented as a GPM feature current Neo4j omits); the ratchet pins it.
    run(&mut conn, "MATCH (p = (:A)--(:B))+ RETURN *");
}

// ---- 42N59: path and sub-path variables may not share a name ----

#[test]
fn path_and_subpath_variable_may_not_share_a_name() {
    let mut conn = connection();
    for query in [
        "MATCH p = ANY SHORTEST (p = (:A)-->+(:B)) RETURN p",
        "MATCH p = SHORTEST 1 (p = (:A)-->+(:B)) RETURN p",
        "MATCH p = ALL SHORTEST (p = (:A)-->+(:B)) RETURN p",
        "MATCH p = SHORTEST 1 GROUP (p = (:A)-->+(:B)) RETURN p",
        "MATCH p = ANY 1 (p = (:A)-->+(:B)) RETURN p",
    ] {
        assert_rejected(&mut conn, query, "VariableAlreadyDefined");
    }
    // Distinct names bind the same path value.
    run(&mut conn, "CREATE (:A)-[:R]->()-[:R]->(:B)");
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH p = ANY SHORTEST (q = (:A)-->+(:B)) RETURN p = q AS same"
        ),
        Value::Bool(true)
    );
}

// ---- 42I21: group WHERE may not read the enclosing path variable ----

#[test]
fn group_where_may_not_reference_the_enclosing_path_variable() {
    let mut conn = connection();
    for query in [
        "MATCH p = ((:A)-->+(:B) WHERE length(p) % 2 <> 0) RETURN p",
        "MATCH p = ALL SHORTEST ((:A)-->+(:B) WHERE length(p) % 2 <> 0) RETURN p",
    ] {
        assert_rejected(&mut conn, query, "not allowed to reference `p`");
    }
    // A predicate that does not read the path variable is legal, and so is a
    // group reading its *own* sub-path name.
    run(&mut conn, "MATCH p = ((:A)-->+(:B) WHERE 1 = 1) RETURN p");
    run(
        &mut conn,
        "MATCH ANY SHORTEST (q = (:A)-->+(:B) WHERE length(q) > 0) RETURN 1",
    );
}

// ---- 42I21: REPEATABLE ELEMENTS, sibling path-pattern reference ----

#[test]
fn repeatable_elements_group_where_may_not_reference_a_sibling_path() {
    let mut conn = connection();
    assert_rejected(
        &mut conn,
        "MATCH REPEATABLE ELEMENTS \
         p1 = (x)-->{,10}(y)-->{,10}(z), \
         p2 = ALL SHORTEST ((a)-->{,10}(b)-->{,10}(c) WHERE b.p = x.p) \
         RETURN count(*) AS result",
        "not allowed to reference `x`",
    );
    // The non-selective sibling form is not a selective path pattern, so the
    // rule does not fire.
    run(
        &mut conn,
        "MATCH REPEATABLE ELEMENTS \
         p1 = (x)-->{,10}(y)-->{,10}(z), \
         p2 = ((a)-->{,10}(b)-->{,10}(c) WHERE b.p = x.p) \
         RETURN count(*) AS result",
    );
}

// ---- 42N59: REPEATABLE ELEMENTS, strict interior variable reuse ----

#[test]
fn repeatable_elements_rejects_redeclared_interior_variable() {
    let mut conn = connection();
    // The interior node `b` of the selective path may not be redeclared by
    // another path pattern of the same graph pattern.
    for query in [
        "MATCH REPEATABLE ELEMENTS \
         ALL SHORTEST (:A)-[:R]-{2,3}(b)-[:R]-{1,2}(c:C), (x)--(b)--(:C) \
         RETURN count(*) AS result",
        "MATCH REPEATABLE ELEMENTS \
         ANY SHORTEST (:A)-[:R]-{2,3}(b)-[:R]-{1,2}(c:C), \
         ANY SHORTEST (b)-[:R]-{1,2}(y)-[:R]-{1,2}(z) \
         RETURN count(*) AS result",
    ] {
        assert_rejected(&mut conn, query, "VariableAlreadyDefined");
    }
    // An endpoint (exterior) variable may be reused.
    run(
        &mut conn,
        "MATCH REPEATABLE ELEMENTS \
         ALL SHORTEST (:A)-[:R]-{2,3}(b)-[:R]-{1,2}(c:C), (c)--(:X) \
         RETURN 1",
    );
    // A variable bound in a prior clause may be reused in the interior of a
    // selective path pattern across sibling patterns (both orders, EXPLAIN + execution).
    run(
        &mut conn,
        "CREATE (a:N {id: 1})-[:R]->(x:N {id: 2})-[:R]->(c:N {id: 3}), \
                (x)-[:R]->(y:N {id: 4})-[:R]->(z:N {id: 5}), \
                (x)-[:R]->(x)",
    );
    for query in [
        "MATCH (x:N {id: 2}) MATCH REPEATABLE ELEMENTS \
         p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 3}(x)-->(c:N {id: 3}), \
         p2 = ALL (x)-->{1, 2}(y:N {id: 4})-->(z:N {id: 5}) \
         RETURN count(*)",
        "MATCH (x:N {id: 2}) MATCH REPEATABLE ELEMENTS \
         p2 = ALL (x)-->{1, 2}(y:N {id: 4})-->(z:N {id: 5}), \
         p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 3}(x)-->(c:N {id: 3}) \
         RETURN count(*)",
        "MATCH (x:N {id: 2}) MATCH REPEATABLE ELEMENTS \
         p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 3}(x)-->(c:N {id: 3}), \
         p2 = ANY 2 PATHS (x)-->{1, 2}(y:N {id: 4})-->(z:N {id: 5}) \
         RETURN count(*)",
        "MATCH (x:N {id: 2}) MATCH REPEATABLE ELEMENTS \
         p2 = ANY 2 PATHS (x)-->{1, 2}(y:N {id: 4})-->(z:N {id: 5}), \
         p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 3}(x)-->(c:N {id: 3}) \
         RETURN count(*)",
    ] {
        run(&mut conn, &format!("EXPLAIN {query}"));
        assert_eq!(scalar_one(&mut conn, query), Value::Int(4), "{query}");
    }
    // An interior node that is also a boundary node of the selective pattern
    // may be shared with sibling patterns without a prior binding.
    let boundary_shared = "MATCH REPEATABLE ELEMENTS \
         p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 2}(y:N {id: 2})-->(y), \
         p2 = ANY 2 PATHS (x:N {id: 2})-->{1, 2}(y)-->(y) \
         RETURN count(*)";
    run(&mut conn, &format!("EXPLAIN {boundary_shared}"));
    assert_eq!(scalar_one(&mut conn, boundary_shared), Value::Int(4));

    // Variables bound outside EXISTS / CALL (x) / NEXT are recognized as
    // previously bound inside nested REPEATABLE ELEMENTS bodies.
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (x:N {id: 2}) \
             WHERE EXISTS { \
                 MATCH REPEATABLE ELEMENTS \
                     p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 3}(x)-->(c:N {id: 3}), \
                     p2 = ALL (x)-->{1, 2}(y:N {id: 4})-->(z:N {id: 5}) \
                 RETURN count(*) \
             } \
             RETURN x.id"
        ),
        Value::Int(2)
    );
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (x:N {id: 2}) \
             CALL (x) { \
                 MATCH REPEATABLE ELEMENTS \
                     p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 3}(x)-->(c:N {id: 3}), \
                     p2 = ALL (x)-->{1, 2}(y:N {id: 4})-->(z:N {id: 5}) \
                 RETURN count(*) AS c \
             } \
             RETURN c"
        ),
        Value::Int(4)
    );
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (x:N {id: 2}) RETURN x \
             NEXT \
             MATCH REPEATABLE ELEMENTS \
                 p1 = ANY 2 PATHS (a:N {id: 1})-->{1, 3}(x)-->(c:N {id: 3}), \
                 p2 = ALL (x)-->{1, 2}(y:N {id: 4})-->(z:N {id: 5}) \
             RETURN count(*)"
        ),
        Value::Int(4)
    );
}

// ---- 42N28: no graph patterns in LIMIT / SKIP ----

#[test]
fn limit_and_skip_reject_graph_patterns() {
    let mut conn = connection();
    assert_rejected(
        &mut conn,
        "MATCH (p:Person) RETURN p.name AS name LIMIT size([(a)-->(b) | b.age])",
        "statically inferrable",
    );
    assert_rejected(
        &mut conn,
        "MATCH (p:Person) RETURN p.name AS name \
         SKIP reduce(sum=0, x IN [(a)-->(b) | b.age] | sum + x)",
        "statically inferrable",
    );
    run(&mut conn, "MATCH (p:Person) RETURN p.name AS name LIMIT 2");
}

// ---- 42N71: an only-USE statement body is incomplete ----

#[test]
fn use_only_statement_body_is_incomplete() {
    let mut conn = connection();
    for query in [
        "USE neo4j",
        "RETURN EXISTS { USE neo4j }",
        "RETURN EXISTS { USE neo4j UNION USE neo4j }",
        "RETURN COUNT { USE neo4j }",
        "CALL { USE neo4j } RETURN 1",
    ] {
        assert_rejected(&mut conn, query, "incomplete query");
    }
    // A leading USE is legal once a concluding clause follows.
    run(&mut conn, "RETURN EXISTS { USE neo4j RETURN 1 }");
}

// ---- 42I58: CREATE self-reference ----

#[test]
fn create_self_reference_is_rejected() {
    let mut conn = connection();
    for query in [
        "CREATE (a)-[r:R]->(b {prop: EXISTS { (a)-[r2]->(c) }})",
        "CREATE (a), (b {prop: EXISTS { (a)-[r2]->(c) }})",
        "CREATE (a)-[r:R]->(b {prop: CASE WHEN true THEN EXISTS { (a)-[r2]->(c) } END})",
        "CREATE (a)-[r:R]->(b {prop: EXISTS { (c) WHERE EXISTS { (c)<-[r2]-(a) }}})",
        // A CALL body's UNION arm reads the created entity too.
        "CREATE (a), (b {prop: EXISTS { CALL { MATCH (z) RETURN z UNION MATCH (a) RETURN a AS z } RETURN z }})",
        // A plain property read is the same 42I58 reference (Cypher 25).
        "CREATE (a {num: 0}), ({num: a.num})",
        "CREATE (a {prop: 7})-[r:R {prop: a.prop}]->(b)",
        "CREATE (a {prop: 7})-[r:R]->(b {prop: labels(a)})",
    ] {
        assert_rejected(&mut conn, query, "cannot be created and referenced");
    }
    // A comprehension binder shadows the created name.
    run(&mut conn, "CREATE (n {prop: true IN [n IN [false] | n]})");
    // A name created by an earlier clause is an existing entity.
    run(&mut conn, "CREATE (a {prop: 7}) CREATE (b {prop: a.prop})");
}

// ---- 22N27 / 22N01: a pre-bound non-entity in a pattern position ----

#[test]
fn prebound_non_entity_in_a_pattern_position_is_a_type_error() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:A {prop: 1, m: 1})");
    // A scalar in a node position (the message's type token is the runtime
    // type; the error class is what matters).
    assert_rejected(
        &mut conn,
        "MATCH (a:A) WITH a.prop AS prop MATCH (b:B)<--(prop) RETURN b",
        "Expected to be NODE",
    );
    // A map in a node / relationship position.
    assert_rejected(
        &mut conn,
        "UNWIND [{name: 'Pelle'}] AS c MATCH (c:Cat) RETURN c.name",
        "of type NODE",
    );
    assert_rejected(
        &mut conn,
        "UNWIND [{rating: 5}] AS l MATCH (:Cat)-[l:LIKES]->() RETURN l.rating",
        "of type RELATIONSHIP",
    );
    // A null pre-binding (a failed OPTIONAL MATCH) still matches nothing.
    assert_eq!(
        scalar_one(
            &mut conn,
            "OPTIONAL MATCH (x:Missing) WITH x MATCH (b:B)<--(x) RETURN count(*)"
        ),
        Value::Int(0)
    );
}

// ---- 42N07: subquery projection may not shadow an outer name ----

#[test]
fn subquery_projection_may_not_shadow_an_outer_name() {
    let mut conn = connection();
    assert_rejected(
        &mut conn,
        "WITH 1 AS petName RETURN EXISTS { MATCH (n) RETURN n.name AS petName } AS hasPet",
        "shadowing a variable",
    );
    // The exact CALL-alias shape the harness pins (the CALL's export is an
    // outer name for the sibling EXISTS).
    assert_rejected(
        &mut conn,
        "MATCH (person:Person) \
         CALL (person) { MATCH (person)-[:HAS_DOG]->(dog:Dog) RETURN dog.name AS petName } \
         RETURN count(*) AS outerCnt, \
         EXISTS { MATCH (person)-[:HAS_DOG]->(dog:Dog) RETURN dog.name AS petName } AS hasPet",
        "shadowing a variable",
    );
    // A bare pass-through (and its redundant self-alias) is a reference, not
    // a re-declaration.
    run(
        &mut conn,
        "WITH 1 AS x RETURN EXISTS { MATCH (n) RETURN x } AS y",
    );
    run(
        &mut conn,
        "WITH 1 AS x RETURN EXISTS { MATCH (n) RETURN x AS x } AS y",
    );
}

// ---- CIP-60: the match-mode phrase belongs directly after MATCH ----

#[test]
fn match_mode_phrase_after_a_path_variable_is_rejected() {
    // Neo4j accepts `REPEATABLE ELEMENTS`/`DIFFERENT RELATIONSHIPS` only
    // between MATCH and the graph pattern; every later position — after a
    // path variable declaration, starting a comma-separated later path,
    // in an OPTIONAL MATCH — is the authored position error, in both
    // spellings of both modes.
    let mut conn = connection();
    for query in [
        "MATCH p = REPEATABLE ELEMENTS (x:SL)-[:R*2..2]->(y) RETURN y.p1",
        "MATCH p = REPEATABLE ELEMENT (x:SL)-[:R*2..2]->(y) RETURN y.p1",
        "MATCH p = DIFFERENT RELATIONSHIPS (x:SL)-[:R*2..2]->(y) RETURN y.p1",
        "MATCH p = DIFFERENT RELATIONSHIP (x:SL)-[:R*2..2]->(y) RETURN y.p1",
        "MATCH (a), p = REPEATABLE ELEMENTS (b)-[:R*2..2]->(c) RETURN p",
        "MATCH (a), REPEATABLE ELEMENTS (b)-[:R*2..2]->(c) RETURN a",
        "OPTIONAL MATCH p = REPEATABLE ELEMENTS (x:SL)-[:R*2..2]->(y) RETURN y.p1",
    ] {
        assert_rejected(&mut conn, query, "InvalidPathModePosition");
    }
    // The CIP-51 *path* modes keep their own variable-first order, and so
    // does the shortestPath() sugar — neither is a match mode.
    run(&mut conn, "CREATE (s:SL {p1: 1})-[:R]->(s)");
    run(&mut conn, "MATCH p = TRAIL (x:SL)-[:R]->(y) RETURN y.p1");
    run(
        &mut conn,
        "MATCH p = shortestPath((x:SL)-[:R]->(y)) RETURN y.p1",
    );
}

// ---- juxtaposition: adjacent node patterns need a quantified path pattern ----

#[test]
fn juxtaposed_node_patterns_are_rejected_beside_a_quantified_relationship() {
    // The reference engine's one juxtaposition rule: two adjacent node
    // patterns are legal only where a parenthesized quantified path
    // pattern is one of the juxtaposed elements. A quantified
    // *relationship* — the postfix quantifier (`-[:R]-{0,1}`) or the
    // legacy hop bounds (`[:R*1..2]`) — is a relationship spelling, not
    // a quantified path pattern, so the node pair after one is still
    // juxtaposition. The pair hides equally beside a genuine group, and
    // under a selector or path mode — the rule is the pattern grammar's,
    // indifferent to the decorations around it.
    let mut conn = connection();
    for query in [
        "MATCH (a:Genre)-[:IN_GENRE]-{0,1}(n4:Person) (n5:Movie) RETURN count(*) AS c",
        "MATCH (a:Genre)-[:IN_GENRE]-{0,1}(n4:Person) (n5:Movie)-[:IN_GENRE]-(g:Genre) \
         RETURN count(*) AS c",
        "MATCH (a:Person) (b:Movie) RETURN count(*) AS c",
        // A shared boundary variable between the juxtaposed segments is
        // still the juxtaposed pair — the reference engine's message
        // names no same-variable exception.
        "MATCH (a)-[:R]->(b) (b)-[:S]->(c) RETURN count(*) AS c",
        "MATCH (a)-[:R*1..2]-(b) (c) RETURN count(*) AS c",
        "MATCH (a)-[:R]->{1,2}(b) (c) RETURN count(*) AS c",
        "MATCH (a) ((b)-[r:R]->(c))+ (d) (e) RETURN count(*) AS c",
        "MATCH ANY SHORTEST (a:Person) (b:Movie) RETURN count(*) AS c",
        "MATCH TRAIL (a:Person) (b:Movie) RETURN count(*) AS c",
        // A parenthesized group adopting juxtaposed nodes as the whole
        // body carries the same pair at the path's top level.
        "MATCH p = ((a) (b)) RETURN p",
        // A quantified group's own body is a path pattern body under the
        // same grammar — a juxtaposed pair inside one is the same
        // rejection, at the group's head or tail, and with the pair's
        // segments joined at a shared boundary variable too: the
        // reference engine rejects every interior spelling with the one
        // message (live-verified, 2026.10), the same-variable join
        // included.
        "MATCH ((a) (b)-[r:R]->(c))+ RETURN count(*) AS c",
        "MATCH ((a)-[r:R]->(b) (c))+ RETURN count(*) AS c",
        "MATCH ((a)-[:R]->(b) (b)-[:S]->(c))+ RETURN count(*) AS c",
    ] {
        assert_rejected(
            &mut conn,
            query,
            "Juxtaposition is currently only supported for quantified path patterns",
        );
    }
    // The allowed neighbouring forms: a comma separates patterns; the
    // quantified relationship alone is an ordinary chain; and node↔group
    // and group↔group juxtaposition — beside the quantified path pattern
    // the message names — keep parsing.
    run(
        &mut conn,
        "MATCH (a:Genre)-[:IN_GENRE]-{0,1}(n4:Person), (n5:Movie) RETURN count(*) AS c",
    );
    run(
        &mut conn,
        "MATCH (a:Genre)-[:IN_GENRE]-{0,1}(n4:Person) RETURN count(*) AS c",
    );
    run(
        &mut conn,
        "MATCH (x)((a)-[:R]->(b))+ (y) RETURN count(*) AS c",
    );
    run(
        &mut conn,
        "MATCH ((a)-[:R]->(b))+ ((c)-[:S]->(d)){2,3} RETURN count(*) AS c",
    );
}

// ---- juxtaposition: write clauses run the same gate ----

#[test]
fn write_clauses_reject_juxtaposed_node_patterns() {
    // The gate the section above pins on MATCH paths is the pattern
    // grammar's rule, not the read engine's: the reference engine
    // rejects the juxtaposed pair in CREATE and MERGE with the same
    // message (live-verified, 2026.10). Every juxtaposition a write
    // clause could spell is an adjacent node pair — the legal
    // juxtapositions all involve a parenthesized quantified path
    // pattern, a shape write clauses reject outright — so the pair
    // scan is the whole rule here too.
    // Before the gate ran on these positions, Relate accepted and
    // executed every spelling below, creating nothing and binding no
    // name (`MERGE (a) (b) RETURN a` answered UndefinedVariable).
    // The pair at the pattern's head, tail or middle, anonymous,
    // with a shared boundary variable between the segments, the
    // named-path spelling, a parenthesized unquantified group's body
    // as the whole pattern, and beside a comma-separated neighbour
    // all reject alike. (Spellings that also carry a write-only
    // fault — a var-length relationship, a quantified group, a bound
    // endpoint — keep the write-clause rejections the front end
    // already answers them with; those never reached execution
    // before either.)
    let mut conn = connection();
    for query in [
        "CREATE (a) (b)",
        "MERGE (a) (b)",
        "CREATE () ()",
        "MERGE () ()",
        "CREATE (a) (b)-[:R]->(c)",
        "CREATE (a)-[:R]->(b) (c)",
        "MERGE (a)-[:R]->(b) (c)-[:S]->(d)",
        "CREATE (a)-[:R]->(b) (b)-[:S]->(c)",
        "MERGE (a)-[:R]->(b) (b)-[:S]->(c)",
        "CREATE p = (a) (b)",
        "MERGE p = (a) (b)",
        "CREATE ((a) (b))",
        "MERGE ((a) (b))",
        // A juxtaposed sibling beside a comma-separated neighbour: the
        // pair sits in one of the clause's patterns, and the clause
        // rejects through that pattern.
        "CREATE (a), (b) (c)",
    ] {
        assert_rejected(
            &mut conn,
            query,
            "Juxtaposition is currently only supported for quantified path patterns",
        );
    }
    // The comma-separated controls: the form the reference engine
    // accepts on both write clauses, with labels, property maps and
    // relationship chains — each statement still executes, and the
    // nodes it creates are the comma form's own.
    run(&mut conn, "CREATE (a), (b)");
    run(
        &mut conn,
        "CREATE (a:Person {name: 'x'}), (b:Movie {title: 'y'})",
    );
    run(
        &mut conn,
        "CREATE (a:Person {name: 'x'})-[r:KNOWS {since: 1}]->(b:Movie), (c:Genre)",
    );
    run(&mut conn, "MERGE (a:Person {name: 'x'})");
    run(
        &mut conn,
        "MERGE (a:Person {name: 'x'})-[r:KNOWS]->(b:Movie) ON CREATE SET a.seen = true",
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n) RETURN count(n)"),
        Value::Int(7)
    );
    // The rejected statements wrote no node of their own: the count is
    // the comma forms' seven (2 + 2 + 3 created; both MERGE patterns
    // matched an existing path and created nothing).
}

// ---- juxtaposition: a pattern comprehension body is not a pattern position ----

#[test]
fn pattern_comprehension_bodies_reject_juxtaposed_node_patterns() {
    // The reference engine rejects a juxtaposed path pattern inside a
    // pattern comprehension as a syntax error at the `(` of the second
    // element — `Invalid input '('` — never with the juxtaposition
    // message pattern positions answer: the comprehension body's own
    // grammar does not admit the adjacent node pair, so Relate rejects it
    // in the parser, at that same `(`, instead of parsing it and letting
    // the lowered nested query's MATCH run the planner's juxtaposition
    // gate (the pre-fix behavior: the same queries failed with
    // `Juxtaposition is currently only supported for quantified path
    // patterns`, no position). Every juxtaposed spelling answers alike —
    // the pair at the body's head, a longer run of bare nodes (rejected
    // at the *second* element's `(`), anonymous nodes, a pair mid-body
    // after a relationship chain, the segments joined at a shared
    // boundary variable, and a `WHERE`-committed body.
    let mut conn = connection();
    for query in [
        "RETURN [p = (a)(b) | p] AS r",
        "RETURN [p = (a)(b)(c) | p] AS r",
        "RETURN [p = ()() | p] AS r",
        "RETURN [p = (a)-[:R]->(b) (c) | p] AS r",
        "RETURN [p = (a)-[:R]->(b) (b)-[:S]->(c) | p] AS r",
        "RETURN [p = (a)(b) WHERE a.x = 1 | p] AS r",
        "MATCH (n) RETURN [p = (n)(m) | p] AS r",
    ] {
        assert_rejected(
            &mut conn,
            query,
            "JuxtaposedNodePatterns: a pattern comprehension body cannot juxtapose node \
             patterns",
        );
    }
    // The error points at the pair's own `(` (the ticket's repro row),
    // not at a later token: the rendered parse error's caret sits under
    // the second `(` of the juxtaposed pair.
    let rendered = err_text(conn.query("RETURN [p = (a)(b) | p] AS r"));
    let mut lines = rendered.lines();
    let caret = lines.next_back().expect("caret line");
    let excerpt = lines.next_back().expect("source line");
    let caret_at = caret.find('^').expect("a caret");
    let second_paren = excerpt
        .match_indices('(')
        .nth(1)
        .map(|(i, _)| i)
        .expect("the pair's second `(`");
    assert_eq!(caret_at, second_paren, "{rendered}");
    // The legal comprehension bodies keep executing: a single bare node,
    // a relationship chain, a parenthesized group, the `shortestPath()`
    // wrapper — and the legal juxtapositions, a node beside a
    // parenthesized quantified path pattern and group beside group, the
    // forms the pattern grammar admits beside a quantified path pattern.
    run(&mut conn, "RETURN [p = (n) | p] AS r");
    run(&mut conn, "RETURN [p = (n)-->(m) | p] AS r");
    run(&mut conn, "RETURN [p = ((a)-->(b)) | p] AS r");
    run(&mut conn, "RETURN [p = shortestPath((n)-->(m)) | p] AS r");
    run(&mut conn, "RETURN [p = (n)((a)-->(b))+ | p] AS r");
    run(
        &mut conn,
        "RETURN [p = ((a)-->(b))+ ((c)-->(d)){2,3} | p] AS r",
    );
}

// ---- quantified relationships: a pattern comprehension body refuses them ----

#[test]
fn pattern_comprehension_bodies_reject_quantified_relationships() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (a:Person {name: 'Alice'}), (b:Person {name: 'Bob'}), (a)-[:KNOWS]->(b)",
    );
    for query in [
        "RETURN size([(a:Person)-[:KNOWS]->{1,2}(b) | b.name]) AS c",
        "RETURN size([(a:Person)-[:KNOWS]->+(b) | b.name]) AS c",
        "RETURN size([(a:Person)-->*(b) | b.name]) AS c",
        "RETURN size([p = (a:Person)<-[:KNOWS]-{2}(b) | b.name]) AS c",
        "MATCH (n) RETURN [(n)-[:KNOWS]->{1,2}(m) WHERE m.name = 'Bob' | m]",
    ] {
        assert_rejected(
            &mut conn,
            query,
            "QuantifiedRelationshipInPatternComprehension: a pattern comprehension body \
             cannot quantify a relationship pattern",
        );
    }
    run(
        &mut conn,
        "RETURN size([(a:Person)-[:KNOWS*1..2]->(b) | b.name]) AS c",
    );
    run(
        &mut conn,
        "MATCH (a:Person)-[:KNOWS]->{1,2}(b) RETURN [(b)-[:KNOWS]->(c) | c] AS c",
    );
}

// ---- NonLocalGroupVariableReference: CALL imports are outer values ----

#[test]
fn a_call_import_is_an_outer_value_in_a_quantified_predicate() {
    let mut conn = connection();
    // `pre` is a group variable out here but an imported plain value inside
    // the body, so a quantified-path predicate may read it.
    run(
        &mut conn,
        "MATCH (:A)-[pre*]->(:B) \
         CALL (pre) { MATCH ((a)-->(b) WHERE size(pre) > 0)+ RETURN count(*) AS c } \
         RETURN c",
    );
    run(
        &mut conn,
        "MATCH ((x)-->(y))+ \
         CALL (x) { MATCH ((a)-->(b) WHERE size(x) > 0)+ RETURN count(*) AS c } \
         RETURN c",
    );
    // The importing-WITH form of a naked CALL crosses the same boundary.
    run(
        &mut conn,
        "MATCH ((x)-->(y))+ \
         CALL { WITH x MATCH ((a)-->(b) WHERE size(x) > 0)+ RETURN count(*) AS c } \
         RETURN c",
    );
    // Still rejected where the group is bound in the same scope.
    assert_rejected(
        &mut conn,
        "MATCH ((x)-->(y))+ ((a)-->(b) WHERE size(x) > 0)+ RETURN 1",
        "NonLocalGroupVariableReference",
    );
}
