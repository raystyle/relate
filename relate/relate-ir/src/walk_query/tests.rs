//! The clause-tree walker's tests (split out of `walk_query.rs`, the
//! size gate).

use super::*;

use crate::{
    body_descent_fixtures::body, path_pattern_mentions, DynamicLabelQuantifier, MatchMode,
    NodePattern, PatternElement, Projection, QuantifiedPathPattern, RelPattern, RemoveItem,
    SetItem,
};

fn var(name: &str) -> Expr {
    Expr::Variable(name.into())
}

fn use_clause(name: &str) -> Clause {
    Clause::Use {
        graph: Expr::Variable(name.into()),
    }
}

/// The module's one node-pattern builder: every `NodePattern` the tests
/// build comes from here, the unspecified fields defaulted.
fn node_pattern(
    variable: Option<&str>,
    label_expr: Option<LabelExpr>,
    properties: Option<Expr>,
    where_clause: Option<Expr>,
) -> NodePattern {
    NodePattern {
        variable: variable.map(Into::into),
        labels: Vec::new(),
        label_expr,
        properties,
        prop_keys: Vec::new(),
        where_clause,
        force_scan: false,
    }
}

/// The module's one rel-pattern builder — [`node_pattern`]'s twin.
fn rel_pattern(
    variable: Option<&str>,
    type_expr: Option<LabelExpr>,
    where_clause: Option<Expr>,
) -> RelPattern {
    RelPattern {
        variable: variable.map(Into::into),
        type_expr,
        where_clause,
        ..RelPattern::anonymous()
    }
}

/// A dynamic `$(COUNT { USE <name> … })` label expression.
fn dynamic_label(name: &str) -> LabelExpr {
    LabelExpr::Dynamic {
        expr: Box::new(Expr::CountSubquery {
            query: body(vec![use_clause(name)]),
            origin: crate::SubqueryOrigin::Subquery,
        }),
        quantifier: DynamicLabelQuantifier::Default,
    }
}

/// The module's one VALUE-definition builder, beside [`node_pattern`]/
/// [`rel_pattern`]: a single `<binding> = <expr>` initializer, the name
/// and the expression the caller's shape names.
fn value_clause(name: &str, expr: Expr) -> crate::ValueClause {
    crate::ValueClause {
        bindings: vec![crate::ValueBinding {
            name: name.into(),
            expr,
        }],
    }
}

/// The `USE` graph names the walk sees, in walk order.
fn seen_use_graphs(query: &Query) -> Vec<String> {
    let mut seen = Vec::new();
    walk_query(
        query,
        &mut |clause| {
            if let Clause::Use {
                graph: Expr::Variable(name),
            } = clause
            {
                seen.push(name.to_string());
            }
        },
        &mut |_| {},
        &mut |_| {},
    );
    seen
}

#[test]
fn walk_query_descends_into_set_and_remove_label_payloads() {
    // Regression: SetItem::Labels / RemoveItem::Labels carry a
    // Vec<LabelExpr> whose dynamic $(…) forms can hold nested queries;
    // skipping the payload lets a nested USE escape resolution.
    let top = body(vec![
        Clause::Set {
            items: vec![SetItem::Labels {
                target: Expr::Variable("n".into()),
                labels: vec![dynamic_label("set_inner")],
            }],
            span: Default::default(),
        },
        Clause::Remove {
            items: vec![RemoveItem::Labels {
                target: Expr::Variable("n".into()),
                labels: vec![dynamic_label("remove_inner")],
            }],
            span: Default::default(),
        },
    ]);
    assert_eq!(
        seen_use_graphs(&top),
        vec!["set_inner".to_string(), "remove_inner".to_string()]
    );
}

#[test]
fn walk_query_descends_into_pattern_element_label_exprs() {
    // Regression: lowering clears the compact `nodes`/`rels` repr for
    // quantified (non-compact) patterns, so the `elements` sequence is
    // the surviving representation — its label_expr/type_expr payloads
    // must be walked too.
    let pattern = PathPattern {
        variable: None,
        subpath_variable: None,
        length_variable: None,
        nodes: Vec::new(),
        rels: Vec::new(),
        elements: vec![
            PatternElement::Node(node_pattern(
                None,
                Some(dynamic_label("node_label")),
                None,
                None,
            )),
            PatternElement::Relationship(rel_pattern(None, Some(dynamic_label("rel_type")), None)),
            PatternElement::Quantified(QuantifiedPathPattern {
                subpath_variable: None,
                elements: vec![PatternElement::Node(node_pattern(
                    None,
                    Some(dynamic_label("quantified_node")),
                    None,
                    None,
                ))],
                where_clause: None,
                min: 1,
                max: None,
            }),
        ],
        where_clause: None,
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    };
    let top = body(vec![Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: vec![pattern],
        where_clause: None,
        using_index: Vec::new(),
        using_join: Vec::new(),
        search: None,
    }]);
    assert_eq!(
        seen_use_graphs(&top),
        vec![
            "node_label".to_string(),
            "rel_type".to_string(),
            "quantified_node".to_string()
        ]
    );
}

#[test]
fn walk_pattern_visits_compact_pattern_payloads_exactly_once() {
    // Regression: a lowered compact pattern carries both the `elements`
    // sequence and the cloned compact `nodes`/`rels` view (`lower_path`
    // in relate-front); walking both representations double-visits
    // every label_expr/properties payload. The post-rewrite precedence
    // reads the compact view once for a non-GPM shape.
    let node = node_pattern(None, Some(dynamic_label("node_label")), None, None);
    let pattern = PathPattern {
        variable: None,
        subpath_variable: None,
        length_variable: None,
        nodes: vec![node.clone()],
        rels: Vec::new(),
        elements: vec![PatternElement::Node(node)],
        where_clause: None,
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    };
    let top = body(vec![Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: vec![pattern],
        where_clause: None,
        using_index: Vec::new(),
        using_join: Vec::new(),
        search: None,
    }]);
    assert_eq!(seen_use_graphs(&top), vec!["node_label".to_string()]);
}

#[test]
fn walk_query_descends_into_subqueries_and_next_stages() {
    // USE clauses nested in a CALL subquery, a COUNT expression
    // subquery (which `Expr::children` skips) and a NEXT stage are all
    // seen by the clause-tree walk.
    let mut top = body(vec![
        Clause::CallSubquery {
            query: Box::new(body(vec![use_clause("call_inner")])),
            optional: false,
            scope: crate::CallScope::Wildcard,
            in_transactions: None,
            origin: crate::CallOrigin::Written,
        },
        Clause::Return {
            distinct: false,
            group_by: None,
            items: vec![Projection {
                expr: Expr::CountSubquery {
                    query: body(vec![use_clause("count_inner")]),
                    origin: crate::SubqueryOrigin::Subquery,
                },
                alias: None,
                source_text: None,
            }],
            order: Vec::new(),
            skip: None,
            limit: None,
        },
    ]);
    top.next = Some(Box::new(body(vec![use_clause("next_stage")])));
    let mut seen: Vec<String> = Vec::new();
    walk_query(
        &top,
        &mut |clause| {
            if let Clause::Use { graph } = clause {
                seen.push(format!("{graph:?}"));
            }
        },
        &mut |_| {},
        &mut |_| {},
    );
    assert_eq!(seen.len(), 3, "expected all three USE clauses: {seen:?}");
}

#[test]
fn query_any_value_def_finds_defs_at_every_nesting() {
    // No definitions anywhere: the plain query answers false.
    assert!(!query_any_value_def(&body(vec![use_clause("u")])));

    let mut query_level = body(vec![]);
    query_level.value_defs.push(value_clause("v", var("v")));
    assert!(query_any_value_def(&query_level));

    let mut part_level = body(vec![]);
    part_level.parts[0]
        .value_defs
        .push(value_clause("v", var("v")));
    assert!(query_any_value_def(&part_level));

    let mut nested = body(vec![]);
    nested.value_defs.push(value_clause("v", var("v")));
    let nested_call = body(vec![Clause::CallSubquery {
        query: Box::new(nested),
        optional: false,
        scope: crate::CallScope::Wildcard,
        in_transactions: None,
        origin: crate::CallOrigin::Written,
    }]);
    assert!(query_any_value_def(&nested_call));

    let mut next = body(vec![]);
    next.parts[0].value_defs.push(value_clause("v", var("v")));
    let mut chained = body(vec![]);
    chained.next = Some(Box::new(next));
    assert!(query_any_value_def(&chained));

    let mut in_subquery_expr = body(vec![]);
    in_subquery_expr
        .value_defs
        .push(value_clause("v", var("v")));
    let expression_subquery = body(vec![Clause::Return {
        distinct: false,
        group_by: None,
        items: vec![Projection {
            expr: Expr::CountSubquery {
                query: in_subquery_expr,
                origin: crate::SubqueryOrigin::Subquery,
            },
            alias: None,
            source_text: None,
        }],
        order: Vec::new(),
        skip: None,
        limit: None,
    }]);
    assert!(query_any_value_def(&expression_subquery));
}

#[test]
fn walk_query_value_defs_stops_at_the_first_break() {
    let mut query = body(vec![]);
    query
        .value_defs
        .push(value_clause("query_level", var("query_level")));
    query.parts[0]
        .value_defs
        .push(value_clause("part_level", var("part_level")));
    let mut visited = Vec::new();
    let flow = walk_query_value_defs(&query, &mut |def| {
        visited.push(def.bindings[0].name.to_string());
        ControlFlow::Continue(())
    });
    assert!(flow.is_continue());
    assert_eq!(
        visited,
        ["query_level".to_string(), "part_level".to_string()]
    );

    let mut visited = Vec::new();
    let flow = walk_query_value_defs(&query, &mut |def| {
        visited.push(def.bindings[0].name.to_string());
        ControlFlow::Break(())
    });
    assert!(flow.is_break());
    // The early exit never walks past its hit: the part-level definition
    // behind the broken-on first one stays unvisited.
    assert_eq!(visited, ["query_level".to_string()]);
}

#[test]
fn walk_query_descends_into_query_and_part_value_defs() {
    let mut top = body(vec![]);
    top.value_defs.push(value_clause(
        "a",
        Expr::CountSubquery {
            query: body(vec![use_clause("query_val")]),
            origin: crate::SubqueryOrigin::Subquery,
        },
    ));
    top.parts[0].value_defs.push(value_clause(
        "b",
        Expr::CountSubquery {
            query: body(vec![use_clause("part_val")]),
            origin: crate::SubqueryOrigin::Subquery,
        },
    ));
    assert!(!top.is_single_flat_part());
    assert_eq!(
        seen_use_graphs(&top),
        vec!["query_val".to_string(), "part_val".to_string()]
    );
}

#[test]
fn path_pattern_mentions_covers_bindings_predicates_and_compact_view() {
    let path = PathPattern {
        variable: None,
        subpath_variable: None,
        length_variable: None,
        elements: vec![],
        nodes: vec![node_pattern(
            Some("n"),
            Some(LabelExpr::Dynamic {
                expr: Box::new(var("lbl")),
                quantifier: crate::DynamicLabelQuantifier::Default,
            }),
            Some(var("props")),
            Some(var("nw")),
        )],
        rels: vec![rel_pattern(Some("r"), None, Some(var("rw")))],
        where_clause: Some(Box::new(var("pw"))),
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    };
    let mut out = HashSet::new();
    path_pattern_mentions(&path, &mut out);
    for expected in ["n", "r", "lbl", "props", "nw", "rw", "pw"] {
        assert!(out.contains(expected), "missing mention {expected}");
    }
    assert!(!out.contains("other"));

    // Elements view: quantified subpaths recurse.
    let path = PathPattern {
        variable: None,
        subpath_variable: None,
        length_variable: None,
        elements: vec![PatternElement::Quantified(crate::QuantifiedPathPattern {
            subpath_variable: Some("q".into()),
            elements: vec![PatternElement::Node(node_pattern(None, None, None, None))],
            where_clause: Some(var("qw")),
            min: 1,
            max: None,
        })],
        nodes: vec![],
        rels: vec![],
        where_clause: None,
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    };
    let mut out = HashSet::new();
    path_pattern_mentions(&path, &mut out);
    for expected in ["q", "qw"] {
        assert!(out.contains(expected), "missing mention {expected}");
    }
    assert!(!out.contains("n"));
}

#[test]
fn direct_slots_skips_projections_handles_empty_conditional_and_propagates_errors() {
    let with_clause = Clause::With {
        distinct: false,
        items: vec![Projection {
            expr: var("a"),
            alias: None,
            source_text: None,
        }],
        order: Vec::new(),
        skip: None,
        limit: None,
        where_clause: Some(var("b")),
        group_by: Some(vec![var("c")]),
        origin: crate::WithOrigin::Explicit,
    };
    let mut reads = HashSet::new();
    clause_read_vars(&with_clause, &mut reads);
    assert!(reads.is_empty());

    let empty_conditional = Clause::Conditional {
        branches: Vec::new(),
        else_query: None,
    };
    clause_read_vars(&empty_conditional, &mut reads);
    assert!(reads.is_empty());

    let pattern = PathPattern {
        variable: None,
        subpath_variable: None,
        length_variable: None,
        nodes: Vec::new(),
        rels: Vec::new(),
        elements: vec![PatternElement::Node(node_pattern(
            Some("n"),
            None,
            Some(var("first")),
            Some(var("second")),
        ))],
        where_clause: Some(Box::new(var("third"))),
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    };
    let mut seen = Vec::new();
    let err = try_for_each_pattern_expr(&pattern, &mut |expr| {
        seen.push(expr.clone());
        Err(relate_core::Error::syntax("stop"))
    });
    assert!(err.is_err());
    assert_eq!(seen, vec![var("first")]);
}

#[test]
fn walk_query_with_fires_stage_part_phases_and_evaluates_value_expr_before_binding() {
    let mut query = body(vec![use_clause("p1")]);
    query.value_defs.push(value_clause("s1", var("outer")));
    query.parts[0]
        .value_defs
        .push(value_clause("v1", var("s1")));

    struct Recorder(Vec<String>);
    impl<'a> ClauseVisitor<'a> for Recorder {
        fn on_query_phase(&mut self, phase: QueryPhase<'a>) -> ControlFlow<()> {
            let tag = match phase {
                QueryPhase::StageBegin => "stage_begin",
                QueryPhase::PartBegin => "part_begin",
                QueryPhase::PartClauses => "part_clauses",
                QueryPhase::PartExit => "part_exit",
                QueryPhase::StageExit(_) => "stage_exit",
            };
            self.0.push(tag.to_string());
            ControlFlow::Continue(())
        }

        fn on_expr(&mut self, expr: &'a Expr, _role: ExprRole) -> ControlFlow<()> {
            if let Expr::Variable(name) = expr {
                self.0.push(format!("expr:{name}"));
            }
            ControlFlow::Continue(())
        }

        fn on_binding(&mut self, name: &SmallName) {
            self.0.push(format!("bind:{name}"));
        }

        fn on_clause(&mut self, _clause: &'a Clause, _nested: bool) -> ControlFlow<()> {
            self.0.push("clause".to_string());
            ControlFlow::Continue(())
        }
    }

    let mut rec = Recorder(Vec::new());
    let flow = walk_query_with(&query, &mut rec);
    assert!(flow.is_continue());
    assert_eq!(
        rec.0,
        vec![
            "stage_begin",
            "expr:outer",
            "bind:s1",
            "part_begin",
            "expr:s1",
            "bind:v1",
            "part_clauses",
            "clause",
            "expr:p1",
            "part_exit",
            "stage_exit",
        ]
    );
}

#[test]
fn subquery_outer_refs_treats_catalog_clauses_as_all() {
    let parsed = relate_parser::parse("SHOW FUNCTIONS YIELD name WHERE name = fn").expect("parses");
    let catalog_clause = parsed.clauses[0].clone();
    let query = body(vec![Clause::Catalog(Box::new(catalog_clause))]);
    assert_eq!(subquery_outer_refs(&query), OuterRefs::All);
}

/// The planning poll (relate-core): a walk whose cost doubles per nesting
/// level — the shape REL8-3925 was — ends the moment the armed token is
/// cancelled, in work independent of the depth.
mod planning_poll {
    use super::*;
    use crate::{body_descent_fixtures::body, SubqueryOrigin};

    /// A sink that re-walks every subquery body from its own `on_expr`:
    /// each level is walked twice, so the visit count doubles per level.
    #[derive(Default)]
    struct Doubling {
        clauses: u64,
    }

    impl<'a> ClauseVisitor<'a> for Doubling {
        fn on_clause(&mut self, _: &'a Clause, _: bool) -> ControlFlow<()> {
            self.clauses += 1;
            ControlFlow::Continue(())
        }

        fn on_expr(&mut self, expr: &'a Expr, _: ExprRole) -> ControlFlow<()> {
            if let Expr::ExistsSubquery { query, .. } = expr {
                let _ = walk_query_at(query, true, self);
            }
            ControlFlow::Continue(())
        }
    }

    fn nested(depth: usize) -> Query {
        let mut q = body(vec![Clause::Use {
            graph: Expr::Variable("x".into()),
        }]);
        for _ in 0..depth {
            q = body(vec![Clause::Use {
                graph: Expr::ExistsSubquery {
                    query: q,
                    origin: SubqueryOrigin::Subquery,
                },
            }]);
        }
        q
    }

    #[test]
    fn the_control_walk_doubles_per_level() {
        let mut sink = Doubling::default();
        let _ = walk_query_at(&nested(8), false, &mut sink);
        assert!(sink.clauses > 1 << 8, "{}", sink.clauses);
    }

    #[test]
    fn a_cancelled_token_ends_a_walk_that_would_never_finish() {
        let token = relate_core::CancelToken::new();
        token.cancel();
        let _armed = relate_core::arm_planning_poll(&token);
        let mut sink = Doubling::default();
        // Depth 60 would be 2^60 visits; the poll prunes within a stride.
        let _ = walk_query_at(&nested(60), false, &mut sink);
        assert!(sink.clauses < 10_000, "{}", sink.clauses);
    }
}
