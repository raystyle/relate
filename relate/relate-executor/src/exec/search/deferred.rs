//! The deferred SEARCH scan: the source reads a variable this MATCH binds,
//! so the pattern matches first and each row's binding is filtered against
//! its own candidate list.

use std::collections::{HashMap, HashSet};

use relate_core::{Result, Value};
use relate_ir::{Expr, MatchMode, PathPattern, SearchClause};
use relate_model::EntityKind;

use super::growth::widen_extra;
use super::{
    attach_score, candidate_entity_id, check_binding_kind, search_spec_candidates, Growth,
    SearchEnv,
};
use crate::eval::where_clause_holds;
use crate::exec::match_clause::match_clause;
use crate::row::Row;

/// The deferred shape: matching the pattern first and filtering each row's
/// binding against its own candidate list. The window rule is the direct
/// path's (ADR-0678): SKIP and LIMIT page over the entities whose rows
/// survive, so a window with too few surviving candidates is widened, and
/// the LIMIT keeps the best-ranked survivors (every row of a kept entity
/// rides along).
pub(super) fn deferred_search_rows(
    env: &SearchEnv<'_>,
    input: &Row,
    binding_kind: Option<EntityKind>,
    match_mode: MatchMode,
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    search: &SearchClause,
) -> Result<Vec<Row>> {
    let ctx = env.ctx;
    // The pattern matches WITHOUT the MATCH's outer WHERE: the entity-side
    // conjuncts' verdict is evaluated and cached per matched row here
    // (window-invariant, so one probe serves every growth round), while
    // the score-referencing conjuncts post-filter once in
    // `search_match_clause` — the ADR-0678 split, so this probe never
    // sees a score and reads the plain row.
    let matched = match_clause(
        ctx,
        vec![input.clone()],
        false,
        match_mode,
        patterns,
        None,
        None,
        None,
        None,
        None,
    )?;
    let window = super::spec_window(env, input, &search.spec)?;
    let mut extra = 0usize;
    let mut pairs: Vec<(Row, RowState)> = matched
        .into_iter()
        .map(|row| (row, RowState::Pending))
        .collect();
    loop {
        let mut round = DeferredRound::default();
        for (row, state) in pairs.iter_mut() {
            let Some((id, rank, score)) =
                deferred_row_binding(env, row, window, extra, binding_kind, search, &mut round)?
            else {
                continue;
            };
            if state.resolve(id, score, || {
                where_clause_holds(ctx.graph, row, where_clause, ctx.params)
            })? {
                round.survive(id, rank, score);
            }
        }
        if round.may_widen && !window.has_enough_survivors(round.survivors.len()) {
            extra = widen_extra(extra, window.widen_base_with_skip());
            continue;
        }
        let mut top = window.top_window(window.skip(), round.survivors.len());
        for (&id, (_rank, score)) in &round.survivors {
            top.push(*score, id);
        }
        let kept: HashSet<i64> = top
            .into_sorted_rows()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut out = Vec::with_capacity(pairs.len());
        for (mut row, state) in pairs {
            let RowState::Survived { id, score } = state else {
                continue;
            };
            if !kept.contains(&id) {
                continue;
            }
            attach_score(&mut row, search.score_var.as_ref(), Value::Float(score));
            out.push(row);
        }
        return Ok(out);
    }
}

#[derive(Default)]
struct DeferredRound {
    may_widen: bool,
    survivors: HashMap<i64, (usize, f64)>,
}

impl DeferredRound {
    fn survive(&mut self, id: i64, rank: usize, score: f64) {
        self.survivors
            .entry(id)
            .and_modify(|slot| {
                if rank < slot.0 {
                    *slot = (rank, score);
                }
            })
            .or_insert((rank, score));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RowState {
    Pending,
    Rejected,
    Survived { id: i64, score: f64 },
}

impl RowState {
    fn resolve(
        &mut self,
        id: i64,
        score: f64,
        where_holds: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        match *self {
            Self::Pending => {
                if where_holds()? {
                    *self = Self::Survived { id, score };
                    Ok(true)
                } else {
                    *self = Self::Rejected;
                    Ok(false)
                }
            }
            Self::Rejected => Ok(false),
            Self::Survived { .. } => {
                *self = Self::Survived { id, score };
                Ok(true)
            }
        }
    }
}

/// One matched row's deferred binding: the row's own candidate list
/// decides whether its binding is a survivor, and at which rank and
/// score. Exactly one value per row, by construction; the caller
/// decides survival once the row's WHERE verdict is known.
fn deferred_row_binding(
    env: &SearchEnv<'_>,
    row: &mut Row,
    window: super::SearchWindow,
    extra: usize,
    binding_kind: Option<EntityKind>,
    search: &SearchClause,
    round: &mut DeferredRound,
) -> Result<Option<(i64, usize, f64)>> {
    let Some(fetched) = search_spec_candidates(
        env,
        row,
        &search.spec,
        window,
        Growth::round(extra),
        None,
        &search.binding_var,
    )?
    else {
        return Ok(None);
    };
    check_binding_kind(binding_kind, fetched.kind)?;
    round.may_widen |= fetched.may_widen;
    // One binding entry per matched row, by construction: the front
    // validates the binding variable as this MATCH's own pattern
    // variable, and the pattern binds it in every row it emits (this
    // scan's pattern match is non-optional, so no null-padded row rides
    // here). A miss is that broken invariant, the enumerated-candidate
    // contract's — a panic, never a silently short result set.
    let bound = row
        .get_name(&search.binding_var)
        .expect("every matched row binds the SEARCH variable");
    let Some(rank) = fetched
        .candidates
        .iter()
        .position(|(candidate, _)| bound.eq_non_null(candidate))
    else {
        return Ok(None);
    };
    let id = candidate_entity_id(bound)?;
    let score = fetched.candidates[rank].1;
    // A COMBINE fetch never widens, so this fetch is the row's only one:
    // its evidence rides on the matched row while the charged fetch is live.
    env.attach_source_scores(row, &fetched.source_scores, id);
    Ok(Some((id, rank, score)))
}

#[cfg(test)]
mod tests {
    use super::RowState;

    #[test]
    fn row_state_transitions_cache_verdict_and_never_re_evaluate() {
        let mut state = RowState::Pending;
        assert!(state.resolve(7, 0.9, || Ok(true)).unwrap());
        assert_eq!(state, RowState::Survived { id: 7, score: 0.9 });
        assert!(state
            .resolve(7, 0.9, || panic!("survived row must not re-evaluate WHERE"))
            .unwrap());
        assert_eq!(state, RowState::Survived { id: 7, score: 0.9 });

        let mut rejected = RowState::Pending;
        assert!(!rejected.resolve(8, 0.5, || Ok(false)).unwrap());
        assert_eq!(rejected, RowState::Rejected);
        assert!(!rejected
            .resolve(8, 0.5, || panic!("rejected row must not re-evaluate WHERE"))
            .unwrap());
        assert_eq!(rejected, RowState::Rejected);

        let mut errored = RowState::Pending;
        assert!(errored
            .resolve(9, 0.1, || Err(relate_core::Error::ty("not a bool")))
            .is_err());
        assert_eq!(errored, RowState::Pending);
    }
}
