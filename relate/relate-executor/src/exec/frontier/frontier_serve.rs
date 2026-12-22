//! Serving shapes for the frontier row rung: capped prefix emission
//! (`Consumer::Capped`) and distinct-endpoint streaming / deferred-fold replay
//! (`Consumer::DistinctEndpoints`).

use relate_core::{NodeId, Result};

use crate::ctx::ExecCtx;
use crate::frontier_decline::{FrontierDeclineReason, FrontierRunDecline};
use crate::overlay::RetainedTotal;
use crate::row::Row;
use crate::workspace;

use super::super::pattern_policies::{fold_rows, reduce_row, MatchReduce, Matched, RowFold};
use super::frontier::FrontierRun;
use super::frontier_emit::{capped_rows, CappedRun};
use super::frontier_match::FrontierContract;
use super::frontier_run::{bind_boundary, for_each_admitted_endpoint, record_run, ClauseRun};

/// The row rung's run state: the clause's [`ClauseRun`] scaffold plus the
/// output container and its charge. Each serving shape takes `&mut` it and
/// adds only its own difference.
pub(super) struct Serving<'a, 'g> {
    pub(super) run: ClauseRun<'a, 'g>,
    pub(super) out: Vec<Row>,
    pub(super) out_retained: RetainedTotal,
}

/// The capped consumer's serving (the MatchCap rider's semantics, ADR-0475
/// over ADR-0478): one run per (row, seed) until the cap fills, the BFS
/// halting at the filling level (`capped_rows`' per-level halt probe) —
/// candidates never count toward nor block the cap, and a filled cap is a
/// contract-free prefix (Decision 4), so no later run, seed or row can
/// contribute a row it would keep. Each seed's run carries the still
/// remaining want as the emission's own parameter — the contract itself is
/// shared by every seed, never copied, and so are the clause's recycled
/// tables, handed back per seed. `Ok(Some(reason))` is the run-time
/// decline; `Ok(None)` is a served clause.
///
/// The cap is read once per row and seed as `remaining`'s shrinking bound,
/// so the loops leave fewer than `want` rows **only** when the whole
/// clause's witness set ran out before the cap filled — the BFS ended
/// naturally, and every seed's emission offered its one witness per
/// reached (seed, endpoint) pair. Such a short answer is not a prefix of a
/// larger one: the cap would have admitted the additional paths to the
/// already-reached pairs, so the pair-level set is the pair-shaped answer
/// to a full-enumeration question (`frontier_emit`'s module doc). The
/// buffered rows are discarded and the clause declines (`ShortCap`) — the
/// walker's cap rider emits exactly `min(want, paths)` rows (ADR-0475),
/// which is what `LIMIT n` promises. A run set that accepted **no** witness
/// is exempt: every pair it proved was disproven or none was reached, so
/// the empty answer is already exact and is served — no decline, and no
/// second walk.
pub(super) fn serve_capped_rows(
    serving: &mut Serving<'_, '_>,
    rows: &[Row],
    want: usize,
) -> Result<Option<FrontierDeclineReason>> {
    if let Some((fold, filter)) = serving.run.defer_fold() {
        serve_capped_deferred_fold(serving, rows, want, fold, &filter)
    } else {
        serve_capped_into_out(serving, rows, want, serving.run.reduce)
    }
}

/// Capped serving when a fold rides the clause (e.g. a chained `MATCH` stage
/// ahead of `RETURN ... LIMIT`): narrow `want` to what the downstream page
/// still needs, filter inside the loop via `ReduceSink::Filter` so rejected
/// rows never count against `want`, and offer into `fold` only after the
/// clause is proven not to decline (`ShortCap` / `BudgetCut`).
fn serve_capped_deferred_fold(
    serving: &mut Serving<'_, '_>,
    rows: &[Row],
    want: usize,
    fold: &dyn RowFold,
    filter: &MatchReduce<'_>,
) -> Result<Option<FrontierDeclineReason>> {
    let want = fold.page_bound().map_or(want, |bound| want.min(bound));
    if let Some(reason) = serve_capped_into_out(serving, rows, want, Some(filter))? {
        return Ok(Some(reason));
    }
    fold_rows(
        fold,
        serving.run.ctx.graph,
        std::mem::take(&mut serving.out),
    )?;
    Ok(None)
}

fn serve_capped_into_out(
    serving: &mut Serving<'_, '_>,
    rows: &[Row],
    want: usize,
    loop_reduce: Option<&MatchReduce<'_>>,
) -> Result<Option<FrontierDeclineReason>> {
    // The run fact the short-cap verdict keys on: whether any run accepted
    // a witness. Never inferred from the output buffer, which holds what
    // landed after the reduce tail (one row per witness here, but the
    // decline states a fact about the runs, not about a container).
    let mut accepted_any = false;
    for entering in rows {
        // The same cap read at row depth: a filled cap is a contract-free
        // prefix, so the remaining rows are not even seeded.
        if remaining(want, serving.out.len()).is_none() {
            break;
        }
        let seeds = serving.run.row_seeds(entering)?;
        for seed in seeds {
            // The one cap read: the loop stop and the bound handed to the
            // emission are the same fact, never a `filled` test beside a
            // re-derived `want - out.len()`.
            let Some(left) = remaining(want, serving.out.len()) else {
                break;
            };
            let answer = capped_rows(
                serving.run.ctx,
                seed,
                serving.run.contract,
                entering,
                left,
                &mut serving.run.tables,
                &mut serving.run.bufs,
            )?;
            let (matched, run) = match recorded_capped_run(answer) {
                Ok(served) => served,
                Err(reason) => return Ok(Some(reason.into())),
            };
            accepted_any |= !matched.is_empty();
            for (row, _used) in matched {
                emit_reduced_row(
                    serving.run.ctx,
                    row,
                    loop_reduce,
                    &mut serving.out,
                    &mut serving.out_retained,
                )?;
            }
            serving.run.tables = run.reclaim();
        }
    }
    // The loops left the cap unfilled: the pair-level witnesses are short
    // of the full-enumeration answer the cap admitted. Decline; the
    // buffered rows drop with `serving`. The unfilled verdict is
    // `remaining`'s own cap read, never a second spelling beside it. Zero
    // accepted witnesses is exempt: every pair the runs proved was
    // disproven or none was reached, so the empty answer is already exact
    // and is served — no decline, no second walk.
    if accepted_any && remaining(want, serving.out.len()).is_some() {
        return Ok(Some(FrontierRunDecline::ShortCap.into()));
    }
    Ok(None)
}

/// The distinct-endpoint consumer's serving: one row per accepting arrival
/// over the boundary variables, running to fixpoint or `max` — bounded by
/// the pair set, never the path count. The target's admission filters the
/// endpoints; the suffix's distinct/aggregate fold collapses the path
/// multiplicity the frontier never enumerated. The admission is
/// stage-fixed — a function of the node alone — so its memo is built once
/// for the whole clause: a node reached from many seeds *and many rows* is
/// checked once (LABS-1478). `Ok(Some(reason))` is the run-time decline;
/// `Ok(None)` is a served clause.
///
/// The clause's fold policy is decided once here, at clause scope, and
/// hands off to the one shape that serves it: a fold takes rows
/// irrevocably, so its shape parks and replays, while a consumer that can
/// take rows back streams them as each run finishes. Neither shape carries
/// the other's state.
pub(super) fn serve_distinct_endpoints(
    serving: &mut Serving<'_, '_>,
    rows: &[Row],
) -> Result<Option<FrontierDeclineReason>> {
    if let Some(fold) = serving.run.fold() {
        serve_parked_pairs(serving, rows, fold)
    } else {
        serve_endpoint_rows(serving, rows)
    }
}

/// The distinct-endpoint shape for a consumer that can take rows back:
/// every admitted endpoint of every run is emitted as that run finishes,
/// charged ahead of its landing.
fn serve_endpoint_rows(
    serving: &mut Serving<'_, '_>,
    rows: &[Row],
) -> Result<Option<FrontierDeclineReason>> {
    let Serving {
        run,
        out,
        out_retained,
    } = serving;
    let contract = run.contract;
    let reduce = run.reduce;
    for_each_admitted_endpoint(run, rows, |ctx, entering, seed, endpoint| {
        emit_endpoint_row(
            ctx,
            entering,
            contract,
            reduce,
            seed,
            endpoint,
            out,
            out_retained,
        )
    })
}

/// The distinct-endpoint shape under a fold: a fold takes rows
/// irrevocably and a later run can still decline, so every admitted
/// `(entering, seed, endpoint)` pair is parked — billed as it lands to a
/// clause-scoped retaining container (ADR-0555), so the expression cap
/// refuses excessive retention and releases the charge with `parked` —
/// and replayed only once the whole clause is proven.
///
/// Parked memory is bounded by admitted pair cardinality (never path
/// count), not final output cardinality: `DistinctEndpoints` also serves
/// `RETURN DISTINCT <expr> LIMIT k`, where multiple pairs can collapse
/// onto the same projected distinct key, so parking cannot stop at
/// `fold.page_bound()`. Only an already satisfied page (`fold.page_full()`)
/// skips enumeration up front, and replay halts as soon as
/// `fold.page_full()` holds.
fn serve_parked_pairs(
    serving: &mut Serving<'_, '_>,
    rows: &[Row],
    fold: &dyn RowFold,
) -> Result<Option<FrontierDeclineReason>> {
    if fold.page_full() {
        return Ok(None);
    }
    let Serving {
        run,
        out,
        out_retained,
    } = serving;
    // The parked pair carries the entering row itself: `rows` outlives the
    // loop, so a reference needs no index to re-resolve at the replay.
    let mut parked: Vec<(&Row, NodeId, NodeId)> = Vec::new();
    let mut parked_bytes = run.ctx.graph.retain_bytes(0)?;
    if let Some(reason) = for_each_admitted_endpoint(run, rows, |ctx, entering, seed, endpoint| {
        // The charge is the container's capacity growth — header and
        // reservation included — over the stride of the value that is
        // pushed.
        let pair = (entering, seed, endpoint);
        let growth = workspace::buffer_growth(
            parked.len(),
            parked.len() + 1,
            std::mem::size_of_val(&pair) as u64,
        );
        parked_bytes.add_bytes(ctx.graph, growth)?;
        parked.push(pair);
        Ok(())
    })? {
        return Ok(Some(reason));
    }
    // The parked pairs' emit, once every row's every seed has served.
    for (entering, seed, endpoint) in parked {
        if fold.page_full() {
            break;
        }
        run.ctx.graph.cancel_tick()?;
        emit_endpoint_row(
            run.ctx,
            entering,
            run.contract,
            run.reduce,
            seed,
            endpoint,
            out,
            out_retained,
        )?;
    }
    Ok(None)
}

/// The rung's one row-emission spelling (LABS-1077): reduce the spent
/// source row, drop it, then charge the landed row ahead of the push.
/// The drop comes before the charge for the same reason the
/// projection's output container drops its spent source first
/// (`exec/project.rs`): `row_retained_heap` counts a payload only when
/// every hold is the charged row's own, so a source row still alive
/// lends the landed row its Arcs and the landing charges slot bytes
/// only — the path payload a capped `RETURN p` emission retains would
/// never count. Both the capped consumer's served loop and the
/// distinct-endpoint consumer's row pass land through this one helper,
/// so the drop-before-charge accounting and the charge-ahead-of-landing
/// order have one spelling.
fn emit_reduced_row(
    ctx: ExecCtx<'_>,
    source: Row,
    reduce: Option<&MatchReduce<'_>>,
    out: &mut Vec<Row>,
    out_retained: &mut RetainedTotal,
) -> Result<()> {
    let landed = reduce_row(ctx.graph, source, reduce)?;
    if let Some(row) = landed {
        out_retained.add_row(ctx.graph, row.values())?;
        out.push(row);
    }
    Ok(())
}

/// One admitted endpoint's row: the entering row's own bindings, the
/// boundary pair's full node values (the values the projection's stub
/// refresh would produce) and the shared `reduce_row` tail. The one
/// spelling both distinct-endpoint emissions land through — the per-seed
/// pass and the fold's deferred replay — so a change to the binding or
/// the emission order cannot reach one without the other.
#[allow(clippy::too_many_arguments)]
fn emit_endpoint_row(
    ctx: ExecCtx<'_>,
    entering: &Row,
    contract: &FrontierContract<'_>,
    reduce: Option<&MatchReduce<'_>>,
    seed: NodeId,
    endpoint: NodeId,
    out: &mut Vec<Row>,
    out_retained: &mut RetainedTotal,
) -> Result<()> {
    let mut row = entering.clone();
    bind_boundary(&mut row, ctx, contract, seed, endpoint);
    emit_reduced_row(ctx, row, reduce, out, out_retained)
}

/// The capped emission's one cap read: how many rows the run may still
/// land, or `None` once the cap is filled — a contract-free prefix, no
/// later run, seed or row can contribute a row it would keep. The loop
/// stop and the bound handed to `capped_rows` are this same read, never a
/// `filled` test beside a re-derived `want - emitted`.
///
/// Filled means `emitted >= want`, so an exactly-filled cap is `None`:
/// `want.checked_sub(emitted)` would answer `Some(0)` there and leave the
/// loop running a zero-bounded BFS per remaining seed and row.
fn remaining(want: usize, emitted: usize) -> Option<usize> {
    (emitted < want).then(|| want - emitted)
}

/// One capped run's outcome through the rider's two facts — the capped
/// counterpart of [`super::frontier_run::recorded_run`]: the counters are
/// recorded either way (a declined run still walked — PROFILE's `[frontier]`
/// counters never change), and the served run yields its witness rows
/// together with the run for the caller's recycle. `Err` is the run-time
/// decline, the caller's fall-through; the rows and the run are one fact,
/// and a decline owns neither half — no row can ride out of a run the rule
/// never proved.
fn recorded_capped_run(
    answer: CappedRun,
) -> std::result::Result<(Matched, FrontierRun), FrontierRunDecline> {
    record_run(answer.facts());
    match answer {
        CappedRun::Served { matched, run } => Ok((matched, run)),
        CappedRun::Declined { reason, .. } => Err(reason),
    }
}
