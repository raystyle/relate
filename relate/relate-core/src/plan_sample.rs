//! Opt-in budgeted plan-time walk sampling configuration (`RELATE_PLAN_SAMPLE_BUDGET`).
//!
//! Disabled by default (`0`). When opted in with a positive lookup budget,
//! clamped to `MIN_PLAN_SAMPLE_BUDGET..=MAX_PLAN_SAMPLE_BUDGET`
//! (`10^3`..=`10^5` index/adjacency lookups) so high-uncertainty patterns can
//! run deterministic fixed-seed walk probes without unbounded plan-time work.

use std::cell::Cell;

use crate::env_value::present_env_value;

const PLAN_SAMPLE_BUDGET_ENV: &str = "RELATE_PLAN_SAMPLE_BUDGET";
const MIN_PLAN_SAMPLE_BUDGET: usize = 1_000;
const MAX_PLAN_SAMPLE_BUDGET: usize = 100_000;

thread_local! {
    static OVERRIDE: Cell<Option<usize>> = const { Cell::new(None) };
}

fn clamp_budget(n: usize) -> usize {
    if n == 0 {
        0
    } else {
        n.clamp(MIN_PLAN_SAMPLE_BUDGET, MAX_PLAN_SAMPLE_BUDGET)
    }
}

/// Resolve the active plan-time walk-sampling lookup budget (`0` = disabled).
///
/// Unset, blank, `0`, or unparseable values disable sampling (`0`) per ADR-0889.
pub fn resolve_plan_sample_budget() -> usize {
    if let Some(n) = OVERRIDE.with(Cell::get) {
        return clamp_budget(n);
    }
    present_env_value(std::env::var(PLAN_SAMPLE_BUDGET_ENV))
        .ok()
        .flatten()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .map_or(0, clamp_budget)
}

/// Return the active thread-local sampling budget override, if any.
/// Used by worker-thread dispatchers to propagate a caller's scoped override.
pub fn plan_sample_budget_override() -> Option<usize> {
    OVERRIDE.with(Cell::get)
}

/// Override the plan-time sampling budget for the duration of `f` on the
/// current thread (restored on unwind). Pass `0` to disable sampling.
pub fn with_plan_sample_budget<R>(budget: usize, f: impl FnOnce() -> R) -> R {
    struct Guard(Option<usize>);
    impl Drop for Guard {
        fn drop(&mut self) {
            OVERRIDE.with(|cell| cell.set(self.0));
        }
    }
    let prev = OVERRIDE.with(|cell| cell.replace(Some(budget)));
    let _guard = Guard(prev);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_and_thread_override_bounds() {
        assert_eq!(clamp_budget(0), 0);
        assert_eq!(clamp_budget(50), MIN_PLAN_SAMPLE_BUDGET);
        assert_eq!(clamp_budget(2_500), 2_500);
        assert_eq!(clamp_budget(500_000), MAX_PLAN_SAMPLE_BUDGET);
        with_plan_sample_budget(5_000, || {
            assert_eq!(resolve_plan_sample_budget(), 5_000);
        });
    }
}
