//! `ORDER BY id(n)` over the whole node population is already satisfied by
//! the scan: a plain `MATCH (n)` walks nodes in ascending id order, so the
//! sort is a no-op that still costs a full scan plus a top-k pass. Dropping
//! it leaves a plain `SKIP`/`LIMIT` page, which the executor pages eagerly
//! and stops early.
//!
//! Deliberately narrow: only ascending `id(n)` (never `elementId(n)`, whose
//! string order puts `n10` before `n2`), only a node scan (a relationship
//! scan walks adjacency, in source-node order, not id order), and only the
//! two-clause `[MATCH, RETURN]` statement whose `MATCH` carries no label,
//! property, predicate, hint or `SEARCH`.

use relate_ir::{is_agg_expr, Clause, Expr, OrderItem, Projection};
use relate_names::SmallName;

/// Clear the `ORDER BY` of a `[MATCH (n), RETURN … ORDER BY id(n)]`
/// statement; every other shape is left untouched.
pub(crate) fn drop_id_order_over_node_scan(clauses: &mut [Clause]) {
    let [matching, Clause::Return {
        distinct: false,
        group_by: None,
        items,
        order,
        skip,
        limit,
    }] = clauses
    else {
        return;
    };
    // Keep `ORDER BY id(n) ASC` when both `SKIP` and `LIMIT` are present so
    // the executor routes the page into its bounded `TopKWindow` and takes the
    // O(1) dense `SKIP` jump (REL8-3014); a `SKIP`-only query has no bounded
    // window, so dropping the sort still avoids an unbounded sort.
    if skip.is_some() && limit.is_some() {
        return;
    }
    let Some(var) = whole_population_node_var(matching) else {
        return;
    };
    let [OrderItem {
        expr,
        ascending: true,
    }] = &order[..]
    else {
        return;
    };
    if !is_id_of(expr, var)
        || items.iter().any(|item| is_agg_expr(&item.expr))
        || items
            .iter()
            .enumerate()
            .any(|(index, item)| shadows_var(item, index, var))
    {
        return;
    }
    order.clear();
}

/// The variable of a plain, whole-population, single-node `MATCH`.
fn whole_population_node_var(clause: &Clause) -> Option<&SmallName> {
    let plain = clause.plain_match()?;
    let [pattern] = plain.patterns else {
        return None;
    };
    let node = pattern.whole_population_node()?;
    // The facets the executor's counts ignore and this rewrite refuses.
    (!plain.hinted && node.path_variable.is_none() && !node.force_scan).then_some(node.variable)
}

/// Whether `expr` is exactly `id(var)`.
fn is_id_of(expr: &Expr, var: &SmallName) -> bool {
    match expr {
        Expr::Function {
            name,
            distinct: false,
            args,
        } if name.with_str(|text| text.eq_ignore_ascii_case("id")) => {
            matches!(&args[..], [Expr::Variable(arg)] if arg == var)
        }
        _ => false,
    }
}

/// Whether a projection item names a column `var` over an expression that
/// is not the scanned node itself, so `ORDER BY id(n)` would read that
/// column and not the node. Delegates to [`Projection::shadowed_name`].
fn shadows_var(item: &Projection, index: usize, var: &SmallName) -> bool {
    item.shadowed_name(index)
        .is_some_and(|name| var.with_str(|v| v == name))
}
