//! The lowering boundary's authored-spelling collector: the one
//! whole-statement walk that records what the alias rewrite erases. Its
//! home is the aggregation module because its spelling test is the alias
//! table's one lookup — [`super::lowered_alias_name_of`] — the same
//! lookup the lowering's rewrite and the function-name admission gate
//! read.

use relate_names::FunctionName;
use relate_parser::{ExprKind, Statement};

use crate::ast::tree::walk_statement_tree;

use super::lowered_alias_name_of;

/// The authored spellings of every alias-resolved function call in
/// `stmt`, one entry per call site, in the whole-statement walk's order
/// (nested bodies included — the same reach the function-name admission
/// gate walks). The lowering rewrites each of these names to its display
/// spelling, erasing the authored text from the IR; this collector is
/// the one place it is preserved, because the statement-scoped query
/// notifications' deprecation lookup reads the authored spelling. Pure
/// syntax: every alias spelling is recorded — aggregate and scalar alike
/// — and which of them is deprecated stays the executor function
/// registry's fact, never a second table here. The spelling test is the
/// table's own lookup, [`lowered_alias_name_of`], the same one the
/// lowering's rewrite runs, so the collector and the rewrite admit
/// exactly one spelling set.
///
/// Infallible by construction: the walk's only failure mode is the
/// nesting-depth guard — the statement cap and the expression cap the
/// whole-tree walk carries — and the validation battery headed with
/// that same guard has already admitted the statement by the time the
/// lowering boundary runs; the expect states the invariant, never a
/// handled failure.
///
/// The walk itself is ADR-0918's recorded shape: one additional
/// whole-statement pass per compiled statement (the admission gate's
/// own walk shape, allocation-free unless an alias call exists) beside
/// the lowering, because threading a recorder through the lowering's
/// free-function recursion would touch every `lower_*` signature — the
/// alternative that ADR's Consequences section records and rejects.
pub(crate) fn collect_authored_alias_calls(stmt: &Statement) -> Vec<FunctionName> {
    let mut calls = Vec::new();
    let walked = walk_statement_tree(stmt, &mut |_| Ok(()), &mut |_| Ok(()), &mut |expr| {
        if let ExprKind::FunctionCall(call) = &expr.kind {
            if lowered_alias_name_of(&call.name).is_some() {
                calls.push(call.name.clone());
            }
        }
        Ok(())
    });
    walked.expect("the statement's and expressions' nesting depths were validated at the boundary");
    calls
}
