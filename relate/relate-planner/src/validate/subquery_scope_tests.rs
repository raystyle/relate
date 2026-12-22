//! The CALL-scope `RETURN *` rule: the star must expand
//! at least one variable the body itself introduces. Pinned at the planner
//! backstop, whose body walk is the one per-clause scope fold — so a
//! `CALL … YIELD` export counts like any other binding, not only the clause
//! kinds the rule used to spell out by hand.

use crate::binding::EnvBridge;
use relate_front::parse_and_lower;
use relate_ir::CallScope;
use relate_names::SmallName;

/// Lower and plan `cypher`, rendering a rejection as its error text.
fn plan(cypher: &str) -> Result<(), String> {
    let query = parse_and_lower(cypher).map_err(|error| error.to_string())?;
    crate::plan::plan(query, &mut |_| false)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// A body whose only export is a `CALL … YIELD` name satisfies the rule.
#[test]
fn a_call_yield_export_satisfies_the_scoped_return_star_rule() {
    plan("MATCH (n) CALL (n) { CALL db.labels() YIELD label RETURN * } RETURN n")
        .expect("a CALL ... YIELD export is a non-imported variable");
}

/// The other clause kinds the hand-spelled scan missed are exports too.
#[test]
fn merge_and_catalog_exports_satisfy_the_scoped_return_star_rule() {
    plan("MATCH (n) CALL (n) { MERGE (m:Bad) RETURN * } RETURN n")
        .expect("a MERGE pattern variable is a non-imported variable");
    plan("CALL () { SHOW FUNCTIONS YIELD name RETURN * } RETURN name")
        .expect("a catalog row's YIELD name is a non-imported variable");
}

/// A SEARCH clause's `SCORE AS` variable is a binding of the MATCH that
/// carries it, so a body whose MATCH binds only that (everything else it
/// projects is an import) still exports a non-imported name.
#[test]
fn a_search_score_variable_satisfies_the_scoped_return_star_rule() {
    plan(
        "MATCH (n) CALL (n) { MATCH (n:Person) \
         SEARCH n IN (FULLTEXT INDEX ft FOR 'x' LIMIT 10) SCORE AS s RETURN * } RETURN n",
    )
    .expect("a SEARCH SCORE AS variable is a non-imported variable");
}

/// The star exclusion itself stays: a body that introduces nothing but imports is
/// still rejected.
#[test]
fn a_star_over_imports_only_is_still_rejected() {
    let error = plan("MATCH (n) CALL (n) { RETURN * } RETURN n")
        .expect_err("a star over imports only is rejected");
    assert!(
        error.contains("NoVariablesInScope"),
        "expected the NoVariablesInScope rejection, got: {error}"
    );
}

/// LABS-712: a `RETURN *` arm of a scoped CALL body must not re-expand the
/// body's imports, so a UNION arm listing the same exported names agrees
/// with it instead of seeing the extra import columns.
#[test]
fn a_star_union_arm_excludes_the_body_imports() {
    plan(
        "WITH 1 AS a \
         CALL (a) { LET x = a + 1 RETURN * UNION RETURN 2 AS x } \
         RETURN a, x",
    )
    .expect("the star arm exports only `x`, matching the explicit arm");
}

/// The star-exclusion refusal walks the whole `NEXT` chain — a
/// final stage's `RETURN *` over an import-only scope is rejected even when
/// the first stage has no star to check.
#[test]
fn a_next_chained_star_over_imports_only_is_rejected() {
    let error = plan("MATCH (n) CALL (n) { CREATE (m:X) NEXT RETURN * } RETURN n")
        .expect_err("the chain's final star is import-only");
    assert!(
        error.contains("NoVariablesInScope"),
        "expected the NoVariablesInScope rejection, got: {error}"
    );
}

/// The same chain walk accepts a final-stage star that expands the previous
/// stage's export.
#[test]
fn a_next_chained_star_over_a_body_export_is_accepted() {
    plan("MATCH (n) CALL (n) { RETURN n AS m NEXT RETURN * } RETURN m")
        .expect("the star expands the body's own `m`");
}

/// Validate one body and return its export set, given the body's seed and
/// its import exclusion set.
fn body_exports(
    body: &str,
    scope: &CallScope,
    env_names: &[String],
    seed_names: &[String],
) -> Vec<String> {
    let query = parse_and_lower(body).expect("the body lowers");
    let mut env = crate::binding::Env::new();
    for name in env_names {
        env.insert_name(
            SmallName::from_name(name.as_str()),
            crate::binding::Binding::Value,
        );
    }
    crate::validate::chain::validate_query_with_env(
        &query,
        crate::validate::chain::StageSeed::body(
            crate::validate::chain::ScopeClause::from_call_scope(scope, seed_names).0,
            env,
            seed_names.to_vec(),
            crate::validate::ValueFacts::Unenclosed,
            None,
        ),
        &mut |_| false,
        crate::validate::chain::ConcludingScope::Body,
    )
    .expect("the body validates")
}

/// REL8-3139: a naked body starts with no outer variables in scope — only
/// its arms' leading importing `WITH`s pull names in — so a bare body's
/// `RETURN *` exports only what the body itself binds and the enclosing
/// row's names never ride the fold.
#[test]
fn a_bare_naked_body_star_exports_only_its_own_names() {
    plan("MATCH (n:N) OPTIONAL CALL { MATCH (m:M) RETURN * } RETURN n.id, m")
        .expect("the bare body's star exports only its own `m`");
    plan(
        "MATCH (n:N) OPTIONAL CALL { WITH 10 AS k MATCH (m:M) RETURN * } \
         RETURN n.id, k, m",
    )
    .expect("a leading non-importing WITH's projection is what the star expands");
}

/// A naked body's leading importing `WITH` pulls its names into the body's
/// fold, so their pass-through still reaches the post-CALL collision check
/// — the shape rejects as on Neo4j instead of silently exporting the
/// enclosing row's names.
#[test]
fn a_naked_body_leading_import_pass_through_still_collides() {
    for cypher in [
        "MATCH (n:N) CALL { WITH * RETURN * } RETURN *",
        "MATCH (n:N) CALL { WITH n MATCH (m:M) RETURN * } RETURN n, m",
    ] {
        let error = plan(cypher).expect_err("the import pass-through must collide");
        assert!(error.contains("VariableAlreadyBound"), "{cypher}: {error}");
    }
}

/// A scope-clause body's seed and its star-exclusion set are
/// both its named imports, so its `RETURN *` expands only what the body
/// itself binds.
#[test]
fn a_scope_clause_body_star_exports_only_its_own_names() {
    let scope = CallScope::Vars(vec![SmallName::from_name("a")]);
    // The seed/exclusion derivation itself is pinned once, in
    // `names_tests` (`call_import_exclusions_excludes_scope_clause_imports`);
    // this validate-level half pins what the derived lists yield through
    // the chain walk.
    let seed = vec!["a".to_string()];
    assert_eq!(
        body_exports("LET x = 1 RETURN *", &scope, &seed, &seed),
        vec!["x".to_string()],
        "the scope-clause body's star exports only its own `x`"
    );
}

/// REL8-3155: an aggregating or DISTINCT projection drops `n3` from its
/// row, so a subquery expression in its `WHERE` / `ORDER BY` may declare
/// `n3` as a quantified-path group variable; a non-aggregating projection
/// keeps the incoming scope and still refuses the reuse.
#[test]
fn a_dropped_name_is_free_for_a_group_variable_in_a_projection_subclause() {
    const QPP: &str = "(m:Movie)((n3:Movie)<-[:DIRECTED]-(p:Person)){1}(q:Person)";
    for cypher in [
        format!("MATCH (n3:Person) WITH count(*) AS w WHERE EXISTS {{ MATCH {QPP} }} RETURN w"),
        format!(
            "MATCH (n3:Person) WITH DISTINCT n3.id AS k WHERE EXISTS {{ MATCH {QPP} }} RETURN k"
        ),
        format!("MATCH (n3:Person) RETURN count(*) AS w ORDER BY COUNT {{ MATCH {QPP} }}"),
    ] {
        plan(&cypher).unwrap_or_else(|error| panic!("{cypher}: {error}"));
    }
    for cypher in [
        format!("MATCH (n3:Person) WITH n3, count(*) AS w WHERE EXISTS {{ MATCH {QPP} }} RETURN w"),
        format!("MATCH (n3:Person) WITH 1 AS w WHERE EXISTS {{ MATCH {QPP} }} RETURN w"),
        // An aggregate's argument reads the incoming row, where `n3` is
        // still bound.
        format!(
            "MATCH (n3:Person) WITH count(*) AS w \
             ORDER BY sum(CASE WHEN EXISTS {{ MATCH {QPP} }} THEN 1 ELSE 0 END) RETURN w"
        ),
        format!(
            "MATCH (n3:Person) RETURN count(*) AS w \
             ORDER BY count(CASE WHEN EXISTS {{ MATCH {QPP} }} THEN 1 END)"
        ),
    ] {
        let error = plan(&cypher).expect_err(&cypher);
        assert!(error.contains("GroupVariableReuse"), "{cypher}: {error}");
    }
}

/// Under implicit grouping, a projection subclause restating a complex
/// grouping key that holds a subquery expression reads that key's value:
/// the body still imports the names the projection dropped from its row.
#[test]
fn a_restated_complex_subquery_key_reads_the_dropped_names() {
    const PRE: &str = "UNWIND [{p: 1}, {p: 2}] AS a";
    for key in [
        "COUNT { RETURN a } > 0",
        "COUNT { RETURN a.p + 1 AS cnt } > 0",
        "COUNT { RETURN a.p + 1 AS cnt } + 0 > 0",
        "COUNT { RETURN a.p + 0 } >= 0",
    ] {
        for cypher in [
            format!("{PRE} WITH {key} AS b, sum(a.p) AS s WHERE {key} RETURN b, s"),
            format!("{PRE} WITH {key} AS b, sum(a.p) AS s ORDER BY {key} RETURN b, s"),
            format!("{PRE} RETURN {key} AS b, sum(a.p) AS s ORDER BY {key}"),
        ] {
            plan(&cypher).unwrap_or_else(|error| panic!("{cypher}: {error}"));
        }
    }
    // A subquery that only shares a body with a key is not the key.
    let cypher =
        format!("{PRE} WITH a.p AS q, sum(a.p) AS s WHERE COUNT {{ RETURN a }} = 1 RETURN s");
    plan(&cypher).expect_err(&cypher);
}

/// Under grouping, a bare-variable grouping key stays bound for a
/// projection subclause's subquery body whatever its alias, as it does for
/// the subclause's own leaves: the body correlates on it and its pattern
/// cannot redeclare it as a group variable. A name the projection drops —
/// a key only inside a complex item, or a plain `DISTINCT` item's renamed
/// variable — is free.
#[test]
fn a_bare_variable_grouping_key_stays_bound_for_a_subclause_body() {
    const QPP: &str = "((a)-[r]->(b))+";
    for cypher in [
        "MATCH (a) WITH a AS x, count(*) AS c WHERE a.p > 0 RETURN x, c".to_string(),
        "MATCH (a) WITH a AS x, count(*) AS c WHERE EXISTS { MATCH (a)-->(b) } RETURN x, c"
            .to_string(),
        format!("MATCH (a) WITH id(a) AS x, count(*) AS c WHERE EXISTS {{ MATCH {QPP} }} RETURN c"),
        format!("MATCH (a) WITH DISTINCT a AS x WHERE EXISTS {{ MATCH {QPP} }} RETURN x"),
    ] {
        plan(&cypher).unwrap_or_else(|error| panic!("{cypher}: {error}"));
    }
    for cypher in [
        format!("MATCH (a) WITH a AS x, count(*) AS c WHERE EXISTS {{ MATCH {QPP} }} RETURN c"),
        format!("MATCH (a) WITH a AS x, count(*) AS c ORDER BY COUNT {{ MATCH {QPP} }} RETURN c"),
        format!("MATCH (a) RETURN a AS x, count(*) AS c ORDER BY COUNT {{ MATCH {QPP} }}"),
        format!("MATCH (a) WITH a AS x, count(*) AS c SKIP COUNT {{ MATCH {QPP} }} RETURN c"),
        format!(
            "CYPHER 25 MATCH (a) WITH a AS x, count(*) AS c GROUP BY a \
             WHERE EXISTS {{ MATCH {QPP} }} RETURN c"
        ),
    ] {
        let error = plan(&cypher).expect_err(&cypher);
        assert!(error.contains("GroupVariableReuse"), "{cypher}: {error}");
    }
}
