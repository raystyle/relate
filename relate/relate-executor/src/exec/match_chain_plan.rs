//! Planning half of the streaming `MATCH` pipeline (`match_chain`): classifies
//! clauses into [`Transform`] stages, trims non-beneficial trailing stages,
//! probes the shared barrier rung order ([`probe_barrier`]), and opens the
//! barrier's [`Terminal`] consumer (aggregation fold, bounded sink, or
//! collector).

use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::convert::Infallible;
use std::num::NonZeroUsize;

use relate_core::Result;
use relate_ir::{Clause, Expr, MatchMode, PathPattern};
use relate_planner::MatchStrategy;

use crate::ctx::ExecCtx;
use crate::overlay::ExecGraph;

use super::classification::{ClassSlots, ProjectionClass, ProjectionFields};
use super::match_arm::hash_join_disabled;
use super::match_cap::{has_eager_page, page_want, PageWant};
use super::match_collector::{Collected, Collector};
use super::match_consumer::{may_open_sink, open_sink, Sink};
use super::match_folds::fold_would_take;
use super::match_stage_cache::MatchStageCache;
use super::pattern_policies::{MatchFold, RowFold};
use super::project::{maps_each_row, open_match_fold, streams_into_projection};
use super::pushdown::{live_from, match_limit_cap};
use super::scope::{ExecScope, Scope};
use super::sink::{sinkable_projection, SinkProjection};
use super::unwind::UnwindSource;

/// The most stages one run covers. A stage's flush and finish recurse into
/// the next stage, so the run length bounds the native stack depth
/// independently of how long the statement is; clauses past the cap are
/// barriers and take the held path.
const MAX_STAGES: usize = 16;

/// What a stage does to a batch of rows, with everything only that kind of
/// stage reads.
pub(super) enum Transform<'a> {
    /// A plain or `OPTIONAL` `MATCH`.
    Match {
        optional: bool,
        patterns: &'a [PathPattern],
        where_clause: Option<&'a Expr>,
        /// The sink projection of the clause after the run, set on the
        /// last stage when one is sinkable.
        projection: Option<SinkProjection<'a>>,
        /// What the stage's input rows keep (the suffix's names).
        live_in: Option<HashSet<String>>,
        /// The statement's clauses after this one: the operator ladder
        /// reads the suffix to prove answer shapes, as for the held clause.
        tail: &'a [Clause],
        /// Per-stage hoisted setup (flattened conjuncts, resolved patterns with
        /// `WalkPlans`/`RouteCaches`, schema-keyed scopes, sticky structural
        /// declines) shared across all streaming batches of this read-only stage.
        cache: Box<MatchStageCache<'a>>,
    },
    /// A projection-only `WITH`: the classification (carrying this
    /// stage's star exclusion) and the clause-loop scope the stage runs
    /// under, owned — the stage outlives the arm that classified it, so
    /// a borrowed scope would pin the clause loop's working copy against
    /// its WITH-boundary advance. The owned scope is the run's advanced
    /// working copy ([`stage_run`] steps its star exclusion after each
    /// accepted `WITH`), so the class's exclusion and the scope's are
    /// one fact, never a snapshot beside a cursor.
    With {
        class: ProjectionClass<'a>,
        scope: Option<ExecScope>,
    },
    /// An `UNWIND` (and the `FOR` that lowers to one): the clause's own
    /// generator, each input row expanded and every produced row offered
    /// on the moment it exists, so the stage holds no expansion.
    Unwind(RefCell<UnwindSource<'a>>),
}

/// The barrier consumer at the tail of a streamed run.
pub(super) enum Terminal<'a> {
    /// The aggregation of the barrier after the run.
    Fold(Box<MatchFold<'a>>),
    /// The bounded sink of the barrier after the run (ADR-0555 §3): the last
    /// stage's projected rows fold into it as they arrive.
    Sink(Box<Sink<'a>>),
    /// The vector the barrier after the run receives.
    Rows(Collector),
}

impl Terminal<'_> {
    /// The consumer of what the last stage emits: every kind of terminal takes
    /// rows through the one [`RowFold`] contract.
    pub(super) fn consumer(&self) -> &dyn RowFold {
        match self {
            Terminal::Fold(fold) => fold.as_ref(),
            Terminal::Sink(sink) => sink.as_fold(),
            Terminal::Rows(collector) => collector,
        }
    }

    /// Bytes retained by the terminal until the barrier consumes it (for the
    /// terminal stage's PROFILE record).
    pub(super) fn retained_bytes(&self) -> u64 {
        match self {
            Terminal::Sink(sink) => sink.retained_bytes(),
            Terminal::Rows(collector) => collector.retained_bytes(),
            Terminal::Fold(_) => 0,
        }
    }

    /// Whether a preceding `MATCH` stage pushes its rows straight into this
    /// terminal's [`RowFold`] during its walk, rather than returning a
    /// (possibly sink-projected) batch to offer after the walk. A bounded
    /// collector takes pushed rows so the walk halts as soon as its page fills;
    /// an unbounded collector takes returned rows so sink projection stays attached.
    pub(super) fn accepts_pushed_rows(&self) -> bool {
        match self {
            Terminal::Fold(_) | Terminal::Sink(_) => true,
            Terminal::Rows(collector) => collector.page_bound().is_some(),
        }
    }
}

/// The stage `clauses[0]` is, or `None` when it is a barrier.
///
/// A plain `MATCH` is a stage unless the held path serves it better: the
/// fold family taking it with its aggregate, a limit cap stopping its walk,
/// or any shape a per-batch run would not serve identically. A `WITH` is a
/// stage when it only maps rows; its class reads the star exclusion off
/// the working scope the run advances — the one authority, never a
/// separately stepped cursor.
fn stage_transform<'a>(
    ctx: ExecCtx<'a>,
    clauses: &'a [Clause],
    scope: Scope<'_>,
) -> Result<Option<Transform<'a>>> {
    let value_scope = ctx.value_scope();
    match &clauses[0] {
        Clause::Match {
            optional,
            match_mode: MatchMode::DifferentRelationships,
            patterns,
            where_clause,
            search: None,
            using_index: _,
            using_join: _,
        } => {
            let optional = *optional;
            let ExecCtx { graph, params, .. } = ctx;
            // A MATCH planned as HashJoinCrossClause builds a hash table /
            // SemiMask over the whole entering row set; chopping it into
            // CHAIN_BATCH streaming batches would re-scan the unshared probe
            // side once per batch instead of once for the whole clause.
            if !optional
                && ctx.strategy(0) == Some(&MatchStrategy::HashJoinCrossClause)
                && !hash_join_disabled()
            {
                return Ok(None);
            }
            if !optional {
                // The widest cap arming (one entering row) is the conservative
                // question.
                if match_limit_cap(
                    &clauses[1..],
                    patterns,
                    where_clause.as_ref(),
                    graph,
                    params,
                    None,
                )?
                .is_some()
                {
                    return Ok(None);
                }
                // The fold family answers a `MATCH` plus its aggregate in one
                // pass over the whole entering row set; a rung that would take
                // this clause keeps it out of the streaming stages.
                if fold_would_take(graph, clauses, params, value_scope)? {
                    return Ok(None);
                }
            }
            Ok(Some(Transform::Match {
                optional,
                patterns,
                where_clause: where_clause.as_ref(),
                projection: None,
                live_in: live_from(clauses),
                tail: &clauses[1..],
                cache: Box::new(MatchStageCache::new(
                    graph,
                    patterns,
                    MatchMode::DifferentRelationships,
                    where_clause.as_ref(),
                )),
            }))
        }
        Clause::With { .. } => {
            let spec = ProjectionFields::of_projection(&clauses[0])?;
            if !maps_each_row(&spec) {
                return Ok(None);
            }
            let class = super::project::classed(
                ctx.graph,
                &spec,
                scope,
                super::aggregate::EmptyKeylessAgg::Identity,
            )?;
            Ok(Some(Transform::With {
                class,
                scope: scope.to_owned_scope(),
            }))
        }
        Clause::Unwind { expression, alias } => Ok(Some(Transform::Unwind(RefCell::new(
            UnwindSource::new(&clauses[1..], expression, alias),
        )))),
        _ => Ok(None),
    }
}

/// The run of stages starting at `clauses[0]`. A trailing `WITH` whose
/// barrier is not an aggregation is dropped from the run: it would only
/// feed a collector what the preceding `MATCH`'s sink projection already
/// builds.
pub(super) fn stage_run<'a>(
    ctx: ExecCtx<'a>,
    clauses: &'a [Clause],
    scope: Scope<'_>,
) -> Result<(Vec<Transform<'a>>, Option<ExecScope>)> {
    // The run's working scope: cloned from the entry scope once and its
    // star exclusion advanced after each accepted `WITH` stage through
    // the scope's own classification-time advance
    // ([`ExecScope::advance_exclusion_for_with`] — the same stepping
    // [`ExecScope::advance_for_with`] performs, without the frame
    // re-publish: the chain classifies before it runs). The `WITH` a
    // stage owns is this advanced scope, so the class's exclusion and
    // the scope's are one fact — and the run's final scope is returned,
    // never dropped: the barrier after the chain consumes clauses whose
    // classification must see the advances the chain already made.
    let mut cur_scope = scope.to_owned_scope();
    let mut run = Vec::new();
    while run.len() < MAX_STAGES {
        let Some(rest) = clauses.get(run.len()..).filter(|rest| !rest.is_empty()) else {
            break;
        };
        let Some(transform) = stage_transform(
            ctx.at_clause_offset(run.len()),
            rest,
            Scope::from(cur_scope.as_ref()),
        )?
        else {
            break;
        };
        advance_run_scope(&mut cur_scope, &transform);
        run.push(transform);
    }
    while let Some(last) = run.last() {
        if keeps_last_stage(ctx.graph, last, &clauses[run.len()..]) {
            break;
        }
        run.pop();
    }
    // Derive the post-run scope from the retained run: only `WITH` stages
    // advance the star exclusion, and each `WITH` owns its entry scope, so
    // advancing the last retained `WITH`'s scope once yields the exact scope
    // the barrier after the run classifies under.
    let final_scope = run
        .iter()
        .rev()
        .find_map(|transform| match transform {
            Transform::With { scope: entry, .. } => {
                let mut out = entry.clone();
                advance_run_scope(&mut out, transform);
                Some(out)
            }
            Transform::Match { .. } | Transform::Unwind(_) => None,
        })
        .unwrap_or_else(|| scope.to_owned_scope());
    Ok((run, final_scope))
}

/// Step the run's working scope past an accepted stage: a `WITH` advances
/// the star exclusion ([`ExecScope::advance_exclusion_for_with`]); every
/// other stage leaves it. The one stepping both the build and the replay
/// after a trim apply.
fn advance_run_scope(cur_scope: &mut Option<ExecScope>, transform: &Transform<'_>) {
    if let (Some(cur), Transform::With { class, .. }) = (cur_scope, transform) {
        cur.advance_exclusion_for_with(class.fields.items);
    }
}

/// Whether the run keeps its last stage before the barrier `rest[0]`
/// (`rest` is the run's suffix). A `MATCH` is always kept. A `WITH` or
/// `UNWIND` stays when the barrier folds the run's rows (an aggregation),
/// discards them (`FINISH`), or bounds them ([`bounds_the_barrier`]): the
/// upstream walk or generator stops as soon as the page fills (or retains
/// only the bounded top-k / distinct state). Otherwise a trailing `WITH`
/// would only hand an unbounded collector what the preceding `MATCH`'s sink
/// projection already builds, and a trailing `UNWIND` would hand a collector
/// its whole expansion instead of letting the clause loop stream it. Static:
/// no bound is evaluated here.
fn keeps_last_stage(graph: &ExecGraph<'_>, last: &Transform<'_>, rest: &[Clause]) -> bool {
    let next = rest.first();
    let folds = streams_into_projection(next) || matches!(next, Some(Clause::Finish));
    match last {
        Transform::Match { .. } => true,
        Transform::With { .. } | Transform::Unwind(_) => folds || bounds_the_barrier(graph, rest),
    }
}

/// Whether the run's terminal before `rest[0]` keeps a bounded share of
/// its rows: a bounded sink ([`may_open_sink`]) or an un-ordered eager
/// page ([`has_eager_page`]) — the two forms [`terminal`] opens for a
/// barrier that does not fold, read before any bound is evaluated.
fn bounds_the_barrier(graph: &ExecGraph<'_>, rest: &[Clause]) -> bool {
    rest.first().is_some_and(|next| may_open_sink(graph, next)) || has_eager_page(rest)
}

/// The collector terminal: decides the [`Collected`] shape once from the
/// run's last stage. A last `MATCH` keeps a declined sink's projection and
/// collects its projected rows (the barrier adopts them pre-projected);
/// without one — or for a last `UNWIND` — it collects bindings trimmed to
/// what `rest` still reads (releasing any sink projection built only for a
/// sink). A last `WITH` already projected its rows, so its bindings are
/// never trimmed.
fn collect<'a>(
    graph: &ExecGraph<'_>,
    transforms: &mut [Transform<'a>],
    projection: Option<SinkProjection<'a>>,
    rest: &[Clause],
    keep: Option<NonZeroUsize>,
) -> Result<Terminal<'a>> {
    let last = transforms
        .last_mut()
        .expect("a non-empty run has a last stage");
    // A bounded collector receives pushed raw rows during a `MATCH` stage's
    // walk (`accepts_pushed_rows() == true`), which requires `projection` to
    // remain `None`; only an unbounded collector attaches a sink projection.
    let shape = match (last, projection, keep) {
        (
            Transform::Match {
                projection: owned, ..
            },
            Some(projection),
            None,
        ) => {
            *owned = Some(projection);
            Collected::SinkProjected
        }
        (Transform::With { .. }, _, _) => Collected::Bindings(None),
        (Transform::Match { .. }, _, _) | (Transform::Unwind(_), _, _) => {
            Collected::Bindings(live_from(rest))
        }
    };
    Ok(Terminal::Rows(Collector::open(graph, shape, keep)?))
}

/// The outcome of probing the barrier's rungs ([`probe_barrier`]): an
/// aggregation fold, a bounded/count-only sink, the caller's middle rung (a
/// multi-stage chain on the head `MATCH`), or a decline carrying any sinkable
/// projection built for the bounded-sink probe so a chain tail's collector
/// can adopt it without re-checking the clause.
// Built once per clause probe and immediately unpacked by value; boxing its
// larger variants would force an unnecessary allocation on `open_match_consumer`.
#[allow(clippy::large_enum_variant)]
pub(super) enum BarrierProbe<'a, C> {
    Fold(MatchFold<'a>),
    Sink(Sink<'a>),
    Middle(C),
    Declined(Option<SinkProjection<'a>>),
}

/// Probe the barrier rungs for `next` in their one priority order:
/// 1. `FINISH` -> count-only sink
/// 2. aggregating `WITH`/`RETURN` -> [`MatchFold`]
/// 3. caller's middle rung (`try_middle`: a multi-stage chain on the head
///    `MATCH`, `Ok(None)` at a chain's tail)
/// 4. bounded `DISTINCT` / `ORDER BY … LIMIT` -> [`Sink`]
pub(super) fn probe_barrier<'a, C>(
    ctx: ExecCtx<'a>,
    next: &'a Clause,
    slot: &'a OnceCell<ProjectionClass<'a>>,
    scope: Scope<'_>,
    empty_keyless_agg: super::aggregate::EmptyKeylessAgg,
    try_middle: impl FnOnce() -> Result<Option<C>>,
) -> Result<BarrierProbe<'a, C>> {
    let ExecCtx { graph, params, .. } = ctx;
    if matches!(next, Clause::Finish) {
        return Ok(BarrierProbe::Sink(Sink::count_only()));
    }
    if let Some(fold) = open_match_fold(graph, Some(next), slot, params, scope, empty_keyless_agg)?
    {
        return Ok(BarrierProbe::Fold(fold));
    }
    if let Some(middle) = try_middle()? {
        return Ok(BarrierProbe::Middle(middle));
    }
    // When the barrier has a bounded form, the sink takes the projection so
    // the last stage pushes its raw rows straight into it (no per-batch
    // `Vec<Row>` accumulation, and key-before-project on `TopKWindow`).
    let mut projection = sinkable_projection(graph, next);
    if let Some(sink) = open_sink(ctx, next, slot, &mut projection)? {
        return Ok(BarrierProbe::Sink(sink));
    }
    Ok(BarrierProbe::Declined(projection))
}

/// Open the run's terminal consumer before `rest`: tries the shared barrier
/// rungs ([`probe_barrier`]), then resolves an un-ordered eager page or falls
/// back to collecting every row.
pub(super) fn terminal<'a>(
    ctx: ExecCtx<'a>,
    transforms: &mut [Transform<'a>],
    rest: &'a [Clause],
    slots: &'a ClassSlots<'a>,
    after_idx: usize,
    run_scope: Option<&ExecScope>,
    empty_keyless_agg: super::aggregate::EmptyKeylessAgg,
) -> Result<Terminal<'a>> {
    let ExecCtx { graph, params, .. } = ctx;
    let Some(next) = rest.first() else {
        return collect(graph, transforms, None, rest, None);
    };
    // The barrier's fold classifies under the run's advanced scope — the
    // WITH boundaries the chain consumed are already stepped past it,
    // exactly as the clause loop's own scope will be when the barrier's
    // clause runs.
    let projection = match probe_barrier::<Infallible>(
        ctx,
        next,
        slots.slot(after_idx),
        Scope::from(run_scope),
        empty_keyless_agg,
        || Ok(None),
    )? {
        BarrierProbe::Fold(fold) => return Ok(Terminal::Fold(Box::new(fold))),
        BarrierProbe::Sink(sink) => return Ok(Terminal::Sink(Box::new(sink))),
        BarrierProbe::Middle(never) => match never {},
        BarrierProbe::Declined(projection) => projection,
    };
    // An un-ordered eager page resolves its want once here: an empty page
    // counts its rows in the count-only sink (the barrier lands on no rows,
    // as `open_sink`'s own empty page does), any other page collects up to
    // the rows it keeps. Every other barrier collects every row.
    match page_want(rest, graph, params)? {
        PageWant::Zero => Ok(Terminal::Sink(Box::new(Sink::count_only()))),
        PageWant::Keep(keep) => collect(graph, transforms, projection, rest, Some(keep)),
        PageWant::NoPage => collect(graph, transforms, projection, rest, None),
    }
}
