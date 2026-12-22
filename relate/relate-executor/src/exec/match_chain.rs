//! Streaming clause stages (ADR-0555, LABS-1439).
//!
//! The clause driver hands the rows of one clause to the next as a whole
//! vector. For `MATCH (a), (b) … MATCH …` that vector is the cross product
//! of the first clause, retained and charged against the per-value
//! expression cap although the second clause consumes it row by row. The
//! general rule this module states: **a clause that maps each input row to
//! zero or more output rows is a stage, not a barrier**. A run of stages
//! after a `MATCH` is one push pipeline: the head clause's walk offers each
//! finished row to the first stage ([`RowFold`], the contract the
//! aggregation fold already uses), a stage buffers at most [`CHAIN_BATCH`]
//! rows and runs its transform over them, and what the transform emits goes
//! to the next stage the same way — a `MATCH` stage by handing the next
//! stage to its operator ladder as the fold, so its own walk pushes row by
//! row and never builds the batch's output.
//!
//! **Stages** (stream; hold at most a batch per stage):
//! - a plain or `OPTIONAL` `MATCH` (default match mode, not `SEARCH`);
//! - a projection-only `WITH`: no aggregation, `DISTINCT`, `ORDER BY`,
//!   `SKIP` or `LIMIT` (the `WHERE` filter is per-row and streams);
//! - an `UNWIND` (and the `FOR` that lowers to one): each input row
//!   expanded by the clause's own generator, every produced row offered on
//!   as it is generated.
//!
//! **Barriers** (the pipeline ends before them; the held path takes the
//! rows): the breakers — aggregation, `DISTINCT`, `ORDER BY`, `SKIP`,
//! `LIMIT` — and every clause kind not listed as a stage (`SEARCH`,
//! `CALL`, subqueries, writes). An aggregating
//! `WITH`/`RETURN` right after the run is the one barrier the pipeline
//! feeds directly: the run's last stage folds into it as rows are emitted
//! (the #110 mechanism), so the breaker holds its own group state and
//! nothing else. An `ORDER BY … LIMIT` or named `DISTINCT` after it takes
//! the rows into its bounded sink. Any other barrier receives the last
//! stage's output as a vector; that vector is charged per row into one
//! retaining container (ADR-0463), exactly as the clause's own output
//! vector was, so memory scales with what the last stage emits, never with
//! what an earlier stage produced — and an un-ordered `SKIP/LIMIT` page
//! keeps only the leading rows its eager page takes, the run stopping once
//! it has them. A `FINISH` after the run (or right after the head) keeps
//! nothing: the rows land in the count-only sink, still produced so their
//! errors raise.
//!
//! Semantics are the held path's. Row order: batches are consecutive
//! slices of the upstream output and every stage emits per input row in
//! input order, so the sequence is unchanged. Relationship uniqueness is
//! per clause (a fresh per-clause used-set either way). The stages read
//! only, so side-effect order is untouched. A deadline or cancellation is
//! observed by the operator ladder's per-row ticks and the per-batch check
//! here. An error surfaces for the same statement but, as ADR-0555 notes,
//! may now surface before an upstream clause has finished.
//!
//! The pipeline stays off a stage the held path serves better or carries
//! behaviour a per-batch run would lose: a `MATCH` an aggregate fold
//! answers in one pass over the whole entering row set, a `MATCH` with a
//! limit cap (its early exit lives in the walker), and a trailing `WITH`
//! or `UNWIND` that would only hand a collector every row (planned in
//! `match_chain_plan.rs`). PROFILE runs the pipeline too: a held path under
//! PROFILE would materialize the clause's whole output, changing the
//! memory shape of the very statement PROFILE reports. Each consumed
//! stage records its own facts instead — the sidecar in
//! `profile_chain.rs` ([`StageStats`]).

use std::cell::{Cell, RefCell};

use relate_core::Result;
use relate_ir::{Clause, MatchMode};

use crate::ctx::ExecCtx;
use crate::metrics::ParkedRecord;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::aggregate::{Aggregation, EmptyKeylessAgg};
use super::classification::ClassSlots;
use super::closed_conjuncts::judge_entering_filter;
use super::feed::drive_source_into_fold;
use super::ladder_facts::{LadderRun, MatchClauseInputs};
use super::match_chain_plan::{
    probe_barrier, stage_run, terminal, BarrierProbe, Terminal, Transform,
};
use super::match_clause::{charge_and_fold, run_match_operator_ladder};
use super::match_consumer::Sink;
use super::pattern_policies::{fold_rows, MatchFold, RowFold};
use super::profile_chain::{CountingFold, StageStats};
use super::project::{project_scoped_batch, RowSource};
use super::pushdown::trim_rows;
use super::scope::Scope;
use super::StageDelta;

/// The most rows a stage buffers before it runs its transform over them
/// (ADR-0555: bounded batches, low hundreds by default).
pub(crate) const CHAIN_BATCH: usize = 256;

/// Where a stage's output goes: the next stage of the run, or the barrier's
/// terminal consumer (`match_chain_plan.rs`).
enum Next<'a> {
    Stage(Box<Stage<'a>>),
    Terminal(Terminal<'a>),
}

impl Next<'_> {
    /// The consumer of what a stage emits: every kind of consumer takes
    /// rows through the one [`RowFold`] contract.
    fn consumer(&self) -> &dyn RowFold {
        match self {
            Next::Stage(stage) => stage.as_ref(),
            Next::Terminal(terminal) => terminal.consumer(),
        }
    }

    /// Whether a preceding `MATCH` stage pushes its rows directly into this
    /// consumer during its walk, rather than returning a batch for a collector.
    fn accepts_pushed_rows(&self) -> bool {
        match self {
            Next::Stage(_) => true,
            Next::Terminal(terminal) => terminal.accepts_pushed_rows(),
        }
    }
}

/// A stage's PROFILE observation: the record the stage reports through —
/// the statement's site with the head clause's index — beside the facts
/// it reports (`profile_chain.rs`), one optional value whose presence is
/// the whole run's "observes itself" bit. The untimed run pays no sidecar
/// (the guarantee `StageStats`' own doc states); an observing run carries
/// one on every stage, by the one construction all stages share.
struct Observed<'a> {
    record: ParkedRecord<'a>,
    stats: StageStats,
}

/// One clause of the run: its transform, its input buffer and its consumer.
struct Stage<'a> {
    ctx: ExecCtx<'a>,
    transform: Transform<'a>,
    buffer: RefCell<Vec<Row>>,
    /// Flush threshold for `buffer`: starts at the downstream page bound
    /// (clamped to `1..=CHAIN_BATCH`) so small `LIMIT`s flush and halt without
    /// buffering 256 rows upfront, and doubles up to [`CHAIN_BATCH`] after any
    /// flush that does not fill the page (e.g. a selective `WITH ... WHERE`).
    /// Unbounded consumers start at [`CHAIN_BATCH`].
    batch_limit: Cell<usize>,
    /// Whether the transform has run at least once.
    ran: Cell<bool>,
    next: Next<'a>,
    /// Rows offered into the stage across its batches — the head stage's
    /// figure is the head clause's offered-row fact (what its walk fed
    /// the run), the count the landing reports. A production fact, not an
    /// instrumentation one: one `Cell` add per batch, the
    /// `MatchFold::offer` and `StreamedStats::note_row` precedent.
    rows_in: Cell<u64>,
    /// The stage's PROFILE observation, present only when the run observes
    /// itself, reported once it drains.
    observed: Option<Observed<'a>>,
}

/// A run of streamed clauses after a `MATCH`: the push consumer of the
/// head clause's walk.
pub(crate) struct MatchChain<'a> {
    head: Stage<'a>,
    /// How many clauses after the head the run covers.
    stages: usize,
}

/// Open the pipeline for the `MATCH` at `clauses[0]` (at absolute index
/// `base_idx` in the query part): the stages that follow it, ending at the
/// first barrier. `record` is the statement's PROFILE site paired with the
/// head clause's index (the consumed stages report at `head clause + 1 +
/// position`), `None` for an untimed run. `None` when no clause after the
/// head streams. The caller has already decided the head streams to no
/// other consumer (no cap or fold) and is not a `SEARCH` (`MATCH` and
/// `OPTIONAL MATCH` both stream). `slots` is the part's per-clause
/// classification slots.
pub(crate) fn open_match_chain<'a>(
    ctx: ExecCtx<'a>,
    clauses: &'a [Clause],
    slots: &'a ClassSlots<'a>,
    base_idx: usize,
    scope: Scope<'_>,
    empty_keyless_agg: EmptyKeylessAgg,
    record: Option<ParkedRecord<'a>>,
) -> Result<Option<MatchChain<'a>>> {
    let (mut transforms, run_scope) = stage_run(ctx.at_clause_offset(1), &clauses[1..], scope)?;
    let stages = transforms.len();
    if stages == 0 {
        return Ok(None);
    }
    let after_idx = base_idx + 1 + stages;
    let rest = &clauses[1 + stages..];
    let terminal = terminal(
        ctx,
        &mut transforms,
        rest,
        slots,
        after_idx,
        run_scope.as_ref(),
        empty_keyless_agg,
    )?;
    // Built back to front: each stage owns the stage after it. The
    // observation is one value cloned into every stage — the record the
    // stage reports through beside its own sidecar — so "this run observes
    // itself" has one owner, the `Option`'s presence, agreed on by
    // construction and never re-derived.
    let mut run = transforms.into_iter().rev();
    let last = run.next().expect("a non-empty run");
    let stage = |transform, next: Next<'a>| {
        let batch_limit = next
            .consumer()
            .page_bound()
            .map_or(CHAIN_BATCH, |bound| bound.clamp(1, CHAIN_BATCH));
        Stage {
            ctx,
            transform,
            buffer: RefCell::new(Vec::new()),
            batch_limit: Cell::new(batch_limit),
            ran: Cell::new(false),
            next,
            rows_in: Cell::new(0),
            observed: record.clone().map(|record| Observed {
                record,
                stats: StageStats::new(),
            }),
        }
    };
    let head = run.fold(stage(last, Next::Terminal(terminal)), |after, transform| {
        stage(transform, Next::Stage(Box::new(after)))
    });
    Ok(Some(MatchChain { head, stages }))
}

impl<'a> Stage<'a> {
    /// Run the transform over the buffered rows and pass what it emits on.
    fn flush(&self, graph: &ExecGraph<'_>) -> Result<()> {
        self.window(graph, || self.run_batch(graph))
    }

    /// Run `work` inside the stage's PROFILE window when the run observes
    /// itself, bare otherwise — the one place the sidecar's presence
    /// decides, so `flush` and `finish` state only what they wrap.
    fn window<T>(&self, graph: &ExecGraph<'_>, work: impl FnOnce() -> Result<T>) -> Result<T> {
        match &self.observed {
            Some(observed) => observed.stats.window(graph, work),
            None => work(),
        }
    }

    /// One transform run: the buffered batch through the transform, its
    /// output offered to the consumer. The PROFILE window — the batch
    /// flush, or the drain inside [`Stage::finish`] — is the caller's, so
    /// the stats' windows nest exactly once per run; the walk-start swap
    /// lives in the window (`profile_chain.rs`), and a `MATCH` transform
    /// captures its own first walk start while its ladder holds the slot.
    fn run_batch(&self, graph: &ExecGraph<'_>) -> Result<()> {
        let mut batch = std::mem::take(&mut *self.buffer.borrow_mut());
        graph.check_cancelled()?;
        let entering = !self.ran.get() && !batch.is_empty();
        self.ran.set(true);
        self.rows_in.set(self.rows_in.get() + batch.len() as u64);
        let stats = self.observed.as_ref().map(|observed| &observed.stats);
        // The stage's consumer, wrapped to count at the emission boundary
        // when the run observes itself: a fold consumer takes rows as they
        // are offered, so the transform's returned vector holds none of
        // them and cannot be the count.
        let next_consumer = self.next.consumer();
        let counting;
        let consumer: &dyn RowFold = if let Some(stats) = stats {
            counting = CountingFold::new(next_consumer, stats);
            &counting
        } else {
            next_consumer
        };
        let rows = match &self.transform {
            Transform::Match {
                optional,
                patterns,
                where_clause,
                projection,
                live_in,
                tail,
                cache,
            } => {
                // ADR-0895: an `OPTIONAL MATCH` stage's filter starts when
                // the first outer row enters it, whether or not its pattern
                // matches anything for that row.
                if let (true, true, Some(where_expr)) = (entering, *optional, where_clause) {
                    judge_entering_filter(self.ctx, where_expr)?;
                }
                if let Some(live) = live_in {
                    trim_rows(graph, &mut batch, live);
                }
                // A stage hands its walk its downstream consumer (the next
                // stage, an aggregation fold, or a bounded sink) as the fold,
                // so the walk pushes row by row and never materializes a
                // batch's expanded output. Only a collector takes the returned
                // rows (sink-projected when attached).
                let fold = self.next.accepts_pushed_rows().then_some(consumer);
                let LadderRun { rows, facts } = run_match_operator_ladder(
                    self.ctx,
                    batch,
                    MatchClauseInputs {
                        optional: *optional,
                        match_mode: MatchMode::DifferentRelationships,
                        patterns,
                        where_clause: *where_clause,
                    },
                    None,
                    projection.as_ref(),
                    tail,
                    fold,
                    None,
                    Some(cache.as_ref()),
                )?;
                if let Some(stats) = stats {
                    stats.note_facts(facts);
                    stats.note_start(super::take_walk_start());
                }
                rows
            }
            Transform::Unwind(source) => {
                drive_source_into_fold(self.ctx, &mut *source.borrow_mut(), batch, consumer)?;
                Vec::new()
            }
            Transform::With { class, scope } => {
                // The frame is published from the transform's own scope —
                // the one authority the run advances — never the class's
                // classification-time snapshot of the same set: the one
                // scoped-batch seam ([`super::project::project_scoped_batch`])
                // states it.
                project_scoped_batch(self.ctx, class, Scope::from(scope.as_ref()), batch, false)?
            }
        };
        fold_rows(consumer, graph, rows)
    }

    /// Run the remaining buffered rows, then close the stages after this
    /// one. A stage that never ran still runs its transform once over no
    /// rows, as the held clause does. One PROFILE window covers the whole
    /// drain — this stage's last batch and every downstream stage's — so
    /// the stage's totals keep covering everything downstream did.
    fn finish(&self, graph: &ExecGraph<'_>) -> Result<()> {
        self.window(graph, || self.drain(graph))
    }

    /// The drain itself: this stage's last batch, then the stages after
    /// it closing in turn.
    fn drain(&self, graph: &ExecGraph<'_>) -> Result<()> {
        if self.page_full() {
            self.buffer.borrow_mut().clear();
        } else if !self.buffer.borrow().is_empty() || !self.ran.get() {
            self.run_batch(graph)?;
        }
        match &self.next {
            Next::Stage(stage) => stage.finish(graph),
            Next::Terminal(_) => Ok(()),
        }
    }

    /// Report this stage's own consumed-clause facts, tail-first: the
    /// stage after it reports first and hands its totals back as exactly
    /// the subtrahend — the downstream stage's totals contain every stage
    /// below it, so summing the tail would count each deeper stage twice —
    /// then this stage's record reports its own facts (its totals minus
    /// that subtrahend, keyed `head clause + 1 + position`, `position`
    /// counting from the head stage). The terminal stage's record carries
    /// the retention its collector or sink holds until the barrier
    /// consumes it — the container's own charged total, the one figure
    /// both terminal forms report; every other stage's in-flight batch is
    /// bounded and reports zero. Returns the stage's window totals for the
    /// stage above (the head's, the arm's own delta to subtract); `None`
    /// on an untimed run, which reports nothing and neither traverses the
    /// stages nor reads the terminal's bytes.
    fn report(&self, position: usize) -> Option<StageDelta> {
        let Some(observed) = &self.observed else {
            return None;
        };
        let (downstream, memory_bytes) = match &self.next {
            Next::Stage(next) => (
                next.report(position + 1)
                    .expect("an observing run carries every stage's sidecar"),
                0,
            ),
            Next::Terminal(terminal) => (StageDelta::default(), terminal.retained_bytes()),
        };
        Some(observed.stats.report(
            &observed.record.site,
            observed.record.clause + 1 + position,
            downstream,
            memory_bytes,
        ))
    }
}

impl RowFold for Stage<'_> {
    fn offer(&self, graph: &ExecGraph<'_>, row: Row) -> Result<()> {
        if self.page_full() {
            return Ok(());
        }
        let full = {
            let mut buffer = self.buffer.borrow_mut();
            buffer.push(row);
            buffer.len() >= self.batch_limit.get()
        };
        if full {
            self.flush(graph)?;
            if !self.page_full() {
                let next = self.batch_limit.get().saturating_mul(2).min(CHAIN_BATCH);
                self.batch_limit.set(next);
            }
        }
        Ok(())
    }

    /// A rung's finished container headed to a stage is retained until it
    /// is offered; the pipeline bounds that figure as the held path did.
    fn offer_container(&self, graph: &ExecGraph<'_>, rows: Vec<Row>) -> Result<()> {
        charge_and_fold(self, graph, rows)
    }

    fn page_bound(&self) -> Option<usize> {
        self.next.consumer().page_bound()
    }
}

impl<'a> MatchChain<'a> {
    /// Run what is still buffered through every stage and hand the run's
    /// [`Landing`] back with its PROFILE evidence beside it: the head
    /// clause's offered-row count (the head stage's input count, complete
    /// only once the drain has flushed its last batch, so it is read here
    /// and never before), the covered-clause count, what the terminal
    /// left, and — only when the run observes itself — the run's window
    /// totals for the arm's delta to subtract. The consumed stages'
    /// PROFILE records are written in the same tail-first report, before
    /// the terminal's rows leave the run — the terminal stage's record
    /// carries the bytes its collector retains.
    fn finish(self, graph: &ExecGraph<'_>) -> Result<(Option<StageDelta>, Landing<'a>)> {
        self.head.finish(graph)?;
        let offered = self.head.rows_in.get();
        // The one tail-first report walk: each consumed stage's own record
        // (its totals minus the immediate downstream stage's), and the
        // head's window totals — which contain every stage below it — back
        // as the arm's own delta to subtract, so the head clause's record
        // states its own clause's work and never the run's. PROFILE's own
        // evidence, produced only when the run observes itself; an untimed
        // run reports nothing and neither traverses the stages nor reads
        // the terminal's bytes. The landing stays production-only.
        let observed = self.head.report(0);
        let mut stage = self.head;
        let kind = loop {
            match stage.next {
                Next::Stage(next) => stage = *next,
                Next::Terminal(Terminal::Fold(fold)) => {
                    break LandingKind::Folded(Box::new((*fold).into_parts().0))
                }
                Next::Terminal(Terminal::Sink(sink)) => break sink.finish().kind,
                Next::Terminal(Terminal::Rows(collector)) => break collector.finish(),
            }
        };
        Ok((
            observed,
            Landing {
                offered,
                consumed: self.stages,
                kind,
            },
        ))
    }
}

impl RowFold for MatchChain<'_> {
    fn offer(&self, graph: &ExecGraph<'_>, row: Row) -> Result<()> {
        self.head.offer(graph, row)
    }

    fn offer_container(&self, graph: &ExecGraph<'_>, rows: Vec<Row>) -> Result<()> {
        self.head.offer_container(graph, rows)
    }

    fn page_bound(&self) -> Option<usize> {
        self.head.page_bound()
    }
}

/// What takes a `MATCH`'s rows as they are emitted instead of the clause
/// collecting them: the aggregation of a following aggregating
/// `WITH`/`RETURN`, or the run of stages after it.
// The chain's PROFILE window totals (one `StageDelta`, now carrying the memo
// counters) put its size past the lint's variant-difference budget; a consumer
// is built once per clause and moves by value, so boxing it buys nothing.
#[allow(clippy::large_enum_variant)]
pub(crate) enum MatchConsumer<'a> {
    Fold(MatchFold<'a>),
    Chain(MatchChain<'a>),
    Sink(Sink<'a>),
}

/// What a consumer leaves for the clause after the clauses it covered:
/// the two facts every landing shares — the rows the head clause's walk
/// offered the consumer (its PROFILE row count, the same fact for a
/// directly fed fold and for a run of stages) and the clauses the run
/// covered — plus what the terminal left.
pub(crate) struct Landing<'a> {
    pub(crate) offered: u64,
    pub(crate) consumed: usize,
    pub(crate) kind: LandingKind<'a>,
}

/// The terminal's own leaving: the rows went into an aggregation, or the
/// last stage's retained output (the terminal stage's PROFILE record
/// reports the retention its collector held until the barrier consumed
/// it).
pub(crate) enum LandingKind<'a> {
    Folded(Box<Aggregation<'a>>),
    Rows { rows: Vec<Row>, source: RowSource },
}

/// The consumer for the uncapped `MATCH` or `OPTIONAL MATCH` at `clauses[0]`,
/// or `None` when its rows are collected. An aggregating clause right after
/// takes them directly; otherwise the stages after it do — under PROFILE
/// too. PROFILE observes the streamed run instead of holding the path —
/// through the head clause's offered-row count and each consumed stage's
/// own facts (`StageStats`) — because a held path under PROFILE would
/// materialize the clause's whole output, changing the memory shape of the
/// very statement PROFILE reports.
pub(crate) fn open_match_consumer<'a>(
    ctx: ExecCtx<'a>,
    clauses: &'a [Clause],
    slots: &'a ClassSlots<'a>,
    base_idx: usize,
    scope: Scope<'_>,
    empty_keyless_agg: EmptyKeylessAgg,
    record: Option<ParkedRecord<'a>>,
) -> Result<Option<MatchConsumer<'a>>> {
    let Some(next) = clauses.get(1) else {
        return Ok(None);
    };
    match probe_barrier(
        ctx,
        next,
        slots.slot(base_idx + 1),
        scope,
        empty_keyless_agg,
        || {
            open_match_chain(
                ctx,
                clauses,
                slots,
                base_idx,
                scope,
                empty_keyless_agg,
                record,
            )
        },
    )? {
        BarrierProbe::Fold(fold) => Ok(Some(MatchConsumer::Fold(fold))),
        BarrierProbe::Sink(sink) => Ok(Some(MatchConsumer::Sink(sink))),
        BarrierProbe::Middle(chain) => Ok(Some(MatchConsumer::Chain(chain))),
        BarrierProbe::Declined(_) => Ok(None),
    }
}

impl<'a> MatchConsumer<'a> {
    /// The push contract the head clause's walk offers its rows to.
    pub(crate) fn as_fold(&self) -> &dyn RowFold {
        match self {
            MatchConsumer::Fold(fold) => fold,
            MatchConsumer::Chain(chain) => chain,
            MatchConsumer::Sink(sink) => sink.as_fold(),
        }
    }

    /// Close the consumer once the head clause has emitted everything:
    /// the landing, and — only when a run of stages observed itself — its
    /// window totals (a directly fed fold's offer-time grouping is the
    /// head clause's own work, the established fold semantics, so a fold
    /// lands no evidence).
    pub(crate) fn finish(self, graph: &ExecGraph<'_>) -> Result<(Option<StageDelta>, Landing<'a>)> {
        match self {
            MatchConsumer::Fold(fold) => {
                let (aggregation, offered) = fold.into_parts();
                Ok((
                    None,
                    Landing {
                        offered,
                        consumed: 0,
                        kind: LandingKind::Folded(Box::new(aggregation)),
                    },
                ))
            }
            MatchConsumer::Chain(chain) => chain.finish(graph),
            MatchConsumer::Sink(sink) => Ok((None, sink.finish())),
        }
    }
}
