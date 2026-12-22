use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{err_text, rows, run};

#[test]
fn count_collect_and_exists_subqueries_are_scalar_expressions() {
    let mut connection = connection();
    connection
        .query("CREATE (:N {v: 1})-[:R]->(:N {v: 2})")
        .unwrap();

    let result = connection
        .query(
            "MATCH (n:N {v: 1}) RETURN \
             COUNT { MATCH (n)-[:R]->(m) } AS count, \
             COLLECT { MATCH (n)-[:R]->(m) RETURN m.v } AS values, \
             EXISTS { MATCH (n)-[:R]->() } AS exists",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![
            Value::Int(1),
            Value::List(vec![Value::Int(2)].into()),
            Value::Bool(true),
        ]]
    );
}

#[test]
fn scoped_optional_call_and_return_star_compose() {
    let mut connection = connection();
    let result = connection
        .query(
            "WITH 1 AS a \
             CALL (a) { WITH a AS x RETURN * } \
             OPTIONAL CALL (a) { WITH a WHERE false RETURN a + 1 AS missing } \
             RETURN a, x, missing",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Value::Int(1), Value::Int(1), Value::Null]]
    );

    connection
        .query("CREATE (:Person {name: 'Alice'})")
        .unwrap();
    let result = connection
        .query("MATCH (n:Person) CALL (n) { RETURN n.name AS nm } RETURN nm")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::String("Alice".into())]]);

    // ADR-0116 §3: `graph.byName` is composite-only; as a `USE` target it
    // fails with CE's 42N72 text, even with the selector variable imported
    // by the scope clause.
    let err = connection
        .query(
            "WITH 'neo4j' AS g \
             CALL (g) { USE graph.byName(g) RETURN 1 AS ignored } \
             RETURN g",
        )
        .unwrap_err()
        .to_string();
    assert!(
        err.ends_with(
            "Dynamic graph lookup not allowed here. This feature is only available on composite databases.\nAttempted to access graph graph.byName(g)"
        ),
        "{err}"
    );
}

#[test]
fn next_conditional_let_filter_and_foreach_execute() {
    let mut connection = connection();
    let result = connection
        .query("UNWIND [1, 2] AS x RETURN x NEXT LET y = x + 1 FILTER y > 2 RETURN y")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(3)]]);

    let result = connection
        .query("WHEN true THEN { RETURN 1 AS x } ELSE { RETURN 2 AS x }")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);

    connection
        .query("FOREACH (x IN [1, 2] | CREATE (:Loop {v: x}))")
        .unwrap();
    let result = connection
        .query("MATCH (n:Loop) RETURN collect(n.v) AS values")
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Value::List(vec![Value::Int(1), Value::Int(2)].into())]]
    );

    let result = connection
        .query(
            "LET a = 1 \
             CALL (a) { RETURN a + 1 AS b NEXT RETURN a + b AS c } \
             RETURN a, c, COLLECT { RETURN a + 1 AS b NEXT RETURN a + b AS d } AS collected",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![
            Value::Int(1),
            Value::Int(3),
            Value::List(vec![Value::Int(3)].into()),
        ]]
    );
}

#[test]
fn call_in_transactions_batches_and_reports_status() {
    let mut connection = connection();
    let result = connection
        .query(
            "UNWIND [1, 2, 3] AS x \
             CALL (x) { CREATE (:Batch {v: x}) RETURN x AS y } \
             IN TRANSACTIONS OF 2 ROWS ON ERROR CONTINUE REPORT STATUS AS status \
             RETURN y, status.committed AS committed, status.transactionId AS tx",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 3);
    assert!(result.rows.iter().all(|row| row[1] == Value::Bool(true)));
    assert_eq!(result.rows[0][2], result.rows[1][2]);
    assert_ne!(result.rows[1][2], result.rows[2][2]);
}

#[test]
fn optional_builtin_procedures_preserve_or_pad_rows() {
    let mut connection = connection();
    connection.query("CREATE (:Person)").unwrap();
    let result = connection
        .query("WITH 1 AS x OPTIONAL CALL db.labels() YIELD label RETURN x, label")
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Value::Int(1), Value::String("Person".into())]]
    );
    connection
        .query("WITH 1 AS x OPTIONAL CALL db.createLabel('Unused') RETURN x")
        .unwrap();
}

/// LABS-198: an import-invariant `CALL { }` body (imports only ever
/// pass through under their own name) is executed once and shared across
/// outer rows, not re-run per row. These tests pin row-equivalence with
/// per-row semantics plus a generous wall-clock bound for the shared path.
#[test]
fn chained_aggregation_subquery_matches_flat_query() {
    let mut connection = connection();
    connection
        .query("UNWIND range(1,1000) AS i CREATE (:N {v: i % 10})")
        .unwrap();

    let shared = connection
        .query(
            "UNWIND range(1,20) AS i \
             CALL { WITH i MATCH (n:N) WITH i, count(*) AS c WITH sum(c) AS s RETURN s } \
             RETURN i, s ORDER BY i",
        )
        .unwrap();
    assert_eq!(shared.rows.len(), 20);
    assert!(shared.rows.iter().all(|row| row[1] == Value::Int(1000)));

    // Correlated bodies keep per-row semantics.
    let correlated_rows = connection
        .query(
            "UNWIND range(0,9) AS v \
             CALL { WITH v MATCH (n:N {v: v}) RETURN count(*) AS c } \
             RETURN v, c ORDER BY v",
        )
        .unwrap();
    assert_eq!(correlated_rows.rows.len(), 10);
    assert!(correlated_rows
        .rows
        .iter()
        .all(|row| row[1] == Value::Int(100)));

    // The shared path must not take noticeably longer than one body
    // execution; per-row execution of this shape costs outer_rows x a
    // full label scan (several seconds even on fast hardware, LABS-198's
    // 18x). The bound is deliberately two orders of magnitude above the
    // shared path's measured time to stay stable on loaded CI machines.
    connection
        .query("UNWIND range(1,5000) AS i CREATE (:M {v: i % 10})")
        .unwrap();
    let start = std::time::Instant::now();
    let result = connection
        .query(
            "UNWIND range(1,2000) AS i \
             CALL { WITH i MATCH (m:M) WITH i, count(*) AS c WITH sum(c) AS s RETURN s } \
             RETURN sum(s) AS total",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(10_000_000)]]);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "import-invariant CALL subquery took {:?} — per-row re-execution regression",
        start.elapsed()
    );
}

/// LABS-198 follow-up guard: a pattern variable naming the import is a
/// correlation (CIP-71 scenario 17 shape) and must keep per-row results.
#[test]
fn pattern_variable_correlation_stays_per_row() {
    let mut connection = connection();
    connection
        .query(
            "CREATE (:Person {name: 'Ada'})-[:FRIEND]->(:Person {name: 'Bob'})-[:FRIEND]->(:Person {name: 'Carl'})",
        )
        .unwrap();
    let result = connection
        .query(
            "MATCH (p:Person) \
             CALL (p) { MATCH (p)-[:FRIEND]->(f) RETURN count(f) AS degree } \
             RETURN p.name AS name, degree ORDER BY name",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![Value::String("Ada".into()), Value::Int(1)],
            vec![Value::String("Bob".into()), Value::Int(1)],
            vec![Value::String("Carl".into()), Value::Int(0)],
        ]
    );
}

/// The `UNWIND` source strip must keep a list that only a `CALL ( … )`
/// import list reads: the list is a row read even though no expression in
/// the suffix names it, so a stripped column would leave the clause's
/// planner scope without the binding it promises.
#[test]
fn call_import_list_keeps_the_unwind_source() {
    let mut connection = connection();
    let result = connection
        .query("WITH [1] AS xs UNWIND xs AS i CALL (xs) { RETURN 1 AS x } RETURN x")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);

    // The map-key strip (`UNWIND file.symbols AS row`) follows the same
    // rule: importing `file` needs the whole map, stripped key included.
    let result = connection
        .query(
            "WITH {symbols: [1, 2], path: '/a'} AS file \
             UNWIND file.symbols AS row \
             CALL (file) { RETURN file.path AS p } \
             RETURN row, p ORDER BY row",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![Value::Int(1), Value::String("/a".into())],
            vec![Value::Int(2), Value::String("/a".into())],
        ]
    );

    // A naked body reaches the row through its importing `WITH` (Neo4j
    // 42N62 without one), so the strip must keep `xs` for that import too.
    // Its `(*)` sibling takes the whole row.
    let result = connection
        .query("WITH [1] AS xs UNWIND xs AS i CALL { WITH xs RETURN size(xs) AS n } RETURN n")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}

/// An imported path variable seeds the body like any other binding (the
/// path is a row column, not a variable the row-shape passes may drop).
#[test]
fn imported_path_variable_seeds_the_body() {
    let mut connection = connection();
    connection.query("CREATE (:A)-[:R]->(:B)").unwrap();
    let result = connection
        .query("MATCH p = () CALL (p) { RETURN 1 AS x } RETURN x")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)], vec![Value::Int(1)]]);
}

/// An empty `OPTIONAL CALL … RETURN *` body null-pads the names its star
/// exports, so a following `CALL ( … )` import list still finds them.
#[test]
fn optional_call_return_star_null_pads_its_scope() {
    let mut connection = connection();
    let result = connection
        .query(
            "OPTIONAL CALL { MATCH (m:Missing) RETURN * } \
             CALL (m) { RETURN 1 AS x } \
             RETURN x",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}

/// An `OPTIONAL CALL (*) { … }` empty body pads only the genuinely new
/// columns: `(*)` imports every outer name (the merge path's excluded set),
/// so the outer values survive the null-pad and only the body's own export
/// (`extra`) is null.
#[test]
fn optional_wildcard_call_null_pad_keeps_outer_values() {
    let mut connection = connection();
    let result = connection
        .query(
            "UNWIND [1] AS m \
             OPTIONAL CALL (*) { MATCH (m2:Missing) RETURN *, 42 AS extra } \
             RETURN m, extra",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1), Value::Null]]);
}

/// A `CALL { … RETURN *, <expr> AS extra }` exports the star's names
/// *and* the explicit item — the export set is the RETURN's whole column
/// list, not the star scope alone (which dropped `extra`). A scope clause
/// declares the import, so the body's `WITH m AS a` is an ordinary
/// projection (a naked importing WITH may not alias — 42I28, live
/// Neo4j). The call may no longer *conclude* the statement (REL8-2594),
/// so the export set is read through the following `RETURN`.
#[test]
fn followed_call_return_star_keeps_its_explicit_items() {
    let mut connection = connection();
    let result = connection
        .query(
            "UNWIND [1] AS m CALL (m) { WITH m AS a RETURN *, a + 1 AS extra } \
                RETURN a, extra",
        )
        .unwrap();
    assert_eq!(
        result.header.columns,
        vec!["a".to_string(), "extra".to_string()]
    );
    assert_eq!(result.rows, vec![vec![Value::Int(1), Value::Int(2)]]);
}

/// The `OPTIONAL CALL` null-pad takes the same export set: a body that
/// produced no rows still binds `extra`, so a following `CALL (extra) { … }`
/// import list finds the name its planner scope promises instead of failing
/// the import invariant.
#[test]
fn optional_call_return_star_null_pads_its_explicit_items() {
    let mut connection = connection();
    let result = connection
        .query(
            "OPTIONAL CALL { MATCH (m:Missing) RETURN *, 1 AS extra } \
             CALL (extra) { RETURN 2 AS y } \
             RETURN y",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(2)]]);
}

/// A `WHERE` filter of a sink-projected `WITH` evaluates its expression
/// subqueries on rows the match sink already projected. The subquery body
/// must start from its own scope, not inherit the sink's parked internal
/// columns (which made the body's projection skip items it never
/// evaluated).
#[test]
fn count_subquery_in_a_sink_projected_where_runs() {
    let mut connection = connection();
    connection
        .query("CREATE (:A)-[:R]->(:B), (:A)-[:R]->(:B)")
        .unwrap();
    let result = connection
        .query(
            "MATCH p = () \
             WITH DISTINCT p WHERE COUNT { WITH p AS a } >= 0 \
             RETURN p",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 4);
}

/// An expression subquery imports the enclosing scope implicitly, and an
/// imported name stays a grouping key of the body's aggregating `WITH`:
/// `WITH COUNT(*) AS agg` over an emptied input therefore yields no row,
/// not the identity row, so the `RETURN agg + g` result is empty
/// (`Collect/Count/ExistsExpression` "Should not use outer scope variables
/// as grouping variables in aggregations dependency").
#[test]
fn expression_subquery_import_is_a_grouping_key_of_an_aggregating_with() {
    let mut connection = connection();
    let result = connection
        .query(
            "WITH 1 AS g, 2 AS h \
             RETURN COLLECT { \
                 UNWIND [1,2,3] AS x \
                 WITH * WHERE x < 0 \
                 WITH COUNT(*) AS agg \
                 RETURN agg + g \
             } AS x",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::List(Vec::new().into())]]);

    let result = connection
        .query(
            "WITH 1 AS g, 2 AS h \
             RETURN COUNT { \
                 UNWIND [1,2,3] AS x \
                 WITH * WHERE x < 0 \
                 WITH COUNT(*) AS agg \
                 RETURN agg + g \
             } AS x",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(0)]]);

    let result = connection
        .query(
            "WITH 1 AS g, 2 AS h \
             RETURN EXISTS { \
                 UNWIND [1,2,3] AS x \
                 WITH * WHERE x < 0 \
                 WITH COUNT(*) AS agg \
                 RETURN agg + g \
             } AS x",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Bool(false)]]);
}

/// A `CALL` subquery's explicit import is a live scope, not a `WITH` item:
/// the same emptied-input aggregation keeps its identity row, so `x + c`
/// answers `x` (`SubqueryAcceptance` "Non-grouping aggregation with empty
/// driving table should output a single row").
#[test]
fn call_subquery_import_keeps_the_non_grouping_identity_row() {
    let mut connection = connection();
    let result = connection
        .query(
            "UNWIND [0, 1, 2] AS x \
             CALL(x) { \
                 UNWIND range(1, 3) AS i \
                 WITH i WHERE i < 0 \
                 WITH count(*) AS c \
                 RETURN x + c AS result \
             } \
             RETURN x, result",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![Value::Int(0), Value::Int(0)],
            vec![Value::Int(1), Value::Int(1)],
            vec![Value::Int(2), Value::Int(2)],
        ]
    );
}

/// The star-promotion policy, pinned: a name bundled into a
/// larger WITH item list alongside a `*` is NOT promoted to star-visible,
/// so a correlated `CALL (x) { WITH x, * RETURN * }` finds no star-visible
/// variable and fails `NoVariablesInScope`. (Pre-change, the promotion
/// made the body re-export `x`, which the outer-scope collision check
/// then rejected as an
/// outer-scope collision — both reject the shape, this pins which error
/// owns it now.)
#[test]
fn rule10_star_bundling_disqualifies_promotion() {
    let mut connection = connection();
    let err = connection
        .query("WITH 1 AS x CALL (x) { WITH x, * RETURN * } RETURN x")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("RETURN * is not allowed when there are no variables in scope"),
        "{err}"
    );
}

/// A conditional NEXT stage's branch bodies see the prior stage's exports
/// (CIP-213 carry), pinned (LABS-518): the predicates were always checked
/// against `imported ∪ carry`, and the bodies now get the same visibility.
#[test]
fn conditional_next_stage_bodies_see_prior_stage_exports() {
    let mut connection = connection();
    let result = connection
        .query(
            "CALL () { \
                 RETURN 1 AS a \
                 NEXT WHEN a > 0 THEN RETURN a + 1 AS b ELSE RETURN 0 AS b \
             } \
             RETURN b",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(2)]]);

    let result = connection
        .query(
            "CALL () { \
                 RETURN 1 AS a \
                 NEXT WHEN a > 5 THEN RETURN a + 1 AS b ELSE RETURN 0 AS b \
             } \
             RETURN b",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(0)]]);
}

/// LABS-712: a `CALL { … }` body's row projection is classified over its
/// FINAL stage, like every other trailing-clause question. A write-first
/// body whose NEXT stage returns projects that stage's rows; the first-stage
/// classification took the unit-body pass-through and dropped them.
#[test]
fn call_body_projects_rows_of_its_final_stage() {
    let mut connection = connection();
    let result = connection
        .query("CALL { CREATE (n:T) NEXT RETURN 1 AS x } RETURN x")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}

/// LABS-712: a row-less conditional branch declares its FINAL stage's
/// projection columns — the same stage its row classification reads (the
/// old first-stage read declared the write's empty shape).
#[test]
fn conditional_branch_columns_come_from_its_final_stage() {
    let mut connection = connection();
    let result = connection
        .query(
            "CALL () { \
                 UNWIND [] AS a RETURN a \
                 NEXT WHEN a > 0 THEN CREATE (m:T) NEXT RETURN 1 AS x \
             } \
             RETURN x",
        )
        .unwrap();
    assert_eq!(result.header.columns, vec!["x".to_string()]);
}

/// Neo4j 42N21: every RETURN item a CALL subquery body projects must be
/// aliased, unless it is a bare variable or a map projection over one.
/// `COUNT { RETURN 5 }` is not a CALL subquery and keeps its unaliased item.
#[test]
fn call_subquery_return_items_must_be_aliased() {
    let mut connection = connection();
    for query in [
        "CALL () { RETURN 5 } RETURN 5 AS five",
        "CALL { RETURN 1 + 1 } RETURN *",
        "CALL () { MATCH (n) RETURN 5 + 5 } RETURN *",
    ] {
        let error = connection.query(query).unwrap_err();
        assert!(
            error.to_string().contains("must be aliased"),
            "{query}: {error}"
        );
    }
    // Aliased items, bare variables, `RETURN *` and map projections stay
    // legal.
    connection
        .query("CALL () { RETURN 1 AS x } RETURN x")
        .unwrap();
    connection
        .query("CALL { WITH 1 AS x RETURN * } RETURN x")
        .unwrap();
    connection
        .query("CALL () { MATCH (n) RETURN n {.prop} } RETURN n")
        .unwrap();
    connection.query("RETURN COUNT { RETURN 5 } AS c").unwrap();
}

/// LABS-816 guard: a nested body inside a naked `CALL { }` arm sees the arm's
/// scope directly, so a `WITH` inside a correlated subquery must not drop the
/// arm's imported name. An earlier cut of the 42N62 import check rejected this
/// query ("Variable `x` not defined") by re-deriving a fresh scope at every
/// nested statement; the live check (`validate_call_body`) seeds one scope
/// per arm.
#[test]
fn naked_call_nested_body_keeps_its_scope() {
    let mut connection = connection();
    connection
        .query("CREATE (:N {v: 1})-[:R]->(:N {v: 2})")
        .unwrap();

    let result = connection
        .query(
            "WITH 1 AS x \
             CALL { WITH x MATCH (n:N) \
                    WHERE EXISTS { MATCH (m) WITH m RETURN m } \
                    RETURN n.v AS v } \
             RETURN v",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 2);
}

/// LABS-816 guard: each `UNION` arm of a naked `CALL { }` body imports its
/// own names. An earlier cut of the 42N62 import check rejected this query on
/// arm 2's `WITH y` by checking every arm against the previous arm's scope; the
/// live check seeds each arm from its own leading clause.
#[test]
fn naked_call_union_arms_import_their_own_names() {
    let mut connection = connection();
    let result = connection
        .query(
            "WITH 1 AS x, 2 AS y \
             CALL { WITH x RETURN x AS a UNION ALL WITH y RETURN y AS a } \
             RETURN a ORDER BY a",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]]);
}

/// LABS-816 guard: a naked `CALL { }` arm starts with no outer variables in
/// scope — only its leading importing `WITH` pulls them in — and a later
/// `WITH` that drops an import, even one whose own items carry a subquery,
/// makes the dropped name unreadable again (Neo4j 42N62).
#[test]
fn naked_call_unimported_or_dropped_names_are_rejected() {
    let mut connection = connection();
    for query in [
        "WITH 1 AS x CALL { RETURN x AS v } RETURN v",
        "WITH 1 AS x CALL { WITH x MATCH (n:N) WITH n, COUNT { MATCH (m) RETURN m } AS c \
         RETURN x AS y } RETURN y",
        "WITH 1 AS x, 2 AS y CALL { WITH x, COUNT { MATCH (m) RETURN m } AS c \
         MATCH (n) WHERE n.v = y RETURN c } RETURN c",
    ] {
        let err = connection
            .query(query)
            .expect_err(&format!("must be rejected: {query}"));
        assert!(
            format!("{err:?}").contains("not defined"),
            "{query}: unexpected error {err:?}"
        );
    }
}

/// UNION part-0 dedup through the subquery fold (LABS-852): the body's
/// union mode is derived once, so the first arm's own duplicates collapse
/// in first-seen order against the same set the later arms retain
/// against — no fresh-set rebuild at the first joiner.
#[test]
fn union_in_a_call_body_dedups_the_first_arm_in_first_seen_order() {
    let mut connection = connection();
    let result = connection
        .query(
            "CALL { UNWIND [2, 1, 2, 1] AS x RETURN x \
             UNION UNWIND [1, 3, 2] AS y RETURN y AS x } \
             RETURN x",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![Value::Int(2)],
            vec![Value::Int(1)],
            vec![Value::Int(3)]
        ]
    );
}

/// A mixed `UNION` / `UNION ALL` chain inside a subquery expression body —
/// a body the planner's stage validation never sees — fails with the
/// planner's own typed composition error, never a worker panic.
#[test]
fn mixed_union_joiners_in_subquery_expression_bodies_fail_typed() {
    let mut connection = connection();
    for query in [
        "RETURN COUNT { RETURN 1 AS x UNION RETURN 1 AS x UNION ALL RETURN 2 AS x } AS c",
        "RETURN COLLECT { RETURN 1 AS x UNION RETURN 1 AS x UNION ALL RETURN 2 AS x } AS c",
    ] {
        let err = connection.query(query).unwrap_err().to_string();
        assert!(
            err.contains("InvalidClauseComposition: mixing UNION and UNION ALL"),
            "{query}: {err}"
        );
    }
}

/// A UNION arm whose final clause is a projecting CALL subquery exports the
/// body's columns (plus whatever was already in scope), and an arm that
/// filters to zero rows still matches the other arm's shape — the
/// position upstream's acceptance corpus pins as legal, outside the
/// conclude rule's scope (an arm is not the query's own conclusion; the
/// last arm's `RETURN` is).
#[test]
fn union_arm_ending_in_a_projection_call_exports_the_body_columns() {
    let mut connection = connection();
    let result = connection
        .query(
            "CALL () { RETURN 1 AS data } \
             UNION ALL \
             WITH * WHERE false CALL () { RETURN 2 AS data } RETURN *",
        )
        .unwrap();
    assert_eq!(result.header.columns, vec!["data".to_string()]);
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}

/// A CALL body's projection is decided by its true *final* stage: a body
/// with two or more NEXT stages before its RETURN still projects. The
/// planner's `query_projects` once followed a single `next` hop and falsely
/// rejected this shape.
#[test]
fn call_body_with_multiple_next_stages_projects_its_final_stage() {
    let mut connection = connection();
    let result = connection
        .query(
            "CALL () { RETURN 1 AS data } \
             UNION ALL \
             CALL () { CREATE (:L) NEXT CREATE (:M) NEXT RETURN 2 AS data } \
             RETURN *",
        )
        .unwrap();
    assert_eq!(result.header.columns, vec!["data".to_string()]);
    assert_eq!(result.rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]]);
}

/// A standalone `<order by and page statement>` opening a `CALL` subquery
/// body is the page horizon, not an importing `WITH`: live accepts
/// `CALL { ORDER BY 1 RETURN 1 AS x }` (with the scopeless-subquery
/// deprecation) while `CALL { WITH * ORDER BY 1 RETURN 1 AS x }` is the
/// importing-`WITH` rejection. Lowering both to one `With` shape hid that
/// difference, so the page clause was refused as an importing WITH.
#[test]
fn a_page_statement_opens_a_subquery_body_without_importing() {
    let mut connection = connection();
    connection.query("CREATE (:A {x: 1}), (:A {x: 2})").unwrap();

    // Every page form is accepted at the body's head.
    for page in ["ORDER BY 1", "SKIP 0", "SKIP 1", "LIMIT 0", "LIMIT 1"] {
        run(
            &mut connection,
            &format!("MATCH (a:A) CALL {{ {page} RETURN 1 AS x }} RETURN x"),
        );
    }

    // The explicit importing WITH keeps its own rejection: the two are
    // different clauses to a reader of the plan, and to live.
    let err = connection
        .query("MATCH (a:A) CALL { WITH * ORDER BY 1 RETURN 1 AS x } RETURN x")
        .expect_err("an importing WITH with a page subclause stays refused");
    assert!(format!("{err}").contains("InvalidImportingWith"), "{err}");
}

/// LABS-1586: a `WITH p AS z WHERE z < 2` inside a `CALL` body must see
/// its own alias in the WHERE, exactly as at top level.
#[test]
fn aliased_with_where_inside_call_body_sees_the_alias() {
    let mut connection = connection();
    for q in [
        "CALL () { UNWIND [1, 2] AS p WITH p AS z WHERE z < 2 RETURN count(z) AS k } RETURN k",
        "UNWIND [1, 2] AS p WITH p AS z WHERE z < 2 RETURN count(z) AS k",
        "CALL { UNWIND [1, 2] AS p WITH p AS z WHERE z < 2 RETURN count(z) AS k } RETURN k",
    ] {
        assert_eq!(rows(&mut connection, q), vec![vec![Value::Int(1)]], "{q}");
    }
    // Unit form: the body writes, nothing returned.
    run(
        &mut connection,
        "CALL () { UNWIND [1, 2] AS p WITH p AS z WHERE z < 2 CREATE (:Z {v: z}) }",
    );
    assert_eq!(
        rows(&mut connection, "MATCH (n:Z) RETURN n.v"),
        vec![vec![Value::Int(1)]]
    );
    // A name neither incoming nor projected stays undefined.
    let err = err_text(
        connection.query("CALL () { UNWIND [1] AS p WITH p AS z WHERE q < 2 RETURN z } RETURN z"),
    );
    assert!(err.contains("not defined"), "{err}");
}

/// REL8-3818 (GitHub #2178): `WITH DISTINCT` inside `COLLECT {}` / `COUNT {}` /
/// `EXISTS {}` must carry outer bindings on `ExecScope` instead of rewriting
/// them onto `WITH` items, so neither referenced nor unreferenced outer lists
/// are hashed on every row.
#[test]
fn expression_subquery_with_distinct_avoids_outer_list_hashing() {
    let mut connection = connection();
    let prefix = "LET qv = [i IN range(0, 2047) | 0.001 * i] LET xs = range(1, 2000)";

    let start = std::time::Instant::now();
    assert_eq!(
        rows(
            &mut connection,
            &format!(
                "{prefix} RETURN size(COLLECT {{ UNWIND xs AS x WITH DISTINCT x RETURN x }}) AS n"
            ),
        ),
        vec![vec![Value::Int(2000)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            &format!("{prefix} RETURN COUNT {{ UNWIND xs AS x WITH DISTINCT x RETURN x }} AS n"),
        ),
        vec![vec![Value::Int(2000)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            &format!("{prefix} RETURN EXISTS {{ UNWIND xs AS x WITH DISTINCT x RETURN x }} AS ok"),
        ),
        vec![vec![Value::Bool(true)]]
    );
    // Previously each 2000-row subquery hashed the 2000-element `xs` and
    // 2048-element `qv` lists per row (~820 ms each in release, seconds in
    // debug). Without outer-variable hashing all three run in a few ms.
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "expected O(rows) distinct without hashing outer lists, took {:?}",
        start.elapsed()
    );
}

/// Outer variables remain visible past `WITH DISTINCT` inside expression
/// subqueries via `ExecScope` carry, without becoming part of the distinct key.
#[test]
fn expression_subquery_outer_binding_survives_with_distinct_star_and_next() {
    let mut connection = connection();

    // Outer variable read after `WITH DISTINCT x`.
    assert_eq!(
        rows(
            &mut connection,
            "WITH [1, 2, 2, 3] AS xs, 10 AS outer_k \
             RETURN COLLECT { UNWIND xs AS x WITH DISTINCT x RETURN x + outer_k } AS res",
        ),
        vec![vec![Value::List(
            vec![Value::Int(11), Value::Int(12), Value::Int(13)].into()
        )]]
    );

    // `WITH *` / `RETURN *` with outer variables.
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS a \
             RETURN COLLECT { UNWIND [1, 2] AS x WITH * WHERE x > 1 RETURN x + a } AS res",
        ),
        vec![vec![Value::List(vec![Value::Int(12)].into())]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS a RETURN COUNT { RETURN * } AS res"
        ),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS a RETURN EXISTS { RETURN * } AS res"
        ),
        vec![vec![Value::Bool(true)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS a RETURN COUNT { UNWIND [1, 2] AS x WITH * WHERE x > 1 RETURN * } AS res",
        ),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS a RETURN EXISTS { UNWIND [1, 2] AS x WITH * WHERE x = 2 RETURN * } AS res",
        ),
        vec![vec![Value::Bool(true)]]
    );

    // `NEXT` stage inside `COLLECT` / `COUNT` / `EXISTS` reading an outer variable.
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS outer_k \
             RETURN COLLECT { UNWIND [1, 2] AS x RETURN x NEXT RETURN x + outer_k } AS res",
        ),
        vec![vec![Value::List(
            vec![Value::Int(11), Value::Int(12)].into()
        )]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS outer_k \
             RETURN COUNT { UNWIND [1, 2] AS x RETURN x NEXT WITH x + outer_k AS y WHERE y > 11 RETURN y } AS res",
        ),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS outer_k \
             RETURN EXISTS { UNWIND [1, 2] AS x RETURN x NEXT WITH x + outer_k AS y WHERE y = 12 RETURN y } AS res",
        ),
        vec![vec![Value::Bool(true)]]
    );
}

/// Keyless aggregating `WITH` inside expression subqueries drops an empty
/// input (0 rows) when outer bindings are in scope — including over `MATCH`
/// patterns — emits 1 row on non-empty input, and never affects terminal
/// `RETURN count(*)` (which still returns `[0]` on empty input).
#[test]
fn expression_subquery_keyless_aggregating_with_empty_non_empty_and_terminal_return() {
    let mut connection = connection();
    run(&mut connection, "CREATE (:Item {v: 1}), (:Item {v: 2})");

    // Non-empty UNWIND input -> 1 row.
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN COLLECT { UNWIND [1, 2, 3] AS x WITH count(*) AS agg RETURN agg + g } AS res",
        ),
        vec![vec![Value::List(vec![Value::Int(13)].into())]]
    );

    // Empty MATCH input -> 0 rows (folded MATCH fast paths must honor EmptyKeylessAgg::Drop).
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN COLLECT { MATCH (n:NoSuchLabel) WITH count(n) AS agg RETURN agg + g } AS res",
        ),
        vec![vec![Value::List(Vec::new().into())]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN COUNT { MATCH (n:NoSuchLabel) WITH count(n) AS agg RETURN agg + g } AS res",
        ),
        vec![vec![Value::Int(0)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN EXISTS { MATCH (n:NoSuchLabel) WITH count(n) AS agg RETURN agg + g } AS res",
        ),
        vec![vec![Value::Bool(false)]]
    );

    // Non-empty MATCH input -> 1 row.
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN COLLECT { MATCH (n:Item) WITH count(n) AS agg RETURN agg + g } AS res",
        ),
        vec![vec![Value::List(vec![Value::Int(12)].into())]]
    );

    // Terminal `RETURN count(*)` on empty input still returns `[0]` / `1` / `true`.
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN COLLECT { UNWIND [1, 2] AS x WITH x WHERE x < 0 RETURN count(*) } AS res",
        ),
        vec![vec![Value::List(vec![Value::Int(0)].into())]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN COUNT { MATCH (n:NoSuchLabel) RETURN count(n) } AS res",
        ),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 10 AS g \
             RETURN EXISTS { MATCH (n:NoSuchLabel) RETURN count(n) } AS res",
        ),
        vec![vec![Value::Bool(true)]]
    );
}

#[test]
fn expression_subquery_catalog_clause_reads_outer_bindings() {
    let mut connection = connection();
    assert_eq!(
        rows(
            &mut connection,
            "WITH 'abs' AS fn RETURN EXISTS { SHOW FUNCTIONS YIELD name WHERE name = fn } AS e",
        ),
        vec![vec![Value::Bool(true)]]
    );
    assert_eq!(
        rows(
            &mut connection,
            "WITH 'abs' AS fn RETURN COLLECT { SHOW FUNCTIONS YIELD name WHERE name = fn RETURN name } AS c",
        ),
        vec![vec![Value::List(vec![Value::String("abs".into())].into())]]
    );
}
