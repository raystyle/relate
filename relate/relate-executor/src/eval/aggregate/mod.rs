//! The aggregate-fold leaves, at the value layer: the shared folds
//! ([`SumAcc`], [`fold_aggregate`]) and the horizontal family
//! ([`rewrite_horizontal_aggregates`] — the subset as one type, the
//! row-bound-list unpivot, and the fold). Both modules read only the
//! value layer below them; the grouped path (`exec::aggregate`) and the
//! row-predicate family read them through the `crate::eval` re-export
//! face, so every caller keeps the `crate::eval::…` path.

mod accumulator;
mod horizontal;
mod sum;

use relate_core::Error;

pub(crate) use accumulator::{fold_aggregate, FoldInput, Percentile, PercentileSample, StreamFold};
pub(crate) use horizontal::rewrite_horizontal_aggregates;
pub(crate) use sum::{Aggregate, SumAcc};

/// The one wrong-type sentence both number-only paths emit — the strict
/// sum()/avg() offer (in [`sum`]) and the strict numeric extraction (in
/// [`accumulator`]) — so the wording cannot drift between them.
pub(crate) fn needs_numbers(name: &str) -> Error {
    Error::ty(format!("{name}() needs numbers"))
}
