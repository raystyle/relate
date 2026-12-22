//! The top-K growth policy both SEARCH scan shapes follow: when the
//! growth loop is complete, and how the next round's window widens.
//!
//! Whether a wider fetched window can reach a *new* candidate — the
//! growth precondition — is not policy but a fact of each scan shape,
//! stated at its call site: the scans grow (a candidate — the binding a
//! row names, or a pattern row's own binding — may sit arbitrarily deep
//! in the ranking, so a deeper fetched entry is a new possible survivor)
//! except a standalone fulltext source over a pre-bound entity, whose
//! candidate set is that one entity and which never widens
//! ([`crate::exec::fulltext::pre_bound_id`]); termination is the index's
//! (`may_widen`), never the shape's.
//!
//! The SKIP/LIMIT window pages over entities the whole MATCH statement
//! keeps (the pattern, the outer WHERE, a pre-bound binding), so both
//! loops widen while enough survivors have not been seen — for every
//! pattern shape alike (ADR-0678).

use relate_core::{Result, Value};

use super::{
    check_binding_kind, search_spec_candidates, Growth, RowSourceCtx, SearchEnv, SearchWindow,
    SourceScores,
};
use crate::row::Row;

/// What a scan shape's `take` decides after seeing one round's new
/// candidates: the round's own verdict on completion, so the loop never
/// re-derives the rule the shape already owns.
pub(super) enum Round {
    /// The round did not complete the window: widen and fetch again.
    NeedMore,
    /// The window is complete: stop growing.
    Done,
}

/// The fetch-and-widen skeleton both un-deferred row sources share: fetch
/// the ranked window, check the binding's kind, hand the round's *new*
/// candidates to `take`, and widen until `take` reports [`Round::Done`] or
/// the index cannot widen. A window that can keep nothing (LIMIT 0) ends
/// before any fetch. The scans grow — the binding is seeded per
/// candidate, so a wider window can reach candidates the current one
/// cannot — except a fetch restricted to the one `bound` entity (the
/// pre-bound fulltext shape), which never widens; termination is the
/// index's (`may_widen`).
///
/// Every wider round returns an identical superset prefix of the same
/// ranking (the index's contract), so the candidates an earlier round
/// already handed over are the first `processed` entries and only the
/// tail is fresh.
pub(super) fn grow_candidates(
    env: &SearchEnv<'_>,
    input: &Row,
    source: &RowSourceCtx<'_>,
    window: SearchWindow,
    bound: Option<i64>,
    mut take: impl FnMut(Vec<(Value, f64)>, &SourceScores) -> Result<Round>,
) -> Result<()> {
    let (search, binding_kind) = (source.search, source.binding_kind);
    if window.satisfied(0) {
        return Ok(());
    }
    let mut extra = 0usize;
    let mut processed = 0usize;
    while let Some(mut fetched) = search_spec_candidates(
        env,
        input,
        &search.spec,
        window,
        Growth::round(extra),
        bound,
        &search.binding_var,
    )? {
        check_binding_kind(binding_kind, fetched.kind)?;
        let seen = fetched.candidates.len();
        relate_core::invariant!(
            seen >= processed,
            "a wider SEARCH round returns a superset prefix of the narrower one"
        );
        let fresh = fetched.candidates.split_off(processed);
        processed = seen;
        if matches!(take(fresh, &fetched.source_scores)?, Round::Done) || !fetched.may_widen {
            break;
        }
        extra = widen_extra(extra, window.widen_base());
    }
    Ok(())
}

pub(super) fn widen_extra(extra: usize, base: usize) -> usize {
    extra.saturating_add(extra).max(base.max(1))
}
