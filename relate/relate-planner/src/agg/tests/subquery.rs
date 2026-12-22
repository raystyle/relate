//! Unit pins for `agg::leaves::subquery`: clause-by-clause local scope tracking inside
//! `EXISTS`/`COUNT`/`COLLECT` subquery bodies and the [`SubqueryScopeMode`]
//! distinction between explicit `GROUP BY` and implicit grouping.

use relate_ir::body_descent_fixtures::{body, return_clause};
use relate_ir::{
    BinaryOp, Clause, MatchMode, NodePattern, PathPattern, PatternElement, SubqueryOrigin,
    WithOrigin,
};

use super::*;

fn match_node(name: &str) -> Clause {
    let node = NodePattern {
        variable: Some(name.into()),
        labels: Vec::new(),
        label_expr: None,
        properties: None,
        prop_keys: Vec::new(),
        where_clause: None,
        force_scan: false,
    };
    Clause::Match {
        optional: false,
        match_mode: MatchMode::default(),
        patterns: vec![PathPattern {
            elements: vec![PatternElement::Node(node.clone())],
            nodes: vec![node],
            ..Default::default()
        }],
        where_clause: None,
        using_index: Vec::new(),
        using_join: Vec::new(),
        search: None,
    }
}

#[test]
fn subquery_with_where_keeps_local_pre_projection_bindings_until_after_where() {
    // `COUNT { MATCH (b) WITH b.p AS y WHERE b.q > 1 RETURN y }`
    // Under explicit GROUP BY a, `MATCH (b)` binds `b` locally; `WHERE b.q > 1`
    // must still see local `b` (not mistake it for outer `b`) before `WITH`
    // replaces local scope with `y`.
    let subquery = body(vec![
        match_node("b"),
        Clause::With {
            distinct: false,
            items: vec![item_as(prop("b", "p"), "y")],
            group_by: None,
            order: Vec::new(),
            skip: None,
            limit: None,
            where_clause: Some(binary(BinaryOp::Gt, prop("b", "q"), Expr::Int(1))),
            origin: WithOrigin::Explicit,
        },
        return_clause(vec![item(var("y"))]),
    ]);
    let outer: crate::binding::Env = ["a", "b"].into_iter().map(scope_binding).collect();
    let key_a = var("a");
    check_item_grouping(
        &Expr::CountSubquery {
            query: subquery,
            origin: SubqueryOrigin::Subquery,
        },
        &[&key_a],
        &Imports::new(),
        &outer,
        SubqueryScopeMode::Explicit,
    )
    .expect("WITH ... WHERE in subquery sees local pre-projection `b`");
}

#[test]
fn subquery_scope_mode_distinguishes_explicit_and_implicit_grouping() {
    let outer: crate::binding::Env = ["a", "n"].into_iter().map(scope_binding).collect();

    // `COLLECT { MATCH (n) RETURN n }`: `n` is a pattern anchor inside the subquery.
    let collect_match_n = Expr::CollectSubquery {
        query: body(vec![match_node("n"), return_clause(vec![item(var("n"))])]),
        origin: SubqueryOrigin::Subquery,
    };

    // Under explicit GROUP BY (), `MATCH (n)` binds `n` fresh locally.
    check_item_grouping(
        &collect_match_n,
        &[],
        &Imports::new(),
        &outer,
        SubqueryScopeMode::Explicit,
    )
    .expect("explicit GROUP BY treats subquery pattern anchors as fresh bindings");

    // Under implicit grouping, `MATCH (n)` correlates with outer `n` and is rejected.
    let err = check_item_grouping(
        &collect_match_n,
        &[],
        &Imports::new(),
        &outer,
        SubqueryScopeMode::Implicit,
    )
    .expect_err("implicit grouping rejects correlated pattern anchor outside grouping keys");
    assert!(
        err.to_string().contains("must be a grouping key"),
        "got: {err}"
    );

    // `COUNT { RETURN a.p }`: inset property `a.p` matches `GROUP BY a.p` under
    // explicit grouping, but reads outer `a` (not `a.p`) under implicit grouping.
    let count_ap = Expr::CountSubquery {
        query: body(vec![return_clause(vec![item(prop("a", "p"))])]),
        origin: SubqueryOrigin::Subquery,
    };
    let key_ap = prop("a", "p");
    check_item_grouping(
        &count_ap,
        &[&key_ap],
        &Imports::new(),
        &outer,
        SubqueryScopeMode::Explicit,
    )
    .expect("explicit GROUP BY allows inset property grouping key inside subquery");

    let err = check_item_grouping(
        &count_ap,
        &[&key_ap],
        &Imports::new(),
        &outer,
        SubqueryScopeMode::Implicit,
    )
    .expect_err("implicit grouping rejects non-grouping outer variable `a` inside subquery");
    assert!(
        err.to_string().contains("must be a grouping key"),
        "got: {err}"
    );
}
