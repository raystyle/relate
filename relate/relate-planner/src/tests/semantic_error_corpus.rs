//! The W5 semantic-error corpus rules the planner owns.

use relate_front::parse_and_lower;
use relate_ir::Clause;

use super::*;
use crate::binding::Binding;

fn accepted(src: &str) {
    let q = parse_and_lower(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    plan(q, &mut |_| false).unwrap_or_else(|e| panic!("{src}: {e}"));
}

/// The static binding a projected expression carries into the next stage,
/// from its lowered IR.
fn static_binding(expr_src: &str) -> Option<Binding> {
    let q = parse_and_lower(&format!("RETURN {expr_src} AS n")).unwrap();
    match q.parts[0].clauses.last() {
        Some(Clause::Return { items, .. }) => Binding::of_static_expr(&items[0].expr),
        other => panic!("expected a RETURN, got {other:?}"),
    }
}

/// A projected subquery expression carries its static result type into the
/// enclosing scope (`EXISTS` → BOOLEAN, `COUNT` → INTEGER, `COLLECT` →
/// LIST), so a *following-clause* pattern that reuses the name as a node is
/// the authored `VariableTypeConflict` — live Neo4j 2026.10.1 raises it at
/// compile time. (A pattern inside an expression-subquery body is not this
/// rule: those non-entity imports are shadowable by design, and live reports
/// a value-level fault there instead.)
#[test]
fn a_projected_subquery_expression_keeps_its_static_type() {
    // The classification itself, per case: a wrong mapping (e.g. `COLLECT`
    // read as a scalar) must fail here, not merely produce some conflict.
    for (expr, expected) in [
        ("exists{ RETURN true }", Binding::Scalar),
        ("count{ RETURN 1 }", Binding::Scalar),
        ("collect{ RETURN 1 }", Binding::List),
    ] {
        assert_eq!(static_binding(expr), Some(expected), "{expr}");
    }
    // Each reused as a following-clause pattern node is the authored
    // VariableTypeConflict.
    for src in [
        "WITH exists{ RETURN true } AS n MATCH (n) RETURN n",
        "WITH count{ RETURN 1 } AS n MATCH (n) RETURN n",
        "WITH collect{ RETURN 1 } AS n MATCH (n) RETURN n",
    ] {
        let error = rejection(src);
        assert!(error.contains("VariableTypeConflict"), "{src}: {error}");
    }
    // The same result used as a plain value stays legal.
    accepted("WITH count{ RETURN 1 } AS n RETURN n");
}

#[test]
fn importing_with_may_only_name_outside_variables() {
    for src in [
        "WITH 1 AS n CALL { WITH n AS x RETURN x } RETURN x",
        "WITH 1 AS n CALL { WITH n, 2 AS m RETURN n AS x } RETURN x",
        "WITH 1 AS n CALL { WITH n AS n, 2 AS m RETURN m } RETURN n, m",
        "WITH 1 AS n CALL { WITH n+1 AS x RETURN x } RETURN x",
        "WITH 1 AS n CALL { WITH n+1 AS n RETURN n AS x } RETURN x",
        "WITH 1 AS n CALL { WITH collect(n) AS ns RETURN ns } RETURN ns",
        "WITH 1 AS n CALL { WITH *, 1 AS x RETURN x } RETURN x",
        "WITH 1 AS n CALL { WITH n ORDER BY n.prop RETURN n AS y } RETURN y",
        "WITH 1 AS n CALL { WITH DISTINCT n RETURN n+1 AS x } RETURN x",
        "WITH 1 AS n CALL { WITH DISTINCT n AS n RETURN 1 AS x } RETURN n, x",
        "WITH 1 AS n CALL { WITH n AS n WHERE n > 0 RETURN 1 AS x } RETURN n, x",
        "WITH 1 AS n CALL { WITH n LIMIT 1 RETURN n+1 AS x } RETURN x",
        "WITH 1 AS n CALL { WITH n AS m RETURN m+1 AS x UNION WITH n RETURN n-1 AS x } RETURN x",
    ] {
        assert!(
            rejection(src).contains("InvalidImportingWith"),
            "{src}: {}",
            rejection(src)
        );
    }
}

#[test]
fn importing_with_accepts_identity_aliases() {
    for src in [
        "WITH 1 AS a CALL { WITH a AS a RETURN 1 AS x } RETURN a, x",
        "WITH 1 AS a CALL { WITH (a) AS a RETURN a + 1 AS x } RETURN a, x",
        "WITH 1 AS a CALL { WITH a AS a WITH DISTINCT a AS a RETURN 1 AS x } RETURN a, x",
        "WITH 1 AS a CALL { WITH a AS a WITH a AS a RETURN 1 AS x } RETURN a, x",
        "WITH 1 AS x, 2 AS a \
         CALL { \
           WITH x AS x \
           WITH x AS x, 2 AS y \
           WITH x AS x, y AS y \
           RETURN y AS y \
         } \
         WITH a AS a, x AS x, y AS y \
         RETURN 1 AS z",
        "WITH 5 AS lower \
         CALL (lower) { \
           UNWIND [1, 2, 3] AS x \
           CALL { \
             WITH lower AS lower, x AS x \
             MATCH (label) \
             WITH label AS label, lower AS lower, x AS x \
               WHERE size(label.prop) > lower \
             RETURN label.prop AS out \
           } \
           RETURN out AS out \
         } \
         RETURN out AS out",
        "WITH 1 AS a CALL { WITH a AS a RETURN 1 AS x } IN TRANSACTIONS OF 2 ROWS ON ERROR CONTINUE RETURN a, x",
        "WITH 1 AS a CALL { WITH a AS a RETURN 1 AS x } IN TRANSACTIONS OF 2 ROWS ON ERROR BREAK RETURN a, x",
        "WITH 1 AS a CALL { WITH a AS a RETURN 1 AS x } IN TRANSACTIONS OF 2 ROWS ON ERROR FAIL RETURN a, x",
        "WITH 1 AS a FOREACH (i IN [1] | CREATE (:N {v: a})) CALL { WITH a AS a RETURN 1 AS x } RETURN a, x",
    ] {
        accepted(src);
    }

    // Re-exporting an identity-aliased import still collides with the outer scope.
    let collision = rejection("WITH 1 AS a CALL { WITH a AS a RETURN a } RETURN a");
    assert!(
        collision.contains("VariableAlreadyBound"),
        "expected VariableAlreadyBound, got: {collision}"
    );
    // An identity-aliased reference to an unbound variable stays undefined.
    let undef = rejection("CALL { WITH a AS a RETURN 1 AS x } RETURN x");
    assert!(
        undef.contains("UndefinedVariable"),
        "expected UndefinedVariable, got: {undef}"
    );
}

#[test]
fn non_importing_with_and_scope_clauses_stay_legal() {
    for src in [
        "WITH 1 AS n CALL { WITH 42 AS fourtytwo RETURN 1 AS x } RETURN x",
        "WITH 1 AS n CALL { WITH EXISTS { () } AS a RETURN 1 AS x } RETURN x",
        "WITH 1 AS n CALL { WITH rand() AS r RETURN 1 AS x } RETURN x",
        "WITH 1 AS n CALL (n) { WITH n AS x RETURN x } RETURN x",
        "WITH 1 AS n CALL { WITH n RETURN n+1 AS x } RETURN x",
        // A comprehension's bound identifier is not a reference to the outer
        // name of the same spelling, so this WITH is not importing.
        "WITH 1 AS x CALL { WITH [x IN [1,2] | x] AS y RETURN y } RETURN y",
        "WITH 1 AS x CALL { WITH reduce(a = 0, x IN [1] | a + x) AS y RETURN y } RETURN y",
    ] {
        accepted(src);
    }
}

#[test]
fn removed_exists_property_forms_are_rejected() {
    for src in [
        "MATCH (n) WHERE exists(n.prop) RETURN n",
        "MATCH (n) WHERE NOT exists(n.prop) RETURN n",
        "MATCH (n) RETURN exists(n['prop'])",
        "WITH {key: 'blah'} AS map RETURN exists(map.key)",
    ] {
        let err = rejection(src);
        assert!(err.contains("InvalidPropertyExistence"), "{src}: {err}");
    }
    // `exists(<pattern>)` stays the legacy pattern-existence form.
    accepted("MATCH (n) WHERE exists((n)-->()) RETURN n");
}

#[test]
fn literal_point_maps_need_a_coordinate_family() {
    let err = rejection("RETURN point({xxx: 2.3, yyy: 4.5})");
    assert!(err.contains("InvalidPoint"), "{err}");
    accepted("RETURN point({x: 1, y: 2})");
    accepted("RETURN point({latitude: 1, longitude: 2})");
    accepted("RETURN point($m)");
}

/// The family keys match exactly: `X`/`Y`/`LONGITUDE` are not coordinates,
/// so the planner rejects them as the executor's key rule would (the one
/// rule is `relate_model::point::point_key_matches`).
#[test]
fn literal_point_family_keys_match_exactly() {
    for src in [
        "RETURN point({X: 1, Y: 2})",
        "RETURN point({x: 1, Y: 2})",
        "RETURN point({latitude: 1, LONGITUDE: 2})",
        "RETURN point({Latitude: 1, longitude: 2})",
    ] {
        let err = rejection(src);
        assert!(err.contains("InvalidPoint"), "{src}: {err}");
    }
    // The option keys fold case and are not part of the family test.
    accepted("RETURN point({x: 1, y: 2, Z: 3, CRS: 'cartesian-3d'})");
}

#[test]
fn graph_selector_arity_is_checked_before_the_composite_refusal() {
    let err = rejection("USE graph.byElementId() RETURN 1");
    assert!(err.contains("InvalidNumberOfArguments"), "{err}");
    let err = rejection("RETURN graph.byElementId() AS g");
    assert!(err.contains("InvalidNumberOfArguments"), "{err}");
}

#[test]
fn bound_relationships_are_rejected_inside_shortest_path() {
    for src in [
        "WITH [] AS r LIMIT 1 MATCH p = shortestPath((src)-[r*]->(dst)) RETURN src, dst",
        "WITH [] AS r LIMIT 1 MATCH p = allShortestPaths((src)-[r*]->(dst)) RETURN src, dst",
    ] {
        let err = rejection(src);
        assert!(err.contains("VariableAlreadyBound"), "{src}: {err}");
    }
    accepted("MATCH p = shortestPath((src)-[r*]->(dst)) RETURN src, dst");
}

#[test]
fn subquery_pattern_may_shadow_a_non_entity_import() {
    // The source's "subquery may open with a WITH of an EXISTS
    // containing a pattern and a WHERE": the pattern's `n` shadows the
    // imported scalar at compile time (Neo4j raises only when the
    // value is actually evaluated).
    accepted(
        "WITH 1 AS n CALL { WITH EXISTS { (n) WHERE n.prop = 42 } AS n RETURN 1 AS x } RETURN x",
    );
    // An entity import keeps its binding: reusing an outer node as a
    // relationship is still a type conflict.
    assert!(rejection("MATCH (n) RETURN EXISTS { (n)-[n]->() }").contains("VariableTypeConflict"));
}

/// A pattern comprehension's pattern joins every outer name it names, so
/// an outer non-entity binding there is the `VariableTypeConflict` live
/// Neo4j raises at compile time — unlike a `COLLECT { … }` body, which
/// shadows it. An `ORDER BY` key reads the projected alias, so a scalar
/// alias over the pattern's node variable conflicts too, while a key that
/// restates a projection item reads the incoming node, and an emptiness
/// test over the comprehension (lowered to `EXISTS`) keeps the rule. A
/// runtime-typed
/// outer name adopts the pattern's kind, and the path variable still
/// shadows whatever the outer kind.
#[test]
fn a_comprehension_pattern_joins_an_outer_non_entity_name() {
    for src in [
        "WITH 7 AS n RETURN [(n)-->(x) | 1] AS r",
        "WITH [1] AS n RETURN [(n)-->(x) | 1] AS r",
        "WITH {a: 1} AS n RETURN [(n)-->(x) | 1] AS r",
        "MATCH (a)-[r*]->(b) RETURN [(a)-[r]->(x) | 1] AS l",
        "MATCH (c1) RETURN 7 AS c1 ORDER BY size([(c1)-[:KNOWS]-(x) | 1])",
        "MATCH (c1) RETURN DISTINCT 7 AS c1 ORDER BY size([(c1)-[:KNOWS]-(x) | 1])",
        "MATCH (c1) WITH 7 AS c1 ORDER BY size([(c1)-[:KNOWS]-(x) | 1]) RETURN c1",
        "MATCH (c1) RETURN 7 AS c1 ORDER BY size([p = (c1)-[:KNOWS]-(x) | p])",
        "MATCH (c1) RETURN 7 AS c1 ORDER BY size([(c1)-[:KNOWS]-(x) | 1]) > 0",
        "WITH 7 AS n RETURN size([(n)-->(x) | 1]) = 0 AS r",
    ] {
        let error = rejection(src);
        assert!(error.contains("VariableTypeConflict"), "{src}: {error}");
    }
    for src in [
        "WITH 7 AS n RETURN COLLECT { MATCH (n)-->(x) RETURN 1 } AS r",
        "WITH 7 AS n RETURN size(COLLECT { MATCH (n)-->(x) RETURN 1 }) > 0 AS r",
        "MATCH (c1) RETURN 7 AS c1 ORDER BY size(COLLECT { MATCH (c1)-[:KNOWS]-(x) RETURN 1 })",
        "MATCH (c1) RETURN size([(c1)-[:KNOWS]-(x) | 1]) AS s, 7 AS c1 \
         ORDER BY size([(c1)-[:KNOWS]-(x) | 1])",
        "MATCH (c1) RETURN c1.age AS c1 ORDER BY size([(c1)-[:KNOWS]-(x) | 1])",
        "WITH $p AS n RETURN [(n)-->(x) | 1] AS r",
        "UNWIND [1, 2] AS n RETURN [(n)-->(x) | 1] AS r",
        "WITH 7 AS p RETURN [p = (a)-->(x) | p] AS r",
    ] {
        accepted(src);
    }
}

/// A `WITH`-bearing subquery-expression body may not shadow an outer name
/// through `UNWIND`/`LOAD CSV`: the shadowing test reads the ORIGINAL body,
/// not the persistent-imports rewrite (which injects a bare `Variable` item
/// into every `WITH` and would make any two-outer-name body count as
/// correlated, silently disabling the rejection).
#[test]
fn a_with_bearing_expression_body_still_rejects_unwind_shadowing() {
    let src = "MATCH (n) MATCH (x) RETURN EXISTS { MATCH (a) WITH a UNWIND [1] AS n RETURN n }";
    let err = rejection(src);
    assert!(err.contains("VariableAlreadyBound"), "{src}: {err}");
}

/// A `USE` after a transactions-exempt CALL is still misplaced: the
/// placement rule asks the clause's *position*, not the running write flag
/// (which the `CALL … IN TRANSACTIONS` exemption suppresses).
#[test]
fn a_use_after_a_transactions_call_is_still_misplaced() {
    let err = crate::rejection("MATCH (n) CALL { CREATE (:X) } IN TRANSACTIONS USE neo4j RETURN n");
    assert!(err.contains("InvalidPlacementOfUseClause"), "{err}");
}

/// The juxtaposition gate runs on write-clause pattern positions too:
/// the pair is the pattern grammar's rule, indifferent to whether the
/// clause reads or writes, so CREATE and MERGE answer the same message
/// the MATCH paths do. This corpus pins the planner layer's own facts —
/// the two repro rows' exact rejection text, and that the comma form
/// still plans; the wider spelling family (pair at head/tail/middle,
/// shared boundary variable, named-path spelling, a group body as the
/// whole pattern, a juxtaposed sibling beside a comma-separated
/// neighbour) and the executing comma-form controls are pinned once,
/// engine-side, in `match_shape_validation.rs`'s write-clause section.
/// (A spelling that also carries a write-only fault — a var-length
/// relationship or a quantified group — answers the front end's write
/// rejection first, as it already did.)
#[test]
fn write_clause_patterns_run_the_juxtaposition_gate() {
    for src in ["CREATE (a) (b)", "MERGE (a) (b)"] {
        let err = rejection(src);
        assert!(
            err.contains("Juxtaposition is currently only supported for quantified path patterns"),
            "{src}: {err}"
        );
    }
    accepted("CREATE (a), (b)");
}

/// The map-form SET source rule reaches the planner's entry through the
/// front end's validation: a statically non-map source (a literal-typed
/// expression, or a property read off an entity — live's `'ANY'`) is the
/// compile-time 22NB1 rejection, while a source that can be a map plans.
/// The wider spelling family is pinned front-side, beside the rule
/// (`validate/set_map_source/tests.rs`).
#[test]
fn a_statically_non_map_set_source_is_rejected() {
    for (src, kind) in [
        ("MATCH (n) SET n = 1/0", "INTEGER"),
        ("MATCH (n) SET n += 'x'", "STRING"),
        ("MATCH (h:Holder) MATCH (n) SET n = h.lbl", "ANY"),
    ] {
        let err = rejection(src);
        assert!(
            err.contains(&format!(
                "InvalidArgumentType: Type mismatch: expected to be MAP, NODE or RELATIONSHIP but was '{kind}'"
            )),
            "{src}: {err}"
        );
    }
    for src in [
        "MATCH (n) SET n = $map",
        "MATCH (n), (m) SET n = properties(m)",
        "UNWIND $rows AS row MATCH (n) SET n += row.props",
    ] {
        accepted(src);
    }
}

/// REL8-2590: an aggregate nested inside an aggregate rejects wherever
/// the nesting hides — a `CASE` arm or a scalar wrapper's arguments
/// around the inner call, and the clause-level nested statement bodies
/// (a `CALL { … }` subquery body, a UNION arm beyond the head) the
/// scope driver's clause loop cannot see — with the same
/// `NestedAggregation` the direct `count(count(*))` raises, instead of
/// silently answering a value (`max(CASE … count(*) …)` answered null,
/// `size(collect(sum(0.5)))` answered 0). The nesting-free neighbours
/// plan: a scalar wrapper over one aggregate, a CASE over plain values
/// inside an aggregate, and clean aggregations inside a nested body.
#[test]
fn aggregates_nested_in_aggregates_reject_through_every_spelling() {
    for src in [
        "MATCH (n:Person) RETURN max(CASE WHEN false THEN count(*) ELSE 25 END) AS x",
        "UNWIND [] AS u RETURN size(collect(sum(0.5))) AS x",
        "CALL () { MATCH (n:Person {name:'nobody'}) RETURN count(count(*)) AS k } RETURN k",
        "UNWIND [1, 2] AS u RETURN max(CASE u WHEN 1 THEN count(*) ELSE 0 END) AS x",
        "UNWIND [1, 2] AS u RETURN head(collect(collect(u))) AS x",
        "CALL { CALL { RETURN count(count(*)) AS k } RETURN k } RETURN k",
        "MATCH (n) RETURN 1 AS x UNION MATCH (m) RETURN count(count(*)) AS x",
        "MATCH (n) RETURN EXISTS { MATCH (m) RETURN count(count(*)) } AS e",
        "MATCH (n) RETURN COUNT { MATCH (m) RETURN count(count(*)) } AS c",
    ] {
        let err = rejection(src);
        assert!(err.contains("NestedAggregation"), "{src}: {err}");
    }
    for src in [
        "UNWIND [1, 2] AS u RETURN size(collect(u)) AS s",
        "UNWIND [1, 2] AS u RETURN max(CASE WHEN u > 1 THEN u ELSE 0 END) AS x",
        "UNWIND [1, 2] AS u RETURN CASE WHEN true THEN count(*) ELSE 0 END AS x",
        "CALL { MATCH (n) WITH count(n) AS c RETURN c } RETURN c",
        // Two aggregates beside each other inside a body, not nested.
        "CALL { MATCH (n) WITH count(n) + count(*) AS x RETURN x } RETURN x",
        "MATCH (n:Person) CALL (n) { MATCH (m:Movie) RETURN count(m) AS c } RETURN n, c",
        "MATCH (n) RETURN EXISTS { MATCH (m) RETURN m } AS e",
    ] {
        accepted(src);
    }
}

/// REL8-2592: a MATCH's WHERE is a per-row filter, never a HAVING — an
/// aggregate in it rejects with the one `InvalidAggregation`, whatever
/// the boolean around it folds to and whether or not the pattern carries
/// a quantified path pattern. The QPP form used to slip past the check
/// (the planner's QPP exemption), failing only at execution on a
/// populated graph and silently accepting on an empty one; the
/// constant-folded forms hide the aggregate behind `OR true` /
/// `AND false`, which the reference engine still rejects at compile time.
/// The legal neighbours plan: an aggregating projection, and the
/// aggregating WHERE of an aggregating WITH (HAVING, ADR-0453).
#[test]
fn an_aggregate_in_a_match_where_rejects_qpp_or_constant_folded_alike() {
    for src in [
        "MATCH (n1:Person) WHERE (count(*) > 1) OR true RETURN n1.name",
        "MATCH (n1:Person) WHERE false AND (count(*) > 1) RETURN n1.name",
        "MATCH (:Genre)-[:IN_GENRE*2]-(n1:Person) WHERE (count(*) > 1) OR true RETURN n1.name",
        "MATCH (n:Person)-[:KNOWS*1..2]->(m) WHERE count(*) > 1 RETURN n",
        "MATCH (n:Person)-[:KNOWS*1..2]->(m) WHERE n.age > count(*) RETURN n",
        // The agreeing non-constant shape, unchanged.
        "MATCH (n1:Person) WHERE (count(*) > 1) OR (n1.name = 'x') RETURN n1.name",
    ] {
        let err = rejection(src);
        assert!(
            err.contains("InvalidAggregation: aggregations are not allowed in WHERE"),
            "{src}: {err}"
        );
    }
    for src in [
        "MATCH (n) RETURN count(*) AS c",
        // A legal aggregation context stays legal beside the same
        // constant-folded boolean.
        "MATCH (n) RETURN count(*) AS c, true OR false AS t",
        "MATCH (u:U) WITH u.v AS g, count(*) AS c WHERE count(*) > 2 RETURN collect(g) AS gs",
        // A QPP-bearing MATCH with a plain predicate is untouched.
        "MATCH (n:Person)-[:KNOWS*1..2]->(m) WHERE n.age > 1 RETURN n",
    ] {
        accepted(src);
    }
}

/// A path or subpath variable declared inside an expression subquery (`EXISTS`
/// or `COUNT`) may never shadow an enclosing variable — not even a group or
/// non-entity binding that node/relationship variables could shadow.
#[test]
fn expression_subquery_path_variable_cannot_shadow_outer_binding() {
    for src in [
        "MATCH (a:A)-[p]->+(b:B) WHERE NOT EXISTS { ANY (p = (a)<--+(b) WHERE length(p) % 2 = 1) } RETURN *",
        "MATCH (a:A)-[p]->+(b:B) WHERE NOT EXISTS { ANY SHORTEST (p = (a)<--+(b) WHERE length(p) % 2 = 1) } RETURN *",
        "MATCH (a:A)-[p]->+(b:B) WHERE NOT EXISTS { SHORTEST 1 (p = (a)<--+(b) WHERE length(p) % 2 = 1) } RETURN *",
        "MATCH (a:A)-[p]->+(b:B) WHERE NOT EXISTS { ALL SHORTEST (p = (a)<--+(b) WHERE length(p) % 2 = 1) } RETURN *",
        "MATCH (a:A)-[p]->+(b:B) WHERE NOT EXISTS { SHORTEST 1 GROUP (p = (a)<--+(b) WHERE length(p) % 2 = 1) } RETURN *",
        "WITH 1 AS p RETURN EXISTS { p = (a)-->(b) }",
        "WITH 1 AS p RETURN COUNT { p = (a)-->(b) }",
    ] {
        let err = rejection(src);
        assert!(
            err.contains("already declared") || err.contains("VariableAlreadyBound"),
            "{src}: {err}"
        );
    }
    accepted("MATCH (a:A)-[r]->+(b:B) WHERE NOT EXISTS { ANY (p = (a)<--+(b) WHERE length(p) % 2 = 1) } RETURN *");
}
