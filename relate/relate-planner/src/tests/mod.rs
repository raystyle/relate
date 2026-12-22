//! The planner's test modules (split out of `lib.rs`, LABS-311 size gate).
//! The helpers they share (`plan_of`, `rejection`) live in the crate root.

mod fsm_model_tests;
mod function_args;
mod gql_value;
mod hit_veto_fold;
mod next_stage_aggregation;
mod semantic_error_corpus;
mod set_label_target;
mod unwind_element_typing;

use relate_front::parse_and_lower;
use relate_ir::{Clause, Expr, OrderItem};
use relate_names::{SmallName, Token};

use super::*;

#[test]
fn plans_return() {
    let q = parse_and_lower("RETURN 1").unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    assert_eq!(p.parts.len(), 1);
}

/// ADR-0319: a planned statement's output names, from the final stage.
#[test]
fn plan_output_names_are_the_final_stage_columns() {
    for (cypher, expected) in [
        ("UNWIND [1, 0] AS x RETURN 10 / x AS v", vec!["v"]),
        ("MATCH (n) RETURN n, n.name AS name", vec!["n", "name"]),
        ("RETURN 1 AS a UNION RETURN 2 AS a", vec!["a"]),
        ("RETURN 1 AS a NEXT RETURN a + 1 AS b", vec!["b"]),
        ("CREATE (n:N)", vec![]),
        // A MERGE pattern's variables join the same walk the
        // MATCH/CREATE arms use, so `RETURN *` exports them too.
        ("MATCH (a) MERGE (b) RETURN *", vec!["a", "b"]),
    ] {
        assert_eq!(
            plan_output_names(&plan_of(cypher)).unwrap(),
            expected,
            "{cypher}"
        );
    }
}

/// ADR-0308: every `$name` the plan holds, once each, in first-appearance
/// order — UNION arms, `CALL { … }` bodies, expression subqueries,
/// pattern property maps, SKIP/LIMIT and `NEXT` stages included.
#[test]
fn plan_parameter_names_lists_each_reference_once_in_order() {
    let p = plan_of(
        "MATCH (n {k: $b}) WHERE EXISTS { MATCH (m) WHERE m.y = $c } \
             RETURN n, $a AS a SKIP $s \
             UNION CALL { RETURN $d AS n } RETURN 1 AS n, $b AS a \
             NEXT RETURN $e AS e",
    );
    assert_eq!(plan_parameter_names(&p), vec!["b", "c", "a", "s", "d", "e"]);
    assert!(plan_parameter_names(&plan_of("RETURN 1 AS x")).is_empty());
}

#[test]
fn walk_plan_parts_visits_top_level_clauses_per_part_and_next_stage() {
    // UNION arms are separate parts; NEXT stages recurse; nested
    // positions (CALL { … } bodies, expression subqueries) are NOT
    // descended into — that is walk_plan_clauses' coverage.
    let q = relate_front::parse_cypher(
        "MATCH (n) RETURN n AS x UNION CALL { RETURN 1 AS x } RETURN x NEXT RETURN 2 AS y",
    )
    .unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    let mut part_sizes: Vec<usize> = Vec::new();
    let mut clause_kinds: Vec<&str> = Vec::new();
    walk_plan_parts(&p, &mut |clauses| {
        part_sizes.push(clauses.len());
        for clause in clauses {
            clause_kinds.push(match clause {
                Clause::Match { .. } => "Match",
                Clause::Return { .. } => "Return",
                Clause::CallSubquery { .. } => "CallSubquery",
                other => panic!("unexpected clause {other:?}"),
            });
        }
    });
    // Three parts total: two UNION arms plus the NEXT stage's one part.
    assert_eq!(part_sizes.len(), 3);
    // The CALL { … } body contributes its CallSubquery clause only —
    // the nested `RETURN 1 AS x` inside it is never visited.
    assert_eq!(
        clause_kinds,
        vec!["Match", "Return", "CallSubquery", "Return", "Return"]
    );
}

#[test]
fn walk_query_parts_visits_top_level_clauses_per_part_and_next_stage() {
    // The ir::Query analog of walk_plan_parts: UNION arms are separate
    // parts; NEXT stages recurse; nested positions (CALL { … } bodies)
    // are NOT descended into — the caller recurses into clause-nested
    // queries.
    let q = parse_and_lower(
        "MATCH (n) RETURN n AS x UNION CALL { RETURN 1 AS x } RETURN x NEXT RETURN 2 AS y",
    )
    .unwrap();
    let mut part_sizes: Vec<usize> = Vec::new();
    let mut clause_kinds: Vec<&str> = Vec::new();
    walk_query_parts(&q, &mut |clauses| {
        part_sizes.push(clauses.len());
        for clause in clauses {
            clause_kinds.push(match clause {
                Clause::Match { .. } => "Match",
                Clause::Return { .. } => "Return",
                Clause::CallSubquery { .. } => "CallSubquery",
                other => panic!("unexpected clause {other:?}"),
            });
        }
    });
    // Three parts total: two UNION arms plus the NEXT stage's one part.
    assert_eq!(part_sizes.len(), 3);
    // The CALL { … } body contributes its CallSubquery clause only —
    // the nested `RETURN 1 AS x` inside it is never visited.
    assert_eq!(
        clause_kinds,
        vec!["Match", "Return", "CallSubquery", "Return", "Return"]
    );
}

#[test]
fn schema_index_must_be_standalone() {
    plan(
        parse_and_lower("CREATE INDEX FOR (n:Person) ON (n.name)").unwrap(),
        &mut |_| false,
    )
    .unwrap();
    plan(parse_and_lower("SHOW INDEXES").unwrap(), &mut |_| false).unwrap();
    let err = plan(
        parse_and_lower("CREATE INDEX FOR (n:Person) ON (n.name) RETURN 1").unwrap(),
        &mut |_| false,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("InvalidClauseComposition"),
        "expected standalone schema clause, got {err}"
    );
}

#[test]
fn path_then_node_is_type_conflict() {
    let err = rejection("MATCH r = ()-[]-() MATCH (r) RETURN r");
    assert!(
        err.contains("VariableTypeConflict"),
        "expected VariableTypeConflict, got {err}"
    );
}

/// The CALL body's export set and `REPORT STATUS`'s variable form one
/// post-CALL name space, checked before anything is inserted: an export
/// spelled like the status variable is `VariableAlreadyBound`, never a
/// silent overwrite of the status binding.
///
/// The front end rejects the colliding spelling, so the collision is
/// rebuilt here on lowered IR — this planner arm is the documented backstop
/// for a plan that reached the planner some other way.
#[test]
fn call_export_colliding_with_report_status_is_rejected() {
    let mut query = parse_and_lower(
        "CALL { CREATE (m:X) RETURN m AS body } IN TRANSACTIONS OF 1 ROWS \
         ON ERROR CONTINUE REPORT STATUS AS s RETURN body, s",
    )
    .unwrap();
    let Clause::CallSubquery { query: body, .. } = &mut query.parts[0].clauses[0] else {
        panic!("expected a CALL subquery");
    };
    let Some(Clause::Return { items, .. }) = body.parts[0].clauses.last_mut() else {
        panic!("expected a RETURN");
    };
    items[0].alias = Some(SmallName::from_name("s"));
    let err = plan(query, &mut |_| false).unwrap_err().to_string();
    assert!(
        err.contains("VariableAlreadyBound"),
        "expected VariableAlreadyBound, got {err}"
    );
}

#[test]
fn call_yield_binds_for_return() {
    let q = parse_and_lower("CALL db.labels() YIELD label RETURN label").unwrap();
    plan(q, &mut |_| false).unwrap();
}

#[test]
fn size_on_pattern_predicate_is_unexpected_syntax() {
    let err = rejection("MATCH (a), (b) RETURN size((a)--())");
    assert!(
        err.contains("UnexpectedSyntax"),
        "expected UnexpectedSyntax, got {err}"
    );
}

#[test]
fn pattern_predicate_unbound_variable() {
    let err = rejection("MATCH (n) WHERE (a)--() RETURN n");
    assert!(
        err.contains("UndefinedVariable"),
        "expected UndefinedVariable, got {err}"
    );
}

#[test]
fn pattern_predicate_in_return_is_unexpected_syntax() {
    let err = rejection("MATCH (n) RETURN (n)-[]->()");
    assert!(
        err.contains("UnexpectedSyntax"),
        "expected UnexpectedSyntax, got {err}"
    );
}

#[test]
fn with_where_sees_pre_projection_variables() {
    let q = parse_and_lower("MATCH (a)-[r]->(c) WITH c WHERE r IS NULL RETURN c").unwrap();
    plan(q, &mut |_| false).unwrap();
}

#[test]
fn node_only_pattern_predicate_is_invalid() {
    let err = rejection("MATCH (n) WHERE (n) RETURN n");
    assert!(
        err.contains("InvalidArgumentType"),
        "expected InvalidArgumentType, got {err}"
    );
}

/// Property access on a scalar is a planning-time type error (moved
/// here from the executor's overlay tests, which it reached through
/// the `plan` import).
#[test]
fn scalar_property_access_is_type_error() {
    let err = rejection("WITH 123 AS x RETURN x.num");
    assert!(
        err.contains("InvalidArgumentType"),
        "expected InvalidArgumentType, got {err}"
    );
}

#[test]
fn match_on_map_variable_is_type_conflict() {
    let err = rejection("WITH {x: 1} AS n MATCH (n) RETURN n");
    assert!(
        err.contains("VariableTypeConflict"),
        "expected VariableTypeConflict, got {err}"
    );
}

#[test]
fn match_on_value_variable_is_type_conflict() {
    let err = rejection("WITH 123 AS n MATCH (n) RETURN n");
    assert!(
        err.contains("VariableTypeConflict"),
        "expected VariableTypeConflict, got {err}"
    );
}

#[test]
fn count_rand_is_non_constant() {
    let err = rejection("RETURN count(rand())");
    assert!(
        err.contains("NonConstantExpression"),
        "expected NonConstantExpression, got {err}"
    );
}

#[test]
fn create_undirected_is_error() {
    let err = rejection("CREATE (a)-[:FOO]-(b)");
    assert!(
        err.contains("RequiresDirectedRelationship"),
        "expected RequiresDirectedRelationship, got {err}"
    );
}

#[test]
fn ambiguous_aggregation_is_error() {
    let err = rejection("MATCH (me)--(you) WITH me.age + count(you.age) AS agg RETURN *");
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "expected AmbiguousAggregationExpression, got {err}"
    );
}

#[test]
fn group_by_key_in_aggregate_expr_is_valid() {
    // The planner-IR parser does not parse GROUP BY, so build the IR the
    // front-end would lower: `UNWIND [1,1,2] AS x RETURN count(*) + x AS c`
    // with an optional explicit grouping-key set.
    fn query(group_by: Option<Vec<Expr>>) -> relate_ir::Query {
        relate_ir::Query {
            value_defs: vec![],
            parts: vec![relate_ir::SingleQuery {
                value_defs: vec![],
                clauses: vec![
                    Clause::Unwind {
                        expression: Expr::List(vec![Expr::Int(1), Expr::Int(1), Expr::Int(2)]),
                        alias: "x".into(),
                    },
                    Clause::Return {
                        distinct: false,
                        group_by,
                        items: vec![relate_ir::Projection {
                            expr: Expr::Binary {
                                op: relate_ir::BinaryOp::Add,
                                left: Box::new(Expr::CountStar),
                                right: Box::new(Expr::Variable("x".into())),
                            },
                            alias: Some("c".into()),
                            source_text: None,
                        }],
                        order: vec![],
                        skip: None,
                        limit: None,
                    },
                ],
            }],
            union_all: vec![],
            next: None,
            authored_alias_calls: Vec::new(),
        }
    }

    // `GROUP BY x`: the key is in scope, so `count(*) + x` is valid.
    plan(query(Some(vec![Expr::Variable("x".into())])), &mut |_| {
        false
    })
    .unwrap();

    // No GROUP BY: nothing is grouped, so the same expression is ambiguous.
    let err = plan(query(None), &mut |_| false).unwrap_err().to_string();
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "expected AmbiguousAggregationExpression, got {err}"
    );

    // `GROUP BY ()`: the empty grouping set groups nothing, so `x` stays
    // a non-grouped variable and the expression is ambiguous.
    let err = plan(query(Some(vec![])), &mut |_| false)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "expected AmbiguousAggregationExpression, got {err}"
    );
}

#[test]
fn yield_star_with_return_is_unexpected() {
    let err = rejection("CALL test.p() YIELD * RETURN city");
    assert!(
        err.contains("UnexpectedSyntax"),
        "expected UnexpectedSyntax, got {err}"
    );
}

#[test]
fn list_as_fixed_rel_is_type_conflict() {
    let err = rejection("WITH [] AS r MATCH ()-[r]-() RETURN r");
    assert!(
        err.contains("VariableTypeConflict"),
        "expected VariableTypeConflict, got {err}"
    );
}

#[test]
fn create_already_bound_node_is_error() {
    let err = rejection("MATCH (a) CREATE (a)");
    assert!(
        err.contains("VariableAlreadyBound"),
        "expected VariableAlreadyBound, got {err}"
    );
}

#[test]
fn merge_new_label_on_bound_node_is_error() {
    let err = rejection("CREATE (a:Foo) MERGE (a)-[:KNOWS]->(a:Bar)");
    assert!(
        err.contains("VariableAlreadyBound"),
        "expected VariableAlreadyBound, got {err}"
    );
}

#[test]
fn delete_arithmetic_is_invalid_argument() {
    let err = rejection("MATCH () DELETE 1 + 1");
    assert!(
        err.contains("InvalidArgumentType"),
        "expected InvalidArgumentType, got {err}"
    );
}

#[test]
fn distinct_order_by_unprojected_is_undefined() {
    let err = rejection("MATCH (a) RETURN DISTINCT a.name ORDER BY a.age");
    assert!(
        err.contains("UndefinedVariable"),
        "expected UndefinedVariable, got {err}"
    );
}

/// REL8-1868: under DISTINCT, an ORDER BY key resolves the base variable
/// of a bare-variable item (`RETURN DISTINCT m AS node ORDER BY m.p1`) —
/// the value every row of a distinct group shares, so the read is
/// well-defined. The access is wholesale (a property the store never
/// interned included), and the output-name and restated-item paths plan
/// beside it.
#[test]
fn distinct_order_by_resolves_a_bare_variable_item_base() {
    plan_of("MATCH (b:L1)-[:R]->(m:L2) RETURN DISTINCT m AS node ORDER BY m.p1 DESC LIMIT 10");
    plan_of("MATCH (b:L1)-[:R]->(m:L2) RETURN DISTINCT m AS node ORDER BY m.p2 DESC");
    plan_of("MATCH (b:L1)-[:R]->(m:L2) RETURN DISTINCT m ORDER BY m.p1 DESC");
    plan_of("MATCH (b:L1)-[:R]->(m:L2) RETURN DISTINCT m AS node ORDER BY node.p1 DESC");
    plan_of("MATCH (b:L1)-[:R]->(m:L2) RETURN DISTINCT m.p1 AS p ORDER BY m.p1 DESC");
    plan_of("MATCH (b:L1)-[:R]->(m:L2) WITH DISTINCT m AS node ORDER BY m.p1 DESC RETURN node");
}

/// The carried binding is the variable's real kind, and the kind — not
/// the environment's insert order — decides the verdict: a path-valued
/// base variable rejects a property-access key identically through the
/// base, through the alias, and through the unaliased item's own name
/// (the front end admits all three, so these reach the planner's own
/// check).
#[test]
fn distinct_order_by_path_base_rejects_property_access_in_every_spelling() {
    for src in [
        "MATCH p = (a)-[:R]->(b) RETURN DISTINCT p ORDER BY p.x",
        "MATCH p = (a)-[:R]->(b) RETURN DISTINCT p AS node ORDER BY p.x",
        "MATCH p = (a)-[:R]->(b) RETURN DISTINCT p AS node ORDER BY node.x",
    ] {
        let err = rejection(src);
        assert!(
            err.contains("property access on a non-map value"),
            "{src}: {err}"
        );
    }
}

/// The narrowed DISTINCT order-key environment is the planner's own
/// backstop, not a duplicate of the front end's rule: the front refuses
/// a key over a variable the projection never names during lowering, so
/// this arm is pinned by hand — a lowered statement the front admitted,
/// with such a key pushed into its ORDER BY list, must fail the
/// planner's own check (the end-to-end refusals are pinned in
/// `relate/tests/distinct_order_by_base_variable.rs`).
#[test]
fn distinct_order_by_key_outside_the_projection_is_the_planners_rejection() {
    let mut query =
        parse_and_lower("MATCH (b:L1)-[:R]->(m:L2) RETURN DISTINCT m AS node ORDER BY m.p1 DESC")
            .expect("the front admits the base-variable key");
    let [part] = query.parts.as_mut_slice() else {
        panic!("expected one part");
    };
    let Some(Clause::Return { order, .. }) = part.clauses.last_mut() else {
        panic!("expected a terminal RETURN");
    };
    order.push(OrderItem {
        expr: Expr::Property {
            expr: Box::new(Expr::Variable(SmallName::from_name("b"))),
            key: SmallName::from_name("p1"),
            key_id: Token::Unresolved,
        },
        ascending: false,
    });
    let error = crate::part_error(&query);
    assert!(
        error.contains("UndefinedVariable"),
        "unexpected error: {error}"
    );
}

/// REL8-3145: an ORDER BY key restating a projection item is that column,
/// checked over the incoming scope — a scalar alias shadowing its
/// variable (`1 AS c1`) does not re-type it. Any other key, and every key
/// under an explicit `GROUP BY`, still reads the projected scalar.
#[test]
fn order_by_restated_item_ignores_a_shadowing_scalar_alias() {
    for src in [
        "MATCH (c1) RETURN c1.title AS t, 1 AS c1 ORDER BY c1.title",
        "MATCH (c1) RETURN c1.title AS t, 1 AS c1 ORDER BY (c1.title)",
        "MATCH (c1) RETURN DISTINCT c1.title AS t, 1 AS c1 ORDER BY c1.title",
        "MATCH (c1) WITH c1.title AS t, 1 AS c1 ORDER BY c1.title RETURN t",
        "MATCH (c1) RETURN count(c1.title) AS n, 1 AS c1 ORDER BY count(c1.title)",
        "MATCH (c1) RETURN c1.title AS t, 1 AS c1 ORDER BY c1",
    ] {
        plan_of(src);
    }
    for src in [
        "MATCH (c1) RETURN c1.title AS t, 1 AS c1 ORDER BY c1.title + 'x'",
        "MATCH (c1) RETURN 1 AS c1 ORDER BY c1.title",
        "MATCH (c1) RETURN c1.title AS t, 1 AS c1 GROUP BY ALL ORDER BY c1.title",
    ] {
        let err = rejection(src);
        assert!(
            err.contains("property access on a non-map value"),
            "{src}: {err}"
        );
    }
}

#[test]
fn merge_already_bound_node_is_error() {
    let err = rejection("MATCH (a) MERGE (a)");
    assert!(
        err.contains("VariableAlreadyBound"),
        "expected VariableAlreadyBound, got {err}"
    );
}

#[test]
fn delete_label_expression_is_invalid() {
    let err = rejection("MATCH (n) DELETE n:Person");
    assert!(
        err.contains("InvalidDelete"),
        "expected InvalidDelete, got {err}"
    );
}

#[test]
fn create_reuse_bound_node_in_path_is_ok() {
    let q = parse_and_lower("MATCH (a) CREATE (a)-[:R]->(b)").unwrap();
    plan(q, &mut |_| false).unwrap();
}

#[test]
fn with_star_keeps_create_variables() {
    let q = parse_and_lower(
            "CREATE (a {var: 'start'}), (b {var: 'end'}) WITH * UNWIND range(1, 2) AS i WITH a, b, i RETURN a, b, i",
        )
        .unwrap();
    plan(q, &mut |_| false).unwrap();
}

fn first_match(p: &LogicalPlan) -> &relate_ir::Clause {
    p.parts[0]
        .clauses
        .iter()
        .find(|c| matches!(c, Clause::Match { .. }))
        .expect("MATCH")
}

#[test]
fn folds_where_equality_into_node_map() {
    let q = parse_and_lower("MATCH (n:Person) WHERE n.name = 'Ada' RETURN n").unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match {
            patterns,
            where_clause,
            ..
        } => {
            assert!(where_clause.is_none());
            let n = &patterns[0].nodes[0];
            assert_eq!(
                n.label_names().collect::<Vec<_>>(),
                [&SmallName::from_name("Person")]
            );
            match &n.properties {
                Some(Expr::Map(pairs)) => {
                    assert!(pairs
                        .iter()
                        .any(|(k, v)| k == "name" && matches!(v, Expr::String(s) if s == "Ada")));
                }
                other => panic!("expected map, got {other:?}"),
            }
        }
        _ => unreachable!(),
    }
}

#[test]
fn orients_path_to_selective_end() {
    let q = parse_and_lower("MATCH (b)<-[:TRANSFER]-(a:Account {id: $id}) RETURN b").unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match { patterns, .. } => {
            let path = &patterns[0];
            assert_eq!(
                path.nodes[0].variable.as_ref().map(|v| v.to_string()),
                Some("a".to_string())
            );
            assert_eq!(
                path.nodes[1].variable.as_ref().map(|v| v.to_string()),
                Some("b".to_string())
            );
            assert_eq!(path.rels[0].direction, relate_ir::Direction::Outgoing);
        }
        _ => unreachable!(),
    }
}

#[test]
fn does_not_reverse_named_var_length_rel() {
    let q = parse_and_lower("MATCH (a)-[r:REL*2..2]->(b:End) RETURN r").unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match { patterns, .. } => {
            assert_eq!(
                patterns[0].nodes[0]
                    .variable
                    .as_ref()
                    .map(|v| v.to_string()),
                Some("a".to_string())
            );
            assert_eq!(
                patterns[0].nodes[1]
                    .variable
                    .as_ref()
                    .map(|v| v.to_string()),
                Some("b".to_string())
            );
            assert_eq!(
                patterns[0].rels[0].direction,
                relate_ir::Direction::Outgoing
            );
        }
        _ => unreachable!(),
    }
}

#[test]
fn does_not_reverse_named_path() {
    let q = parse_and_lower("MATCH p = (b)<-[:TRANSFER]-(a:Account {id: $id}) RETURN p").unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match { patterns, .. } => {
            assert_eq!(
                patterns[0].variable.as_ref().map(|v| v.to_string()),
                Some("p".to_string())
            );
            assert_eq!(
                patterns[0].nodes[0]
                    .variable
                    .as_ref()
                    .map(|v| v.to_string()),
                Some("b".to_string())
            );
            assert_eq!(
                patterns[0].nodes[1]
                    .variable
                    .as_ref()
                    .map(|v| v.to_string()),
                Some("a".to_string())
            );
        }
        _ => unreachable!(),
    }
}

#[test]
fn orders_disconnected_seek_first() {
    let q = parse_and_lower("MATCH (a), (b:Account {id: $id}) RETURN a, b").unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match { patterns, .. } => {
            assert_eq!(
                patterns[0].nodes[0]
                    .variable
                    .as_ref()
                    .map(|v| v.to_string()),
                Some("b".to_string())
            );
            assert_eq!(
                patterns[1].nodes[0]
                    .variable
                    .as_ref()
                    .map(|v| v.to_string()),
                Some("a".to_string())
            );
        }
        _ => unreachable!(),
    }
}

#[test]
fn does_not_fold_or_predicate() {
    let q = parse_and_lower("MATCH (n:Person) WHERE n.name = 'Ada' OR n.name = 'Bob' RETURN n")
        .unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match { where_clause, .. } => {
            assert!(where_clause.is_some());
        }
        _ => unreachable!(),
    }
}

#[test]
fn folds_where_equality_into_rel_map() {
    let q = parse_and_lower("MATCH (a)-[t:TRANSFER]->(b) WHERE t.amount = $x RETURN t").unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match {
            patterns,
            where_clause,
            ..
        } => {
            assert!(where_clause.is_none());
            let t = &patterns[0].rels[0];
            match &t.properties {
                Some(Expr::Map(pairs)) => {
                    assert!(
                        pairs
                            .iter()
                            .any(|(k, v)| k == "amount"
                                && matches!(v, Expr::Parameter(s) if s == "x"))
                    );
                }
                other => panic!("expected map, got {other:?}"),
            }
        }
        _ => unreachable!(),
    }
}

#[test]
fn does_not_fold_rel_inequality() {
    let q = parse_and_lower(
        "MATCH (u:User)-[g:HAS_ROLE]->(r:Role) WHERE g.until < date('2024-01-01') RETURN u",
    )
    .unwrap();
    let p = plan(q, &mut |_| false).unwrap();
    match first_match(&p) {
        Clause::Match {
            patterns,
            where_clause,
            ..
        } => {
            assert!(where_clause.is_some());
            assert!(patterns[0].rels[0].properties.is_none());
        }
        _ => unreachable!(),
    }
}

#[test]
fn delete_negated_label_expression_is_invalid() {
    let err = rejection("MATCH (n) DELETE n IS NOT LABELED Person");
    assert!(
        err.contains("InvalidDelete"),
        "expected InvalidDelete, got {err}"
    );
}
