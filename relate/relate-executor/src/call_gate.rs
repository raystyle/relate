//! The compile-time builtin-call gate: every call of a planned statement
//! is resolved against the builtin registry before any row exists, so a
//! call the statement never evaluates (an empty pipeline, a short-circuited
//! operand) is refused exactly like an evaluated one. The per-call
//! resolution is the dispatcher's own (`eval::check_call_arity`); this
//! module owns only the plan-wide walk.

use relate_core::Result;
use relate_ir::Expr;
use relate_planner::LogicalPlan;

/// Reject the first call in `plan` outside its builtin row's arity
/// contract, with the error the evaluated call reports.
pub fn validate_function_calls(plan: &LogicalPlan) -> Result<()> {
    relate_planner::try_walk_plan_exprs(plan, &mut |expr| match expr {
        Expr::Function { name, args, .. } => {
            name.with_str(|text| crate::eval::check_call_arity(text, args))
        }
        _ => Ok(()),
    })
}
