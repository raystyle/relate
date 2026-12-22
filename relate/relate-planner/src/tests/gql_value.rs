use relate_core::ListedNamespace;
use relate_ir::body_descent_fixtures::return_clause;
use relate_ir::{
    BinaryOp, CallScope, Clause, Expr, InTransactions, Projection, Query, SingleQuery,
    ValueBinding, ValueClause, WithOrigin,
};
use relate_names::{PropKeyId, Token, TokenResolver};

use crate::{
    is_write, plan, plan_is_create_only, plan_of, plan_output_names_expect, plan_parameter_names,
    plan_with_tokens, rejection, type_of, NoPatternStats, QueryType,
};

fn raw_query(value_defs: Vec<ValueClause>, parts: Vec<SingleQuery>) -> Query {
    Query {
        value_defs,
        parts,
        union_all: Vec::new(),
        next: None,
        authored_alias_calls: Vec::new(),
    }
}

fn raw_part(value_defs: Vec<ValueClause>, clauses: Vec<Clause>) -> SingleQuery {
    SingleQuery {
        value_defs,
        clauses,
    }
}

fn binding(name: &str, expr: Expr) -> ValueBinding {
    ValueBinding {
        name: name.into(),
        expr,
    }
}

fn value_clause(bindings: Vec<ValueBinding>) -> ValueClause {
    ValueClause { bindings }
}

fn return_var(name: &str) -> Clause {
    return_clause(vec![Projection {
        expr: Expr::Variable(name.into()),
        alias: None,
        source_text: None,
    }])
}

fn plan_ir_err(query: Query) -> String {
    plan(query, &mut |_| false)
        .expect_err("expected planner rejection")
        .to_string()
}

#[test]
fn per_clause_visibility_rejects_same_clause_ref_and_allows_sequential() {
    plan_of("VALUE x = 1 VALUE y = x + 1 RETURN x + y AS z");
    plan_of("VALUE x = true, y = false RETURN x, y");

    let err = rejection("VALUE x = 1, y = x RETURN x, y");
    assert!(err.contains("UndefinedVariable"), "{err}");

    let ir_err = plan_ir_err(raw_query(
        vec![value_clause(vec![
            binding("x", Expr::Int(1)),
            binding("y", Expr::Variable("x".into())),
        ])],
        vec![raw_part(vec![], vec![return_var("x")])],
    ));
    assert!(ir_err.contains("UndefinedVariable"), "{ir_err}");

    let arm_err = plan_ir_err(raw_query(
        vec![],
        vec![raw_part(
            vec![value_clause(vec![
                binding("x", Expr::Int(1)),
                binding("y", Expr::Variable("x".into())),
            ])],
            vec![return_var("x")],
        )],
    ));
    assert!(arm_err.contains("UndefinedVariable"), "{arm_err}");
}

#[test]
fn rule1_persistence_across_with_next_union_when_and_subquery_expressions() {
    for cypher in [
        "VALUE x = 1 UNWIND [1, 2, 3] AS n WITH count(*) AS cnt RETURN cnt + x AS total",
        "VALUE x = 1 FILTER false WITH count(*) AS cnt RETURN cnt + x AS total",
        "VALUE x = 1 UNWIND [1, 2, 3] AS n WITH count(*) + x AS total RETURN total",
        "VALUE x = 1 UNWIND [1, 2, 3] AS n RETURN count(*) + x AS total",
        "VALUE x = 1 UNWIND [1, 2] AS n RETURN count(*) AS c ORDER BY c + x",
        "VALUE x = 1 UNWIND [1, 2] AS n WITH count(*) AS c ORDER BY c + x WHERE c + x > 0 RETURN c",
        "VALUE x = 1 RETURN 2 AS a NEXT RETURN a + x AS y",
        "VALUE x = 1 RETURN 2 AS a NEXT UNWIND [1, 2] AS n RETURN count(*) + x AS y",
        "VALUE x = 1 RETURN x UNION RETURN x",
        "{ VALUE x = 1 RETURN x } UNION { VALUE x = 1 RETURN x }",
        "VALUE x = 1 WHEN true THEN RETURN x",
        "VALUE x = 1 WHEN true THEN { WITH 2 AS y RETURN x + y AS z }",
        "VALUE x = 1 WHEN true THEN { UNWIND [1, 2] AS n RETURN count(*) + x AS z }",
        "WHEN true THEN { VALUE x = 1 RETURN x }",
        "WHEN true THEN { VALUE x = 1 RETURN x } ELSE { VALUE x = 2 RETURN x }",
        "VALUE x = 1 RETURN EXISTS { WITH 2 AS y RETURN x + y } AS res",
        "VALUE x = 1 RETURN EXISTS { MATCH (n) WITH count(n) AS c RETURN c + x AS total } AS res",
        "VALUE x = 1 RETURN COUNT { MATCH (n) WHERE n.v = x RETURN n } AS c",
        "VALUE x = 1 RETURN COLLECT { WITH 2 AS y RETURN x + y AS z } AS cs",
        "VALUE x = 1 RETURN COLLECT { VALUE y = x + 1 RETURN y } AS cs",
        "VALUE x = 1 RETURN EXISTS { WITH 2 AS y RETURN * } AS res",
        "RETURN EXISTS { VALUE x = 1 RETURN x } AS res",
        "RETURN EXISTS { VALUE x = 1 RETURN 2 AS a NEXT RETURN x + a AS b } AS res",
        "RETURN EXISTS { { VALUE x = 1 RETURN x } NEXT RETURN x } AS res",
        "RETURN EXISTS { { VALUE x = 1 WITH x RETURN * } NEXT RETURN x } AS res",
        "VALUE x = 1 CALL (x) { RETURN x + 1 AS y } RETURN x + y AS z",
        "VALUE x = 1 CALL (*) { RETURN x + 1 AS y } RETURN x + y AS z",
        "UNWIND [1, 2] AS r CALL (r) { VALUE x = r + 1 RETURN x } RETURN r, x",
        "CALL () { VALUE x = 1 RETURN x } RETURN x",
        "VALUE x = 1 CALL () { VALUE x = 2 RETURN x AS y } RETURN x, y",
    ] {
        plan_of(cypher);
    }
}

#[test]
fn rule1_rejects_value_descoping_in_call_body_and_next_arm() {
    let err = rejection("VALUE x = 1 CALL () { RETURN x + 1 AS y } RETURN y");
    assert!(err.contains("UndefinedVariable"), "{err}");

    let arm_leak =
        rejection("RETURN EXISTS { { VALUE x = 1 RETURN 2 AS a } NEXT RETURN x } AS res");
    assert!(arm_leak.contains("UndefinedVariable"), "{arm_leak}");
}

#[test]
fn rule1_nested_binders_may_shadow_a_value_binding() {
    for cypher in [
        "VALUE x = 1 FOREACH (x IN [1, 2] | CREATE (:N {v: x})) RETURN x",
        "VALUE x = 1 VALUE y = 2 FOREACH (x IN [1, 2] | CREATE (:N {v: x + y})) RETURN x",
        "VALUE x = 1 RETURN [x IN [1, 2, 3] WHERE x > 1 | x * 2] AS ys",
        "VALUE x = 1 RETURN reduce(x = 0, i IN [1, 2] | x + i) AS s",
        "VALUE x = 1 RETURN reduce(acc = 0, x IN [1, 2] | acc + x) AS s",
        "VALUE x = 1 RETURN all(x IN [1, 2] WHERE x > 0) AS ok",
        "VALUE x = 1 RETURN any(x IN [1, 2] WHERE x > 1) AS ok",
        "VALUE x = 1 RETURN none(x IN [1, 2] WHERE x < 0) AS ok",
        "VALUE x = 1 RETURN single(x IN [1, 2] WHERE x = 1) AS ok",
    ] {
        plan_of(cypher);
    }
}

#[test]
fn rule1_map_comprehension_body_shadows_a_value_binding() {
    let map_comp_query = raw_query(
        vec![value_clause(vec![binding("x", Expr::Int(1))])],
        vec![raw_part(
            vec![],
            vec![return_clause(vec![Projection {
                expr: Expr::MapComp {
                    key_ident: Some("k".into()),
                    value_ident: "x".into(),
                    source: Box::new(Expr::Map(vec![("a".to_string(), Expr::Int(2))])),
                    predicate: Some(Box::new(Expr::Binary {
                        op: BinaryOp::Gt,
                        left: Box::new(Expr::Variable("x".into())),
                        right: Box::new(Expr::Int(0)),
                    })),
                    key_expr: Box::new(Expr::Variable("k".into())),
                    value_expr: Box::new(Expr::Variable("x".into())),
                },
                alias: Some("m".into()),
                source_text: None,
            }])],
        )],
    );
    plan(map_comp_query, &mut |_| false).unwrap();
}

#[test]
fn rule2_collisions_duplicates_and_rebinding_fail_with_variable_already_bound() {
    for cypher in [
        "VALUE x = 1, x = 2 RETURN x",
        "VALUE x = 1 VALUE x = 2 RETURN x",
        "UNWIND [1, 2] AS r CALL (r) { VALUE r = 2 RETURN r AS y } RETURN y",
        "VALUE x = 1 CALL (x) { VALUE x = 2 RETURN x AS y } RETURN y",
        "VALUE x = 1 CALL (*) { VALUE x = 2 RETURN x AS y } RETURN y",
        "VALUE x = 1 RETURN EXISTS { VALUE x = 2 RETURN x } AS res",
        "VALUE x = 1 LET x = 2 RETURN x",
        "VALUE x = 1 WITH 2 AS x RETURN x",
        "VALUE x = 1 WITH x + 1 AS x RETURN x",
        "VALUE x = 1 WITH *, 2 AS x RETURN x",
        "VALUE x = 1 UNWIND [1, 2] AS x RETURN x",
        "VALUE x = 1 LOAD CSV FROM 'file:///a.csv' AS x RETURN x",
        "VALUE x = 1 CALL db.labels() YIELD label AS x RETURN x",
        "VALUE x = 1 CALL () { RETURN 2 AS x } RETURN x",
        "VALUE x = 1 RETURN 2 AS x NEXT RETURN x",
        "VALUE x = 1 WHEN true THEN { WITH 2 AS x RETURN x }",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("VariableAlreadyBound"),
            "expected VariableAlreadyBound for `{cypher}`, got: {err}"
        );
    }

    let direct_with_rebind = plan_ir_err(raw_query(
        vec![value_clause(vec![binding("x", Expr::Int(1))])],
        vec![raw_part(
            vec![],
            vec![
                Clause::With {
                    distinct: false,
                    group_by: None,
                    items: vec![Projection {
                        expr: Expr::Int(2),
                        alias: Some("x".into()),
                        source_text: None,
                    }],
                    order: Vec::new(),
                    skip: None,
                    limit: None,
                    where_clause: None,
                    origin: WithOrigin::Explicit,
                },
                return_var("x"),
            ],
        )],
    ));
    assert!(
        direct_with_rebind.contains("VariableAlreadyBound"),
        "{direct_with_rebind}"
    );
}

#[test]
fn rule3_rejects_importing_with_call_with_value_in_body_or_enclosing_scope() {
    for cypher in [
        "UNWIND [1, 2, 3] AS r CALL { VALUE x = 1 WITH r RETURN x + r AS y } RETURN y",
        "VALUE x = 1 UNWIND [1, 2, 3] AS r CALL { WITH r RETURN r + 1 AS y } RETURN y",
        "VALUE x = 1 CALL { WITH x RETURN x + 1 AS y } RETURN y",
        "VALUE x = 1 CALL { WITH * RETURN 1 AS y } RETURN y",
        "VALUE x = 1 CALL () { UNWIND [1] AS r CALL { WITH r RETURN r AS y } RETURN y } RETURN y",
        "VALUE x = 1 WHEN true THEN { UNWIND [1] AS r CALL { WITH r RETURN r AS y } RETURN y }",
        "VALUE x = 1 RETURN EXISTS { UNWIND [1] AS r CALL { WITH r RETURN r AS y } RETURN y } AS res",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("InvalidClauseComposition"),
            "expected InvalidClauseComposition for `{cypher}`, got: {err}"
        );
    }

    for ok_cypher in [
        "WITH 1 AS x CALL { VALUE x = 2 RETURN x AS y } RETURN x, y",
        "VALUE x = 1 CALL { VALUE x = 2 RETURN x AS y } RETURN x, y",
        "VALUE x = 1 CALL { WITH 42 AS a RETURN a } RETURN a",
        "UNWIND [1, 2] AS r CALL { VALUE x = 1 WITH x RETURN x AS y } RETURN y",
        "UNWIND [1, 2] AS r CALL (r) { VALUE x = 1 WITH r RETURN x + r AS y } RETURN y",
    ] {
        plan_of(ok_cypher);
    }
}

#[test]
fn rule4_value_before_use_and_dynamic_use_scope_checking() {
    let p = plan_of("VALUE x = 1 USE neo4j RETURN x");
    assert_eq!(p.use_target, Some(ListedNamespace::Neo4j));

    let err = rejection("VALUE myGraph = 'neo4j' USE graph.byName(myGraph) RETURN 1");
    assert!(
        err.contains("Dynamic graph lookup not allowed here"),
        "expected CE 42N72 for defined VALUE in USE graph.byName, got: {err}"
    );

    let err = rejection("VALUE myGraph = 'neo4j' USE graph.byName(missingVar) RETURN 1");
    assert!(
        err.contains("UndefinedVariable"),
        "expected UndefinedVariable before 42N72, got: {err}"
    );

    let err = rejection("VALUE x = EXISTS { USE neo4j MATCH (n) } USE system RETURN x");
    assert!(
        err.contains("Multiple graphs in the same query not allowed here"),
        "expected 42NA5 across VALUE subquery USE and main USE, got: {err}"
    );
}

#[test]
fn rule5_star_exclusion_explicit_inclusion_and_no_variables_in_scope() {
    let p = plan_of("VALUE x = true LET y = 1 RETURN *");
    assert_eq!(plan_output_names_expect(&p), vec!["y".to_string()]);

    let p = plan_of("VALUE x = true LET y = 1 RETURN *, x");
    assert_eq!(
        plan_output_names_expect(&p),
        vec!["y".to_string(), "x".to_string()]
    );

    let p = plan_of("VALUE x = true WITH 1 AS y WITH * RETURN *");
    assert_eq!(plan_output_names_expect(&p), vec!["y".to_string()]);

    let p = plan_of("VALUE x = true WITH x RETURN *");
    assert_eq!(plan_output_names_expect(&p), vec!["x".to_string()]);

    let p = plan_of("VALUE x = 1 RETURN 2 AS a NEXT RETURN *");
    assert_eq!(plan_output_names_expect(&p), vec!["a".to_string()]);

    for cypher in [
        "VALUE x = true RETURN *",
        "VALUE x = true WITH * RETURN *",
        "VALUE x = true WHEN true THEN { RETURN * }",
        "CALL () { VALUE x = true RETURN * } RETURN x",
        "RETURN EXISTS { VALUE x = true RETURN * } AS res",
        "VALUE x = true RETURN EXISTS { RETURN * } AS res",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("NoVariablesInScope"),
            "expected NoVariablesInScope for `{cypher}`, got: {err}"
        );
    }
}

#[test]
fn rule6_rejects_direct_aggregation_and_allows_subquery_aggregation() {
    for cypher in [
        "VALUE x = count(*) RETURN x",
        "VALUE x = 1 VALUE y = count(x) RETURN x, y",
        "VALUE x = sum(1) + 1 RETURN x",
        "RETURN EXISTS { VALUE x = count(*) RETURN x } AS res",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("InvalidAggregation"),
            "expected InvalidAggregation for `{cypher}`, got: {err}"
        );
    }

    let direct_agg = plan_ir_err(raw_query(
        vec![value_clause(vec![binding("x", Expr::CountStar)])],
        vec![raw_part(vec![], vec![return_var("x")])],
    ));
    assert!(direct_agg.contains("InvalidAggregation"), "{direct_agg}");

    for ok_cypher in [
        "VALUE x = COUNT { MATCH (n) RETURN count(n) } RETURN x",
        "VALUE x = COLLECT { MATCH (n) RETURN count(n) AS c } RETURN x",
        "VALUE x = EXISTS { MATCH (n) WITH count(n) AS c RETURN c } RETURN x",
    ] {
        plan_of(ok_cypher);
    }
}

#[test]
fn rule7_rejects_direct_call_in_transactions_and_allows_inner_value() {
    for cypher in [
        "VALUE x = 1 CALL (x) { RETURN x + 1 AS y } IN TRANSACTIONS RETURN y",
        "VALUE x = 1 RETURN 1 AS a NEXT CALL (a) { CREATE (:N) } IN TRANSACTIONS",
        "VALUE x = 1 WHEN true THEN { CALL (x) { CREATE (:N) } IN TRANSACTIONS }",
        "WHEN true THEN { VALUE x = 1 CALL (x) { CREATE (:N) } IN TRANSACTIONS }",
        "{ VALUE x = 1 CALL (x) { CREATE (:N) } IN TRANSACTIONS } UNION { CREATE (:N) }",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("InvalidClauseComposition"),
            "expected InvalidClauseComposition for `{cypher}`, got: {err}"
        );
    }

    let direct_tx = plan_ir_err(raw_query(
        vec![value_clause(vec![binding("x", Expr::Int(1))])],
        vec![raw_part(
            vec![],
            vec![Clause::CallSubquery {
                query: Box::new(raw_query(
                    vec![],
                    vec![raw_part(vec![], vec![Clause::Finish])],
                )),
                optional: false,
                scope: CallScope::Vars(vec!["x".into()]),
                in_transactions: Some(InTransactions {
                    concurrency: relate_ir::Concurrency::Sequential,
                    batch_size: None,
                    on_error: relate_ir::OnError::Fail,
                    report_status: None,
                    disjoint: relate_ir::DisjointBy::Absent,
                }),
                origin: relate_ir::CallOrigin::Written,
            }],
        )],
    ));
    assert!(
        direct_tx.contains("InvalidClauseComposition"),
        "{direct_tx}"
    );

    for ok_cypher in [
        "CALL () { VALUE x = 1 CREATE (:N {v: x}) } IN TRANSACTIONS",
        "UNWIND [1, 2] AS r CALL (r) { VALUE x = r + 1 CREATE (:N {v: x}) } IN TRANSACTIONS",
        "CALL () { VALUE x = 1 RETURN x } IN TRANSACTIONS RETURN x",
        "{ VALUE x = 1 CREATE (:N {v: x}) } UNION { CALL () { CREATE (:N) } IN TRANSACTIONS }",
    ] {
        plan_of(ok_cypher);
    }
}

#[test]
fn value_combined_with_ddl_is_rejected() {
    for cypher in [
        "VALUE x = 1 CREATE INDEX i FOR (n:N) ON (n.p)",
        "VALUE x = 1 DROP INDEX i",
        "VALUE x = 1 CREATE CONSTRAINT c FOR (n:N) REQUIRE n.id IS UNIQUE",
        "VALUE x = 1 ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
        "VALUE x = 1 CREATE GRAPH TYPE gt AS { (:A => {id :: INTEGER}) }",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("InvalidClauseComposition")
                || err.contains("UnexpectedSyntax")
                || err.contains("standalone"),
            "expected DDL rejection for `{cypher}`, got: {err}"
        );
    }

    let direct_ddl = plan_ir_err(raw_query(
        vec![value_clause(vec![binding("x", Expr::Int(1))])],
        vec![raw_part(
            vec![],
            vec![Clause::CreateIndex {
                name: Some("i".to_string()),
                label: "N".into(),
                property: "p".into(),
                if_not_exists: false,
            }],
        )],
    ));
    assert!(
        direct_ddl.contains("InvalidClauseComposition"),
        "{direct_ddl}"
    );
}

#[test]
fn logical_plan_carries_stage_and_part_value_defs() {
    let p = plan_of("VALUE x = $a, y = $b RETURN x + y + $c AS z");
    assert_eq!(p.value_defs.len(), 1);
    assert_eq!(p.value_defs[0].bindings.len(), 2);
    assert!(!p.is_single_flat_part());
    assert_eq!(plan_parameter_names(&p), vec!["a", "b", "c"]);
}

#[test]
fn union_arms_carry_their_own_value_defs() {
    let union_plan = plan_of("{ VALUE x = $a RETURN x } UNION { VALUE x = $b RETURN x }");
    assert!(union_plan.value_defs.is_empty());
    assert_eq!(union_plan.parts[0].value_defs.len(), 1);
    assert_eq!(union_plan.parts[1].value_defs.len(), 1);
    assert!(!union_plan.is_single_flat_part());
    assert_eq!(plan_parameter_names(&union_plan), vec!["a", "b"]);
}

#[test]
fn create_only_refuses_value_def_shapes() {
    assert!(!plan_is_create_only(&plan_of(
        "VALUE x = 1 CREATE (:N {v: x})"
    )));
    assert!(!plan_is_create_only(&plan_of(
        "{ VALUE x = 1 CREATE (:N {v: x}) }"
    )));
}

#[test]
fn value_statements_classify_by_query_type() {
    for read_cypher in [
        "VALUE x = 1 RETURN x",
        "{ VALUE x = 1 RETURN x } UNION { VALUE x = 1 RETURN x }",
        "VALUE x = EXISTS { CALL { RETURN 1 AS a } RETURN a } RETURN x",
    ] {
        assert!(
            !is_write(&plan_of(read_cypher)),
            "must not classify as write: {read_cypher}"
        );
        assert_eq!(type_of(read_cypher), QueryType::Read, "{read_cypher}");
    }

    assert!(is_write(&plan_of("VALUE x = 1 CREATE (:N {v: x})")));
    assert_eq!(type_of("VALUE x = 1 CREATE (:N {v: x})"), QueryType::Write);
    assert_eq!(
        type_of("VALUE x = 1 CREATE (:N {v: x}) RETURN x"),
        QueryType::ReadWrite
    );
}

#[test]
fn resolve_query_resolves_property_tokens_inside_value_defs() {
    struct Resolver;
    impl TokenResolver for Resolver {
        fn resolve_key(&self, name: &str) -> Token<PropKeyId> {
            if name == "age" {
                Token::Id(PropKeyId::from_raw(7))
            } else {
                Token::Absent
            }
        }
        fn resolve_label(&self, _name: &str) -> Token<relate_names::LabelId> {
            Token::Absent
        }
        fn resolve_rel_type(&self, _name: &str) -> Token<relate_names::RelTypeId> {
            Token::Absent
        }
    }

    let query = relate_front::parse_and_lower("VALUE a = $m.age, b = $m.missing RETURN a, b")
        .expect("query lowers");
    let lp = plan_with_tokens(query, &mut |_| false, &NoPatternStats, &Resolver).unwrap();
    let Expr::Property { key_id, .. } = &lp.value_defs[0].bindings[0].expr else {
        panic!("expected property expr");
    };
    assert_eq!(*key_id, Token::Id(PropKeyId::from_raw(7)));
    let Expr::Property { key_id, .. } = &lp.value_defs[0].bindings[1].expr else {
        panic!("expected property expr");
    };
    assert_eq!(*key_id, Token::Absent);
}

#[test]
fn rule5_reexcludes_value_consts_across_multi_stage_next() {
    let err = rejection("VALUE x = 1 RETURN x NEXT CREATE (:N) NEXT RETURN *");
    assert!(
        err.contains("NoVariablesInScope"),
        "expected NoVariablesInScope when later NEXT stage drops VALUE export, got: {err}"
    );

    let call_ir = raw_query(
        vec![],
        vec![raw_part(
            vec![],
            vec![
                Clause::CallSubquery {
                    query: Box::new(Query {
                        value_defs: vec![value_clause(vec![binding("x", Expr::Int(1))])],
                        parts: vec![raw_part(vec![], vec![return_var("x")])],
                        union_all: Vec::new(),
                        next: Some(Box::new(Query {
                            value_defs: Vec::new(),
                            parts: vec![raw_part(vec![], vec![Clause::Finish])],
                            union_all: Vec::new(),
                            next: Some(Box::new(raw_query(
                                vec![],
                                vec![raw_part(
                                    vec![],
                                    vec![return_clause(vec![Projection {
                                        expr: Expr::Star,
                                        alias: None,
                                        source_text: None,
                                    }])],
                                )],
                            ))),
                            authored_alias_calls: Vec::new(),
                        })),
                        authored_alias_calls: Vec::new(),
                    }),
                    optional: false,
                    scope: CallScope::Vars(Vec::new()),
                    in_transactions: None,
                    origin: relate_ir::CallOrigin::Written,
                },
                Clause::Finish,
            ],
        )],
    );
    let call_err = plan_ir_err(call_ir);
    assert!(
        call_err.contains("NoVariablesInScope"),
        "expected NoVariablesInScope in CALL NEXT chain, got: {call_err}"
    );

    let grouped =
        plan_of("VALUE x = 1 RETURN x NEXT RETURN 2 AS y NEXT RETURN *, count(*) AS c GROUP BY y");
    assert_eq!(
        plan_output_names_expect(&grouped),
        vec!["y".to_string(), "c".to_string()]
    );

    let plain = plan_of("VALUE x = 1 RETURN x NEXT RETURN 2 AS y NEXT RETURN *");
    assert_eq!(plan_output_names_expect(&plain), vec!["y".to_string()]);
}

#[test]
fn rule2_rejects_value_rebind_in_when_arms_and_subquery_expression_next() {
    for cypher in [
        "VALUE x = 1 WHEN true THEN { RETURN 2 AS x } NEXT RETURN x",
        "VALUE x = 1 WHEN true THEN { RETURN 1 AS a NEXT RETURN 2 AS x } NEXT RETURN x",
        "VALUE x = 1 WHEN true THEN { WHEN true THEN { RETURN 2 AS x } } NEXT RETURN x",
        "VALUE x = 1 WHEN true THEN { RETURN x } ELSE { RETURN 2 AS x } NEXT RETURN x",
        "RETURN EXISTS { VALUE x = 1 RETURN 2 AS x NEXT RETURN x } AS res",
        "RETURN EXISTS { VALUE x = 1 WHEN true THEN { RETURN 2 AS x } NEXT RETURN x } AS res",
        "RETURN COUNT { VALUE x = 1 RETURN 2 AS x NEXT RETURN x } AS c",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("VariableAlreadyBound"),
            "expected VariableAlreadyBound for `{cypher}`, got: {err}"
        );
    }

    plan_of("VALUE x = 1 WHEN true THEN { RETURN x } ELSE { RETURN x } NEXT RETURN x");
}

#[test]
fn rule2_non_exported_stage_local_is_undefined_in_subquery_expression_next() {
    let dropped_local = rejection(
        "RETURN EXISTS { VALUE x = 1 RETURN 2 AS a NEXT RETURN 3 AS b NEXT RETURN a } AS res",
    );
    assert!(
        dropped_local.contains("UndefinedVariable"),
        "expected UndefinedVariable for non-exported prior-stage local in EXISTS NEXT, got: {dropped_local}"
    );
}

#[test]
fn rule5_reexcludes_value_consts_in_subquery_expression_next() {
    plan_of(
        "RETURN EXISTS { VALUE x = 1 RETURN x NEXT RETURN 2 AS y NEXT RETURN *, count(*) AS c GROUP BY y } AS res",
    );

    let subquery_reexcluded_star = raw_query(
        vec![],
        vec![raw_part(
            vec![],
            vec![return_clause(vec![Projection {
                expr: Expr::ExistsSubquery {
                    query: Query {
                        value_defs: vec![value_clause(vec![binding("x", Expr::Int(1))])],
                        parts: vec![raw_part(vec![], vec![return_var("x")])],
                        union_all: Vec::new(),
                        next: Some(Box::new(Query {
                            value_defs: Vec::new(),
                            parts: vec![raw_part(vec![], vec![Clause::ShowIndexes])],
                            union_all: Vec::new(),
                            next: Some(Box::new(raw_query(
                                vec![],
                                vec![raw_part(
                                    vec![],
                                    vec![return_clause(vec![Projection {
                                        expr: Expr::Star,
                                        alias: None,
                                        source_text: None,
                                    }])],
                                )],
                            ))),
                            authored_alias_calls: Vec::new(),
                        })),
                        authored_alias_calls: Vec::new(),
                    },
                    origin: relate_ir::SubqueryOrigin::Subquery,
                },
                alias: Some("res".into()),
                source_text: None,
            }])],
        )],
    );
    let err = plan_ir_err(subquery_reexcluded_star);
    assert!(
        err.contains("NoVariablesInScope"),
        "expected NoVariablesInScope in EXISTS multi-stage NEXT after dropping VALUE export, got: {err}"
    );
}

#[test]
fn rule2_rejects_value_shadowing_inside_subquery_expressions() {
    let unwind_err =
        rejection("VALUE x = 1 WITH 2 AS y RETURN EXISTS { UNWIND [y] AS x RETURN x } AS res");
    assert!(
        unwind_err.contains("VariableAlreadyBound"),
        "expected VariableAlreadyBound for correlated UNWIND shadowing VALUE, got: {unwind_err}"
    );

    for cypher in [
        "VALUE x = 1 RETURN EXISTS { MATCH (x) RETURN x } AS res",
        "VALUE x = 1 RETURN COUNT { MATCH (x) RETURN x } AS c",
        "VALUE x = 1 RETURN COLLECT { MATCH (x) RETURN x } AS cs",
        "VALUE x = 1 RETURN EXISTS { (x) } AS res",
    ] {
        let err = rejection(cypher);
        assert!(
            err.contains("VariableTypeConflict"),
            "expected VariableTypeConflict for `{cypher}`, got: {err}"
        );
    }

    plan_of("WITH 1 AS x RETURN EXISTS { MATCH (x) RETURN x } AS res");
    plan_of("WITH 1 AS x, 2 AS y RETURN EXISTS { UNWIND [y] AS x RETURN x } AS res");
}
