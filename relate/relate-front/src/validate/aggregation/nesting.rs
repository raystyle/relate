//! The nested-aggregation rule: an aggregating call must not carry
//! another aggregating call anywhere inside its arguments
//! (`count(count(*))`, `max(CASE WHEN false THEN count(*) ELSE 25 END)`,
//! `size(collect(sum(x)))`), in any projection clause of any statement
//! body — the top level's clause loop, a `CALL { … }` subquery body, a
//! `WHEN`/`ELSE` arm, a UNION arm beyond the head, a NEXT stage, or an
//! `EXISTS`/`COUNT`/`COLLECT { … }` subquery body.
//!
//! The concern is split from the root (REL8-2590) beside its siblings
//! (`order_by`, `non_aggregating`, `ambiguity`): the root's scope driver
//! invokes [`check_nested_aggregation_in_items`] both per item inside
//! `check_projection_items` (ahead of the non-constant and ambiguity
//! checks so the historical per-item error order is preserved) and across
//! nested statement bodies via `check_statement_tree_projections`.

use relate_error::{EngineError, ErrorKind};
use relate_parser::ReturnItem;

use crate::agg::contains_aggregation_anywhere;

use super::check_agg_args_with;

/// Check for nested aggregation: an aggregating call carrying another
/// aggregating call anywhere inside its arguments, e.g. the direct
/// `count(count(*))`. Both sides of the check read the full reach: the
/// walk descends into every expression child ([`walk_expr`](crate::ast::tree::walk_expr)'s
/// descent — a scalar wrapper's arguments included, so the `collect(…)`
/// inside `size(collect(sum(x)))` is visited and its own arguments
/// checked) and each argument is tested with
/// [`contains_aggregation_anywhere`], so an aggregate hidden in a `CASE`
/// arm, a list or map literal, or an `IN` operand rejects too. Subquery
/// bodies stay opaque here (they open their own aggregation scope) —
/// their own projection items are covered by the root driver's whole-tree
/// pass (`check_statement_tree_projections`).
fn check_nested_aggregation(expr: &relate_parser::Expr) -> Result<(), EngineError> {
    check_agg_args_with(
        expr,
        contains_aggregation_anywhere,
        ErrorKind::NestedAggregation,
        "aggregation functions cannot be nested",
    )
}

/// The one per-projection statement of the nested-aggregation rule:
/// every item of one projection clause answers
/// [`check_nested_aggregation`]. Both invocation sites in the root driver
/// ride this helper — the clause loop's item checks and
/// `check_statement_tree_projections` — so which projection positions
/// carry the rule is decided in one place.
pub(super) fn check_nested_aggregation_in_items(items: &[ReturnItem]) -> Result<(), EngineError> {
    items
        .iter()
        .try_for_each(|item| check_nested_aggregation(&item.expr))
}
