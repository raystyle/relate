//! The atomic-leaf classification's own pins — `classify_leaf` and the
//! row-variable question its property arm consults
//! (`relate_ir::mentions_any_variable`): what the classification admits as a
//! leaf and what it keeps atomic (the aggregate-carrying target, the
//! non-row target including literals and client parameters, the
//! dynamic spellings, the nameless rejected leaves). Split out of
//! `tests.rs` (itself split out of `agg.rs` for the size gate) when
//! that file grew past its healthy size again; the grouping-key and
//! star/discipline batteries stay there.

use super::*;

/// [`implicit`] over one aggregating item — `count(*)` composed with
/// `expr` — the one admission call every case below makes, accepted or
/// rejected by its two combinator wrappers.
fn beside_an_aggregate(expr: &Expr) -> Result<()> {
    implicit(&[item(plus(Expr::CountStar, expr.clone()))])
}

/// [`beside_an_aggregate`]'s admitting combinator: panics naming the
/// expression on a rejection.
fn accepts_beside_an_aggregate(expr: Expr) {
    beside_an_aggregate(&expr)
        .unwrap_or_else(|e| panic!("must be admitted beside an aggregate ({expr:?}): {e}"));
}

/// [`beside_an_aggregate`]'s rejecting combinator: the rejection's
/// text, for the case's own assertion to read.
fn rejects_beside_an_aggregate(expr: Expr) -> String {
    beside_an_aggregate(&expr)
        .expect_err(&format!("must be rejected beside an aggregate ({expr:?})"))
        .to_string()
}

/// A rejected leaf whose shape names no variable must still raise: the
/// rejection is decided by the leaf, the *name* in its message is
/// best-effort. Chained properties (`a.p.q`), properties of row-reading
/// containers (`{a: n}.a`), and map-projection shorthand on a
/// non-variable target have no bare-variable root, and gating the error
/// on the extracted name let them pass silently.
#[test]
fn a_rejected_leaf_without_a_nameable_variable_still_raises() {
    let chained = Expr::property(prop("a", "p"), "q".into());
    let container_prop = Expr::property(map_expr(&[("a", var("n"))]), "a".into());
    for leaf in [chained, container_prop] {
        let err = check_item_grouping(
            &leaf,
            &[],
            &Imports::new(),
            &Default::default(),
            SubqueryScopeMode::Implicit,
        )
        .expect_err("a non-grouping leaf must be rejected");
        // The rejection fires; with no nameable variable the message
        // carries no `…sub-expression `x`` clause.
        assert!(
            err.to_string().contains("must be a grouping key"),
            "got: {err}"
        );
    }
    // A nameable leaf still names the variable.
    let err = check_item_grouping(
        &var("a"),
        &[],
        &Imports::new(),
        &Default::default(),
        SubqueryScopeMode::Implicit,
    )
    .expect_err("a bare non-grouping variable is rejected");
    assert!(err.to_string().contains("`a`"), "got: {err}");
}

/// A property whose target carries an aggregation is an aggregating
/// expression, not a row leaf: `max(a.p).q` and `collect(n)[0].q` carry
/// no variable reference outside their aggregate calls, so the grouping
/// discipline admits them (the reference engine plans both). A mixed
/// target surfaces its own non-aggregated leaf, and a chained property
/// of a row expression stays one atomic leaf the key match compares
/// whole.
#[test]
fn property_over_an_aggregate_is_aggregating() {
    // `max(a.p).q` beside an aggregate: fully aggregated, admitted.
    accepts_beside_an_aggregate(Expr::property(max(prop("a", "p")), "q".into()));
    // A mixed target surfaces its non-aggregated leaf: `b.q` is read
    // outside the aggregate.
    let err = rejects_beside_an_aggregate(Expr::property(
        plus(prop("b", "q"), collect(var("x"))),
        "p".into(),
    ));
    assert!(err.contains("`b`"), "got: {err}");
    // A chained property of a row expression stays atomic: `a.p.q` under
    // `GROUP BY a.p` is not the key (the leaf names no variable — a
    // chained property's best-effort name is empty by design).
    let err = grouped_by(
        &[
            item(Expr::property(prop("a", "p"), "q".into())),
            item(collect(var("c"))),
        ],
        &[prop("a", "p")],
    )
    .expect_err("a chained property of a row expression stays one leaf")
    .to_string();
    assert!(err.contains("must be a grouping key"), "got: {err}");
    // ...and under `GROUP BY a.p.q` the verbatim key is admitted.
    grouped_by(
        &[
            item(Expr::property(prop("a", "p"), "q".into())),
            item(collect(var("c"))),
        ],
        &[Expr::property(prop("a", "p"), "q".into())],
    )
    .expect("the verbatim chained key is its own grouping key");
    // The dynamic property spelling rides the same arms: over an
    // aggregate it is aggregating (`max(a.p)[$k]` — a parameter key, a
    // per-row constant that is no grouping candidate)...
    accepts_beside_an_aggregate(dyn_prop(max(prop("a", "p")), param("k")));
    // ...of a row variable it is the atomic leaf — verbatim as its own
    // key (`a[k]` under `GROUP BY a[k]`), or, with a constant key,
    // through the base-variable allowance (`a[$k]` under `GROUP BY a`).
    // A row-expression key does not: it surfaces as its own
    // non-grouping leaf, so a group-varying key is rejected exactly as
    // an ungrouped variable would be.
    grouped_by(
        &[item(dyn_prop(var("a"), var("k"))), item(collect(var("c")))],
        &[dyn_prop(var("a"), var("k"))],
    )
    .expect("the verbatim dynamic key is its own grouping key");
    grouped_by(
        &[
            item(dyn_prop(var("a"), param("k"))),
            item(collect(var("c"))),
        ],
        &[var("a")],
    )
    .expect("a constant-keyed dynamic property of a bare-variable key resolves like the key");
    let err = grouped_by(
        &[item(dyn_prop(var("a"), var("k"))), item(collect(var("c")))],
        &[var("a")],
    )
    .expect_err("a row-varying dynamic key is a non-grouping leaf")
    .to_string();
    assert!(
        err.contains("`k`"),
        "the varying key is the named leaf: {err}"
    );
}

/// A property whose target mentions no row variable is not a row leaf:
/// the walk descends into the target and finds no row leaves, exactly
/// as it does through the call and indexing shapes, so an aggregate
/// combined with a constant or client-parameter property access is
/// admitted — `count(*) * {a: 1}.a`, `count(*) * date('2024-01-01').year`,
/// `count(*) * point({x: 1.0, y: 2.0}).x`, `count(*) * $p.x`,
/// `count(*) * date($d).year`, and arithmetic wrapping one. Arithmetic
/// inside a container (`{a: 1 + 2}.a`), chained properties
/// (`{a: {b: 2}}.a.b`, `$p.a.b`), the lowering's folded value, and
/// volatile call sites (`rand()`, `rand().x`) all ride the same descent.
#[test]
fn a_property_of_a_non_row_target_is_admitted_beside_an_aggregate() {
    use relate_ir::body_descent_fixtures::count_subquery;

    let map_prop = || Expr::property(map_expr(&[("a", Expr::Int(1))]), "a".into());
    for expr in [
        // Map literal, temporal constructor, point constructor, and
        // arithmetic over a constant's property.
        map_prop(),
        Expr::property(
            scalar_call("date", &[Expr::String("2024-01-01".into())]),
            "year".into(),
        ),
        Expr::property(
            scalar_call(
                "point",
                &[map_expr(&[
                    ("x", Expr::Float(1.0)),
                    ("y", Expr::Float(2.0)),
                ])],
            ),
            "x".into(),
        ),
        plus(map_prop(), Expr::Int(1)),
        // Client-parameter property targets: client parameters are
        // fixed per statement, never row/grouping inputs.
        Expr::property(param("p"), "x".into()),
        Expr::property(scalar_call("date", &[param("d")]), "year".into()),
        Expr::property(Expr::property(param("p"), "a".into()), "b".into()),
        Expr::property(
            map_expr(&[("a", Expr::property(param("p"), "x".into()))]),
            "a".into(),
        ),
        Expr::property(scalar_call("point", &[param("pt")]), "x".into()),
        Expr::property(count_subquery(param("k")), "x".into()),
        Expr::property(count_subquery(Expr::Int(1)), "x".into()),
        // The lowering's temporal-literal fold: `date('2024-01-01')`
        // reaches the check as a property of a folded value.
        Expr::property(
            Expr::RuntimeValue(relate_core::Value::Int(2024)),
            "year".into(),
        ),
        // Non-row spellings the walk admits whole: arithmetic inside
        // the container, and a chained component of a constant.
        Expr::property(
            map_expr(&[("a", plus(Expr::Int(1), Expr::Int(2)))]),
            "a".into(),
        ),
        Expr::property(
            Expr::property(
                map_expr(&[("a", map_expr(&[("b", Expr::Int(2))]))]),
                "a".into(),
            ),
            "b".into(),
        ),
        // The walk's own descents, the agreeing controls: a constant
        // list's index, a constant's call, and a unary of a constant.
        Expr::Subscript {
            expr: Box::new(Expr::List(vec![Expr::Int(1), Expr::Int(2)])),
            index: Box::new(Expr::Int(0)),
        },
        scalar_call("size", &[Expr::String("abc".into())]),
        scalar_call("abs", &[Expr::Int(-1)]),
        // Volatile call sites are no grouping input: the reference's
        // gate admits the bare call and the property on one.
        scalar_call("rand", &[]),
        scalar_call("timestamp", &[]),
        Expr::property(scalar_call("rand", &[]), "x".into()),
    ] {
        accepts_beside_an_aggregate(expr);
    }
}

/// Only row variables keep a property target atomic: bare row-variable
/// properties, containers/calls/subqueries that read a row variable, and
/// mixed parameter-plus-row targets all stay rejected beside an
/// aggregate, while a row read beside a constant still rejects naming
/// its variable.
#[test]
fn row_reading_targets_stay_leaves_beside_an_aggregate() {
    use relate_ir::body_descent_fixtures::count_subquery;

    let param_prop = Expr::property(param("p"), "x".into());
    for expr in [
        // A bare variable's property (`n.prop`).
        prop("n", "prop"),
        // A map that reads a variable keeps the property atomic.
        Expr::property(map_expr(&[("a", var("n"))]), "a".into()),
        // A call that reads a variable keeps its property atomic too.
        Expr::property(scalar_call("size", &[var("n")]), "x".into()),
        // A constructor over a row property (`date(n.d).year`).
        Expr::property(scalar_call("date", &[prop("n", "d")]), "year".into()),
        // Mixed parameter and row variable (`{a: $p.x, b: n}.a`).
        Expr::property(map_expr(&[("a", param_prop), ("b", var("n"))]), "a".into()),
        // A subquery reading a row variable (`(COUNT { RETURN n }).x`).
        Expr::property(count_subquery(var("n")), "x".into()),
    ] {
        let err = rejects_beside_an_aggregate(expr);
        assert!(err.contains("must be a grouping key"), "got: {err}");
    }
    // The discipline is narrowed, not removed: a row read beside the
    // constant still rejects naming its variable.
    let err = rejects_beside_an_aggregate(plus(
        Expr::property(map_expr(&[("a", Expr::Int(1))]), "a".into()),
        prop("n", "q"),
    ));
    assert!(err.contains("`n`"), "got: {err}");
}

/// Aggregating subclauses (`ORDER BY` and `WHERE` over an aggregating
/// projection) share `classify_leaf`: parameter properties such as
/// `count(*) * $p.x` and `count(*) * $p.x > 0` are admitted, while
/// unprojected row properties such as `count(*) * n.x` stay rejected.
#[test]
fn parameter_properties_are_admitted_in_aggregating_subclauses() {
    use super::super::subclause::check_subclause_agg_leaves;

    let mul = |left: Expr, right: Expr| binary(relate_ir::BinaryOp::Mul, left, right);
    let gt = |left: Expr, right: Expr| binary(relate_ir::BinaryOp::Gt, left, right);

    let items = vec![item(var("x")), item(Expr::CountStar)];
    let outer: crate::binding::Env = ["x", "n"].into_iter().map(scope_binding).collect();
    let imports = Imports::new();
    let scope = SubclauseScope::new(&items, None, false, &imports, &outer);

    let param_prop = Expr::property(param("p"), "x".into());
    let order_param = mul(Expr::CountStar, param_prop.clone());
    let where_param = gt(order_param.clone(), Expr::Int(0));

    check_subclause_agg_leaves(&scope, &order_param, &imports, "ORDER BY aggregation")
        .expect("ORDER BY count(*) * $p.x must be admitted");
    check_subclause_agg_leaves(&scope, &where_param, &imports, "WHERE aggregation")
        .expect("WHERE count(*) * $p.x > 0 must be admitted");
    check_aggregating_subclause(&scope, &param_prop, "ORDER BY")
        .expect("non-aggregating ORDER BY $p.x must be admitted");
    check_aggregating_subclause(&scope, &gt(param_prop, Expr::Int(0)), "WHERE")
        .expect("non-aggregating WHERE $p.x > 0 must be admitted");

    let order_row = mul(Expr::CountStar, prop("n", "x"));
    let where_row = gt(order_row.clone(), Expr::Int(0));

    let err = check_subclause_agg_leaves(&scope, &order_row, &imports, "ORDER BY aggregation")
        .expect_err("ORDER BY count(*) * n.x must stay rejected")
        .to_string();
    assert!(err.contains("non-projected expression"), "got: {err}");

    let err = check_subclause_agg_leaves(&scope, &where_row, &imports, "WHERE aggregation")
        .expect_err("WHERE count(*) * n.x > 0 must stay rejected")
        .to_string();
    assert!(err.contains("non-projected expression"), "got: {err}");

    let err = check_aggregating_subclause(&scope, &prop("n", "x"), "ORDER BY")
        .expect_err("non-aggregating ORDER BY n.x must stay rejected")
        .to_string();
    assert!(err.contains("non-projecting variable"), "got: {err}");
}

#[test]
fn a_chained_dynamic_target_descends_to_its_resolving_base_leaf() {
    // A dynamic property of a non-variable target is not an atomic leaf
    // (its base name is unresolvable whole): it descends, and the base
    // leaf resolves through the base-variable allowance — under
    // `GROUP BY a` via the allowance, under `GROUP BY a.meta` as the
    // exact key. Both were accepted before the dynamic leaf shape
    // landed and stay accepted after the variable-target gate.
    for keys in [var("a"), prop("a", "meta")] {
        grouped_by(
            &[
                item(dyn_prop(prop("a", "meta"), param("k"))),
                item(collect(var("c"))),
            ],
            std::slice::from_ref(&keys),
        )
        .unwrap_or_else(|e| panic!("GROUP BY {keys:?}: the base leaf resolves: {e}"));
    }
}

#[test]
fn a_row_varying_dynamic_key_in_a_nested_scope_is_its_own_read() {
    // The nested-scope walker (`LeafWalk::walk_expr`) shares `classify_leaf`:
    // a dynamic property whose key is a row read is not an atomic leaf, so the
    // key surfaces as its own read — `a[k]` inside a comprehension's WHERE
    // under `GROUP BY a` (a per-row `k`) is rejected naming `k`, instead of
    // being swallowed by the base-variable allowance on `a`.
    let items = vec![item(var("a")), item(collect(var("c")))];
    let outer: crate::binding::Env = ["a", "c", "k"].into_iter().map(scope_binding).collect();
    let check = |expr: &Expr| {
        let imports = Imports::new();
        let keys = [var("a")];
        let scope = SubclauseScope::new(&items, Some(&keys), false, &imports, &outer);
        check_post_projection_leaves(&scope, expr, "ORDER BY")
    };
    let varying = list_comp(
        collect(var("c")),
        Some(plus(dyn_prop(var("a"), var("k")), Expr::Int(1))),
    );
    let err = check(&varying)
        .expect_err("a row-varying dynamic key in a nested scope is a non-grouping read");
    assert!(
        err.to_string()
            .contains("ORDER BY refers to a non-projecting variable"),
        "the varying key is the rejected read: {err}"
    );
    // A constant key keeps the base variable's leaf shape: admitted
    // through the grouped `a`.
    let constant = list_comp(
        collect(var("c")),
        Some(plus(dyn_prop(var("a"), param("k")), Expr::Int(1))),
    );
    check(&constant)
        .expect("a constant-keyed dynamic property in a nested scope resolves through its base");
}

/// A chained property (`map.b.c`) is not a simple grouping leaf: even when
/// projected verbatim as its own column, referencing `map.b.c` inside an
/// aggregating expression (`map.b.c + count(*)`) is rejected as an implicit
/// grouping expression.
#[test]
fn chained_property_inside_aggregating_item_is_rejected() {
    let chained = Expr::property(prop("map", "b"), "c".into());
    let err = implicit(&[item(chained.clone()), item(plus(chained, Expr::CountStar))])
        .expect_err("chained property in aggregating expression must be rejected")
        .to_string();
    assert!(err.contains("must be a grouping key"), "got: {err}");
}

/// A static property chained onto a dynamic lookup (`x[k].p`) must not stop
/// at `x` when `x` is locally bound: `classify_leaf` treats `x[k].p` as a
/// compound property so `collect_scoped_leaves` / `LeafWalk::walk_expr`
/// descends through `x[k]` and surfaces the ungrouped outer key `k`.
#[test]
fn chained_property_over_dynamic_lookup_surfaces_row_key() {
    let chained_dyn = Expr::property(dyn_prop(var("x"), var("k")), "p".into());
    let comp = list_comp(collect(var("n")), Some(chained_dyn));
    let err = implicit(&[item(comp)])
        .expect_err("row-varying key inside x[k].p must be rejected")
        .to_string();
    assert!(err.contains("`k`"), "got: {err}");
}
