//! ADR-0453: aggregations in subclauses — the Cypher 25 forms the
//! acceptance suite pins, as repo tests. Every newly accepted shape has a
//! pinning test here, and every preserved rejection (the openCypher TCK
//! 2024.3 floor scenarios that must keep their verdicts) has one too.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::err_text;

fn rows_of(result: &relate::QueryResult) -> Vec<String> {
    result.rows.iter().map(|row| format!("{row:?}")).collect()
}

// AggregationsInSubclauses [0]/[2]: an ORDER BY aggregation that is not
// projected recomputes over the group, alone and mixed with grouping keys.
#[test]
fn order_by_recomputes_a_non_projected_aggregation() {
    let mut c = connection();
    let r = c
        .query(
            "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
             RETURN a, b, c, count(x) AS cnt ORDER BY sum(a + b + c)",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1, "one group: {:?}", r.rows);
    assert_eq!(r.rows[0][3], Value::Int(3));

    let r = c
        .query(
            "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
             RETURN a, b, c, count(x) AS cnt ORDER BY sum(a + b + c) + a + b + c",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1);
}

// AggregationsInSubclauses [36]: an ORDER BY aggregation may reference a
// variable the projection does not carry.
#[test]
fn order_by_aggregation_references_non_projected_variable() {
    let mut c = connection();
    let r = c
        .query(
            "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
             WITH 1 AS y, c, count(a) AS cnt ORDER BY count(x) RETURN y, c, cnt",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][2], Value::Int(3));
    let r = c
        .query(
            "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
             WITH 1 AS y, c, count(a) AS cnt ORDER BY count(*) RETURN y, c, cnt",
        )
        .unwrap();
    assert_eq!(r.rows[0][2], Value::Int(3));
}

// CIP-236: an explicit GROUP BY aggregates the clause even with no
// aggregate item, so its ORDER BY may aggregate over the group — the same
// rule the planner's `projection_aggregates` applies to the lowered
// projection.
#[test]
fn explicit_group_by_accepts_an_aggregating_order_by() {
    let mut c = connection();
    c.query("CREATE (:A {p: 'x'}), (:A {p: 'x'}), (:A {p: 'y'})")
        .unwrap();
    let r = c
        .query("MATCH (n:A) RETURN n.p GROUP BY n.p ORDER BY count(*) DESC, n.p")
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::String("x".into())],
            vec![Value::String("y".into())],
        ],
        "the group with two rows sorts first"
    );
}

// ProjectionSubclauseDeprecation [68]/[75]: an aggregating item's alias is
// a legal non-aggregate part beside a recomputed aggregation.
#[test]
fn order_by_mixes_projected_aggregate_alias_with_recomputation() {
    let mut c = connection();
    for query in [
        "UNWIND [1, 2, 3] AS a WITH 'k' AS k, sum(a) AS s ORDER BY s + sum(a) RETURN s",
        "UNWIND [1, 2, 3] AS a WITH 'k' AS k, sum(a) AS s ORDER BY sum(a) + count(a) RETURN s",
    ] {
        let r = c.query(query).unwrap();
        assert_eq!(r.rows.len(), 1, "{query}: {:?}", r.rows);
        assert_eq!(r.rows[0][0], Value::Int(6), "{query}");
    }
}

// AggregationsInSubclauses [2]/[6]: a WHERE after an aggregating WITH is
// HAVING — the predicate's aggregations recompute per group.
#[test]
fn where_after_aggregating_with_is_having() {
    let mut c = connection();
    let r = c
        .query(
            "UNWIND [{p: 1}, {p: 1}, {p: 2}] AS n \
             WITH n.p AS p, count(*) AS c WHERE sum(n.p) > 1 RETURN p, c",
        )
        .unwrap();
    // Group p=1 sums to 2 (kept); group p=2 sums to 2 (kept); a failing
    // group is dropped — pin both sides.
    assert_eq!(r.rows.len(), 2, "rows: {:?}", r.rows);
    let r = c
        .query(
            "UNWIND [{p: 1}, {p: 5}] AS n WITH n.p AS p, count(*) AS c WHERE sum(n.p) > 2 RETURN p, c",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1, "the sum=1 group is dropped: {:?}", r.rows);
    assert_eq!(r.rows[0][0], Value::Int(5));
}

// AggregationsInSubclauses [8]/[10]: a DISTINCT projection groups by its
// items; ORDER BY and WHERE aggregations recompute over those groups.
#[test]
fn distinct_projection_groups_for_subclause_aggregation() {
    let mut c = connection();
    let r = c
        .query(
            "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
             RETURN DISTINCT a, b, c ORDER BY sum(a + b + c)",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1, "rows: {:?}", r.rows);
    let r = c
        .query(
            "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 2, 3, 3] AS x \
             WITH DISTINCT a, b, c, x WHERE sum(a + b + c) > 0 RETURN *",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 3, "distinct x values: {:?}", r.rows);
}

// The `DISTINCT *` twin of the shapes above: `*` supplies no item list to
// group by, so an aggregating ORDER BY key or WHERE predicate fails closed
// with a typed error naming the combination — the WHERE form used to return
// zero rows and the ORDER BY form to sort on null keys, both by evaluating
// the aggregate per row through scalar `eval` and swallowing its error.
#[test]
fn distinct_star_subclause_aggregation_fails_closed() {
    let mut c = connection();
    for query in [
        "WITH 1 AS a, 2 AS b UNWIND [1, 2, 3] AS x \
         WITH DISTINCT * WHERE count(*) > 0 RETURN *",
        "WITH 1 AS a, 2 AS b UNWIND [1, 2, 3] AS x \
         RETURN DISTINCT * ORDER BY count(*)",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("InvalidAggregation") && err.contains("DISTINCT *"),
            "{query}: {err}"
        );
    }
}

// A `WITH DISTINCT *` star carries CALL-procedure yields (and MERGE
// pattern variables) through the projection exactly like MATCH/UNWIND
// bindings, so the WITH's WHERE and ORDER BY may name them. The front
// end's DISTINCT-subclause scope fold used to drop those two clause
// kinds, rejecting the queries with `variable not defined`.
#[test]
fn distinct_star_carries_procedure_yields_into_where_and_order_by() {
    let mut c = connection();
    for query in [
        "CALL db.labels() YIELD label \
         WITH DISTINCT * WHERE label = 'City' RETURN count(*) AS c",
        "CALL db.labels() YIELD label AS p1 \
         WITH DISTINCT *, 1 AS w WHERE p1 <> 'x' RETURN count(*) AS c",
        "CALL db.labels() YIELD label AS p1 \
         WITH DISTINCT * ORDER BY p1 WHERE p1 = 'City' RETURN count(*) AS c",
        // Controls that already agreed with Neo4j: no DISTINCT, explicit
        // items, no WHERE.
        "CALL db.labels() YIELD label \
         WITH * WHERE label = 'City' RETURN count(*) AS c",
        "CALL db.labels() YIELD label AS p1 \
         WITH DISTINCT p1 WHERE p1 = 'City' RETURN count(*) AS c",
        "CALL db.labels() YIELD label WITH DISTINCT * RETURN count(*) AS c",
    ] {
        let r = c.query(query).unwrap();
        assert_eq!(r.rows.len(), 1, "{query}: {:?}", r.rows);
        assert_eq!(r.rows[0][0], Value::Int(0), "{query}: {:?}", r.rows);
    }
    // The UNWIND-sourced control: one of the two rows survives.
    let r = c
        .query("UNWIND [1, 2] AS p WITH DISTINCT *, 1 AS w WHERE p > 1 RETURN count(*) AS c")
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Int(1), "UNWIND control: {:?}", r.rows);

    // The `CALL { }` twin: a subquery's exports ride the star the same
    // way — naked and scope-clause form alike.
    let r = c
        .query(
            "CALL { WITH 1 AS a RETURN a AS x } WITH DISTINCT * WHERE x > 0 RETURN count(*) AS c",
        )
        .unwrap();
    assert_eq!(
        r.rows[0][0],
        Value::Int(1),
        "naked CALL export: {:?}",
        r.rows
    );
    let r = c
        .query("WITH 1 AS a CALL (a) { RETURN a AS x } WITH DISTINCT * WHERE x > 0 RETURN count(*) AS c")
        .unwrap();
    assert_eq!(
        r.rows[0][0],
        Value::Int(1),
        "scope-clause CALL export: {:?}",
        r.rows
    );

    // A pre-star item is a projected column exactly like a post-star one
    // (the engine projects both), so the subclauses may name it.
    let r = c
        .query("UNWIND [1, 2] AS p WITH DISTINCT 9 AS q, * ORDER BY q WHERE q = 9 RETURN count(*) AS c")
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Int(2), "pre-star item: {:?}", r.rows);

    // The MERGE twin of the same shape — every query above is read-only,
    // so one store serves the whole test.
    let r = c
        .query("MERGE (n:Person) WITH DISTINCT * WHERE n.name = 'Alice' RETURN count(*) AS c")
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(
        r.rows[0][0],
        Value::Int(0),
        "the merged node fails the WHERE"
    );

    // The DISTINCT restriction itself is unchanged: a yield the projection
    // does not carry stays inaccessible to the WITH's WHERE.
    let err = err_text(
        c.query("CALL db.labels() YIELD label WITH DISTINCT 1 AS x WHERE label = 'City' RETURN x"),
    );
    assert!(err.contains("UndefinedVariable"), "{err}");
    let err = err_text(
        c.query("CALL { WITH 1 AS a RETURN a AS x } WITH DISTINCT 1 AS y WHERE x > 0 RETURN y"),
    );
    assert!(err.contains("UndefinedVariable"), "CALL export twin: {err}");
}

// AggregationAcceptance 298: an aggregation inside a quantified predicate
// of a HAVING WHERE folds the group.
#[test]
fn where_quantifier_over_an_aggregation_is_having() {
    let mut c = connection();
    let r = c
        .query(
            "UNWIND [1, 2, 3] AS rows \
             WITH collect(rows) AS coll WHERE none(v IN collect(rows) WHERE v < 1) RETURN *",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1, "rows: {:?}", r.rows);
    assert_eq!(
        r.rows[0][0],
        common::values::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)])
    );
}

// AggregationAcceptance 696: a subquery expression's body may aggregate
// over an outer variable the outer projection groups by.
#[test]
fn subquery_expression_aggregates_over_outer_grouping_key() {
    let mut c = connection();
    c.query("CREATE ({p: 1}), ({p: 1}), ({p: 1}), ({p: 1})")
        .unwrap();
    let r = c
        .query("MATCH (a) RETURN a, COUNT { RETURN a.p + 1 + count(a) } + count(a) AS cnt")
        .unwrap();
    assert_eq!(r.rows.len(), 4, "one group per node: {:?}", r.rows);
    for row in &r.rows {
        assert_eq!(row[1], Value::Int(2), "cnt: {row:?}");
    }
    // The twin that must keep failing: the outer projection groups by
    // `a.p`, not `a`, so the body's `a` reference is non-grouping.
    let err =
        err_text(c.query("MATCH (a) RETURN a.p, COUNT { RETURN a.p + 1 + count(a) } + count(a)"));
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "non-grouping subquery reference: {err}"
    );
}

// AggregationAcceptance 769/771/869: a CALL subquery's imports are
// per-row constants — usable inside the body's aggregations without
// grouping by them, present even in the keyless empty group.
#[test]
fn call_subquery_imports_are_constants_in_aggregations() {
    let mut c = connection();
    let r = c
        .query(
            "WITH 0.2 AS tax \
             CALL (tax) { UNWIND [] AS y RETURN sum(y) + tax AS res } \
             RETURN res",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], Value::Float(0.2));

    let mut c = connection();
    c.query("CREATE ({p: 1}), ({p: 2})").unwrap();
    let r = c
        .query(
            "MATCH (a) \
             CALL (a) { UNWIND [] AS y RETURN sum(y) + a.p AS res } \
             RETURN a.p AS p, res",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 2, "rows: {:?}", r.rows);

    let r = c
        .query(
            "MATCH (a) \
             CALL (a) { UNWIND [] AS y RETURN a{t: a.p, cnt: collect(y)} AS res } \
             RETURN a.p AS p, res",
        )
        .unwrap();
    assert_eq!(
        r.rows.len(),
        2,
        "map projection over an import: {:?}",
        r.rows
    );
    let Value::Map(res) = &r.rows[0][1] else {
        panic!("res must be a map: {:?}", r.rows[0][1])
    };
    assert_eq!(res["cnt"], common::values::list(vec![]));
}

// The floor the relaxation must not cross (MatchWhere1 [15]): aggregation
// in a MATCH WHERE stays invalid.
#[test]
fn match_where_aggregation_stays_rejected() {
    let mut c = connection();
    let err = err_text(c.query("MATCH (a) WHERE count(a) > 10 RETURN a"));
    assert!(err.contains("InvalidAggregation"), "{err}");
}

// REL8-2592: the same rejection reaches the spellings that used to slip
// past it — an aggregate hidden behind a boolean constant fold
// (`OR true` / `AND false`) or behind the planner's QPP exemption (a
// quantified path pattern in the same MATCH), which failed only at
// execution on a populated graph and silently accepted on an empty one.
#[test]
fn match_where_aggregation_rejects_through_constant_folds_and_qpps() {
    let mut c = connection();
    for query in [
        "MATCH (n1:Person) WHERE (count(*) > 1) OR true RETURN n1.name",
        "MATCH (n1:Person) WHERE false AND (count(*) > 1) RETURN n1.name",
        "MATCH (:Genre)-[:IN_GENRE*2]-(n1:Person) WHERE (count(*) > 1) OR true RETURN n1.name",
        "MATCH (n:Person)-[:KNOWS*1..2]->(m) WHERE count(*) > 1 RETURN n",
        "MATCH (n:Person)-[:KNOWS*1..2]->(m) WHERE n.age > count(*) RETURN n",
        // The agreeing non-constant shape, unchanged.
        "MATCH (n1:Person) WHERE (count(*) > 1) OR (n1.name = 'x') RETURN n1.name",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("InvalidAggregation: aggregations are not allowed in WHERE"),
            "{query}: {err}"
        );
    }
    // The legal neighbours stay legal: a plain aggregation, one beside
    // the same constant-folded boolean, the aggregating WHERE of an
    // aggregating WITH (HAVING), and a QPP MATCH with a plain predicate.
    for query in [
        "MATCH (n) RETURN count(*) AS c",
        "MATCH (n) RETURN count(*) AS c, true OR false AS t",
        "MATCH (u:U) WITH u.v AS g, count(*) AS c WHERE count(*) > 2 RETURN collect(g) AS gs",
        "MATCH (n:Person)-[:KNOWS*1..2]->(m) WHERE n.age > 1 RETURN n",
    ] {
        c.query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    }
}

// The floor the relaxation must not cross (ReturnOrderBy2 [14] /
// ReturnOrderBy6 [5]): aggregation in ORDER BY of a non-aggregating,
// non-DISTINCT projection stays invalid, and a complex non-aggregate part
// mixed with aggregation stays ambiguous.
#[test]
fn non_aggregating_order_by_shapes_stay_rejected() {
    let mut c = connection();
    let err = err_text(c.query("MATCH (n) RETURN n.num1 ORDER BY max(n.num2)"));
    assert!(err.contains("InvalidAggregation"), "{err}");
    // A complex non-aggregate part that is NOT a projection item stays
    // ambiguous...
    let err = err_text(c.query(
        "MATCH (me)--(you) RETURN me.age + you.age AS agg, count(*) AS cnt \
         ORDER BY me.age + you.age * 2 + count(*)",
    ));
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "complex non-aggregate part: {err}"
    );
    // ...while the verbatim projected expression is a grouping key, so
    // decomposing it beside an aggregation is valid (ReturnOrderBy6 [5]).
    c.query(
        "MATCH (me)--(you) RETURN me.age + you.age, count(*) AS cnt \
         ORDER BY me.age + you.age + count(*)",
    )
    .unwrap();
}

// AggregationsInSubclauses [24]-[33]: an aggregation sub-expression of a
// subclause may not reference a name the same clause declares as a
// constant — inside or outside the aggregate call — while an alias of a
// variable-derived item stays referenceable (ReturnOrderBy6 [2]).
#[test]
fn same_clause_constant_declarations_are_rejected_in_subclause_aggregation() {
    let mut c = connection();
    for query in [
        "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
         WITH 1 AS a, 10 AS b, c, count(a) AS cnt ORDER BY sum(a) RETURN *",
        "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
         WITH 1 AS a, 10 AS b, c, count(a) AS cnt ORDER BY count(a) + a RETURN *",
        "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
         RETURN 1 AS y, 10 AS b, c, count(a) AS cnt ORDER BY sum(c) + y",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("cannot reference variables declared in the same clause"),
            "{query}: {err}"
        );
    }
    // A variable-derived alias (the TCK floor shape) and the verbatim
    // projected aggregation ([20]) stay valid.
    c.query("CREATE (:Person {age: 1})-[:KNOWS]->(:Person {age: 1})")
        .unwrap();
    let r = c
        .query(
            "MATCH (me:Person)--(you:Person) \
             RETURN me.age AS age, count(you.age) AS cnt ORDER BY age, age + count(you.age)",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1, "rows: {:?}", r.rows);
    let r = c
        .query(
            "WITH 10 AS a, 2 AS b, 5 AS c UNWIND [1, 2, 3] AS x \
             RETURN 1 AS a, 10 AS b, c, count(a) AS cnt ORDER BY count(a)",
        )
        .unwrap();
    assert_eq!(
        r.rows.len(),
        1,
        "verbatim projected aggregation: {:?}",
        r.rows
    );
}

// ProjectionSubclauseDeprecation [77]/[78]: `a.p AS a` re-introduces `a`
// from the outer variable — the deprecated ambiguous form, still valid in
// a subclause aggregation.
#[test]
fn outer_derived_reintroduction_stays_valid() {
    let mut c = connection();
    let r = c
        .query(
            "UNWIND [{a: {p: 1}, b: {p: 10}}, {a: {p: 2}, b: {p: 1}}] AS _row \
             WITH _row.a AS a, _row.b AS b \
             WITH a.p AS a, sum(b.p) AS s WHERE a + sum(b.p) > 0 RETURN a, s",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 2, "rows: {:?}", r.rows);
}

// The ADR-0453 documentation example: the deprecated ambiguous reference
// resolves to the projected value.
#[test]
fn order_by_aggregation_sorts_by_recomputed_value() {
    let mut c = connection();
    let r = c
        .query(
            "UNWIND [{a: {p: 2}}, {a: {p: 1}}] AS _row WITH _row.a AS a \
             RETURN a.p AS p, count(*) AS c ORDER BY sum(a.p) DESC",
        )
        .unwrap();
    let rows = rows_of(&r);
    assert_eq!(r.rows.len(), 2);
    assert_eq!(
        r.rows[0][0],
        Value::Int(2),
        "descending recomputed sum: {rows:?}"
    );
    assert_eq!(r.rows[0][1], Value::Int(1));
}

// A plain (non-aggregating) WHERE after a GROUP BY reads the grouping
// key's variable — the key the projection does not carry. The
// aggregation's seed retains what the predicate reads, so the
// post-aggregation filter answers from the group's key instead of an
// undefined variable.
#[test]
fn plain_where_after_group_by_reads_the_grouping_key() {
    let mut c = connection();
    let r = c
        .query(
            "UNWIND [{p: 1}, {p: 2}, {p: 3}] AS x WITH x AS a \
             WITH count(*) AS cnt GROUP BY a WHERE 1 + a.p > 3 RETURN cnt",
        )
        .unwrap();
    assert_eq!(r.rows.len(), 1, "rows: {:?}", r.rows);
    assert_eq!(r.rows[0][0], Value::Int(1), "the surviving group's count");
}

#[test]
fn explicit_group_by_rejects_non_grouping_outer_refs_in_subqueries() {
    let mut c = connection();
    c.query("CREATE (:Item {a: 1, b: 10, age: 5})").unwrap();

    for query in [
        "MATCH (n:Item) RETURN COLLECT { RETURN n } AS xs GROUP BY ()",
        "MATCH (n:Item) WITH COLLECT { RETURN n } AS xs GROUP BY () RETURN xs",
        "MATCH (n:Item) RETURN COLLECT { MATCH (m:Item) RETURN n } AS xs GROUP BY ()",
        "MATCH (n:Item) WITH COLLECT { MATCH (m:Item) RETURN n } AS xs GROUP BY () RETURN xs",
        "MATCH (n:Item) RETURN COLLECT { MATCH (m:Item) RETURN count(n.age) GROUP BY () } AS xs GROUP BY ()",
        "MATCH (n:Item) WITH COLLECT { MATCH (m:Item) RETURN count(n.age) GROUP BY () } AS xs GROUP BY () RETURN xs",
        "MATCH (n:Item) RETURN n.a AS a, COLLECT { RETURN n.b } AS bs GROUP BY n.a",
        "MATCH (n:Item) WITH n.a AS a, COLLECT { RETURN n.b } AS bs GROUP BY n.a RETURN a, bs",
        // Implicit grouping: subquery body reads outer `a` rather than inset key `a.a`.
        "MATCH (a:Item) RETURN a.a AS x, COUNT { RETURN a.a + 1 } + count(a) AS cnt",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("AmbiguousAggregationExpression"),
            "{query}: expected AmbiguousAggregationExpression, got: {err}"
        );
    }

    // Projection aliases (`x`) and unbound names (`nonexistent`) are not in
    // scope inside a projection's own subquery expression.
    for query in [
        "MATCH (n:Item) RETURN n.a AS x, COLLECT { RETURN x } AS xs GROUP BY n.a",
        "MATCH (n:Item) WITH n.a AS x, COLLECT { RETURN x } AS xs GROUP BY n.a RETURN x, xs",
        "MATCH (n:Item) RETURN COLLECT { MATCH (m:Item) RETURN nonexistent } AS xs GROUP BY ()",
        "MATCH (n:Item) WITH COLLECT { MATCH (m:Item) RETURN nonexistent } AS xs GROUP BY () RETURN xs",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("UndefinedVariable"),
            "{query}: expected UndefinedVariable, got: {err}"
        );
    }
}

#[test]
fn explicit_group_by_rejects_grouping_element_reaching_aggregation_alias() {
    let mut c = connection();
    for query in [
        "MATCH (a) RETURN a.p AS k, count(*) AS a GROUP BY k",
        "MATCH (a) WITH a.p AS k, count(*) AS a GROUP BY k RETURN k, a",
        "MATCH (a) RETURN count(a) AS cnt GROUP BY cnt",
        "MATCH (a) WITH count(a) AS cnt GROUP BY cnt RETURN cnt",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("InvalidAggregation"),
            "{query}: expected InvalidAggregation, got: {err}"
        );
    }
}

#[test]
fn explicit_group_by_accepts_subquery_grouping_keys_and_fresh_pattern_bindings() {
    let mut c = connection();
    c.query("CREATE (:Box {p: 1}), (:Box {p: 2})").unwrap();

    // Inset property grouping key inside COUNT { ... } matches even after
    // property-key token resolution.
    let r = c
        .query(
            "UNWIND [{a: {p: 1}, c: 10}, {a: {p: 1}, c: 20}, {a: {p: 2}, c: 30}] AS r \
             WITH r.a AS a, r.c AS c \
             RETURN COUNT { UNWIND range(1, a.p) AS x RETURN x } AS n, count(c) AS cnt \
               GROUP BY a.p \
             ORDER BY n",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(1), Value::Int(2)],
            vec![Value::Int(2), Value::Int(1)],
        ]
    );

    // Under explicit GROUP BY (), `MATCH (n:Box)` inside COLLECT { ... } binds `n`
    // fresh rather than reading the ungrouped outer `n`.
    let r = c
        .query(
            "MATCH (n:Box) \
             RETURN COLLECT { MATCH (n:Box) RETURN n.p ORDER BY n.p } AS ps, count(n) AS cnt \
               GROUP BY ()",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![vec![
            Value::List(vec![Value::Int(1), Value::Int(2)].into()),
            Value::Int(2),
        ]]
    );
}

#[test]
fn post_projection_subclause_accepts_compound_properties_of_grouped_variable() {
    let mut c = connection();
    c.query("CREATE (:Entry {name: 'b', x: 1}), (:Entry {name: 'a', x: 2})")
        .unwrap();

    // Chained property (`n.a.b`) in ORDER BY / WITH ... WHERE over a grouped map variable.
    let r = c
        .query(
            "UNWIND [{id: 2, a: {b: 2}}, {id: 1, a: {b: 1}}] AS n \
             RETURN n.id AS id, count(*) AS c GROUP BY n ORDER BY n.a.b",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(1), Value::Int(1)],
            vec![Value::Int(2), Value::Int(1)],
        ]
    );

    let r = c
        .query(
            "UNWIND [{a: {b: 2}}, {a: {b: 1}}] AS n \
             WITH n, count(*) AS c GROUP BY n WHERE n.a.b > 1 \
             RETURN n.a.b AS b, c",
        )
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(2), Value::Int(1)]]);

    // Computed property (`properties(n).name`) and indexed-chain (`n.list[0].name`).
    let r = c
        .query(
            "MATCH (n:Entry) \
             RETURN n.name AS name, count(*) AS c GROUP BY n ORDER BY properties(n).name",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::String("a".into()), Value::Int(1)],
            vec![Value::String("b".into()), Value::Int(1)],
        ]
    );

    let r = c
        .query(
            "UNWIND [{id: 2, list: [{name: 'z'}]}, {id: 1, list: [{name: 'a'}]}] AS n \
             RETURN n.id AS id, count(*) AS c GROUP BY n ORDER BY n.list[0].name",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(1), Value::Int(1)],
            vec![Value::Int(2), Value::Int(1)],
        ]
    );

    // Negative cases: when only `n.x` is grouped (not `n`), compound properties
    // referencing `n` stay rejected in both ORDER BY and WITH ... WHERE.
    for query in [
        "MATCH (n:Entry) RETURN n.x AS x, count(*) AS c GROUP BY n.x ORDER BY properties(n).name",
        "UNWIND [{x: 1, a: {b: 2}}] AS n RETURN n.x AS x, count(*) AS c GROUP BY n.x ORDER BY n.a.b",
        "UNWIND [{x: 1, a: {b: 2}}] AS n WITH n.x AS x, count(*) AS c GROUP BY n.x WHERE n.a.b > 0 RETURN x, c",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("UndefinedVariable"),
            "{query}: expected UndefinedVariable, got: {err}"
        );
    }
}

#[test]
fn order_by_restates_a_complex_explicit_grouping_key() {
    let mut c = connection();
    c.query(
        "CREATE (:G {p: 1, x: 20, q: 100}), \
                (:G {p: 1, x: 20, q: 50}), \
                (:G {p: 1, x: 5, q: 10}), \
                (:G {p: -1, x: 1, q: 7}), \
                (:G {p: 2, x: 1, q: 3})",
    )
    .unwrap();

    // ORDER BY referencing a complex explicit GROUP BY key verbatim (`a.x + 1`).
    let q1 = "MATCH (a:G) \
              WITH a.p AS p, a.p + sum(a.q) AS value \
                GROUP BY p, a.x + 1 \
                ORDER BY p ASCENDING, a.x + 1 ASCENDING \
                WHERE a.p > 0 \
              RETURN value, p";
    c.query(&format!("EXPLAIN {q1}")).unwrap();
    let r = c.query(q1).unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(11), Value::Int(1)],
            vec![Value::Int(151), Value::Int(1)],
            vec![Value::Int(5), Value::Int(2)],
        ]
    );

    // WHERE referencing a complex explicit GROUP BY key verbatim (`a.x > 10`).
    let q_where = "MATCH (a:G) \
                   WITH a.p AS p, sum(a.q) AS total \
                     GROUP BY p, a.x > 10 \
                     WHERE a.x > 10 \
                   RETURN p, total";
    c.query(&format!("EXPLAIN {q_where}")).unwrap();
    let r = c.query(q_where).unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(1), Value::Int(150)]]);

    // Negative cases: non-grouping ORDER BY / WHERE references stay rejected.
    for query in [
        "MATCH (a:G) WITH a.p AS p, sum(a.q) AS value GROUP BY p, a.x + 1 ORDER BY a.x RETURN value, p",
        "MATCH (a:G) WITH a.p AS p, sum(a.q) AS value GROUP BY p, a.x + 1 ORDER BY (a.x + 1) + 1 RETURN value, p",
        "MATCH (a:G) WITH a.p AS p, sum(a.q) AS value GROUP BY p, a.x + 1 ORDER BY a.q RETURN value, p",
        "MATCH (a:G) WITH a.p AS p, sum(a.q) AS total GROUP BY p, a.x > 10 WHERE a.x > 5 RETURN p, total",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("UndefinedVariable"),
            "{query}: expected UndefinedVariable, got: {err}"
        );
    }
}

#[test]
fn star_with_explicit_group_by_covering_keys() {
    let mut c = connection();

    // Pure zero-aggregate `RETURN * GROUP BY a, b` where explicit keys cover `*`.
    let q2 = "WITH 1 AS a, 2 AS b RETURN * GROUP BY a, b";
    c.query(&format!("EXPLAIN {q2}")).unwrap();
    let r = c.query(q2).unwrap();
    assert_eq!(r.header.columns, vec!["a", "b"]);
    assert_eq!(r.rows, vec![vec![Value::Int(1), Value::Int(2)]]);

    let r = c
        .query(
            "UNWIND [[1, 2], [1, 2], [3, 4]] AS pair \
             WITH pair[0] AS a, pair[1] AS b \
             RETURN * GROUP BY a, b ORDER BY a",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(1), Value::Int(2)],
            vec![Value::Int(3), Value::Int(4)],
        ]
    );

    // `RETURN *, 10 AS x, count(*) AS cnt GROUP BY x, y ORDER BY x` where `10 AS x`
    // shadows incoming `x` and `y` covers the surviving `*` variable.
    let q3 = "WITH 1 AS x, 2 AS y RETURN *, 10 AS x, count(*) AS cnt GROUP BY x, y ORDER BY x";
    c.query(&format!("EXPLAIN {q3}")).unwrap();
    let r = c.query(q3).unwrap();
    assert_eq!(r.header.columns, vec!["cnt", "x", "y"]);
    assert_eq!(
        r.rows,
        vec![vec![Value::Int(1), Value::Int(10), Value::Int(2)]]
    );

    let r = c
        .query(
            "UNWIND [{x: 1, y: 2}, {x: 9, y: 2}, {x: 3, y: 4}] AS row \
             WITH row.x AS x, row.y AS y \
             RETURN *, 10 AS x, count(*) AS cnt GROUP BY x, y ORDER BY y",
        )
        .unwrap();
    assert_eq!(r.header.columns, vec!["cnt", "x", "y"]);
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(2), Value::Int(10), Value::Int(2)],
            vec![Value::Int(1), Value::Int(10), Value::Int(4)],
        ]
    );

    // Negative cases: uncovered `*` variables and mixed zero-aggregate `WITH *, n GROUP BY n`
    // (CollectListConcat s23) stay rejected.
    for query in [
        "WITH 1 AS a, 2 AS b RETURN * GROUP BY a",
        "WITH 1 AS x, 2 AS y, 3 AS z RETURN *, 10 AS x, count(*) AS cnt GROUP BY x, y",
        "WITH 1 AS x, 2 AS y RETURN *, x + 1 AS x, count(*) AS cnt GROUP BY y",
        "MATCH (n) WITH *, n GROUP BY n RETURN n",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("AmbiguousAggregationExpression"),
            "{query}: expected AmbiguousAggregationExpression, got: {err}"
        );
    }

    // Undefined GROUP BY variable stays rejected.
    let err = err_text(c.query("WITH 1 AS a RETURN * GROUP BY a, missing"));
    assert!(
        err.contains("UndefinedVariable"),
        "expected UndefinedVariable, got: {err}"
    );
}
