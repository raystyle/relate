//! Shared execution-context parameter objects threaded through clause
//! execution and expression evaluation — plus the PROFILE phase clocks (LABS-448) the phase wrappers stamp. The
//! pattern-walk vocabulary both walk engines (eval, exec) share —
//! bindings, hop bounds, stub binders, path-walk carriers — lives one
//! module over, [`crate::pattern_walk`] (LABS-668).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::thread::LocalKey;

use relate_core::{Result, Value};
use relate_planner::{CachedWcojPlan, LogicalPlan, MatchStrategy, PlanPart};
use web_time::Instant;

use crate::metrics::PhaseTimes;
use crate::overlay::ExecGraph;
use crate::redo::RedoOp;
use crate::row::Row;

/// The fallback no-op query progress used when no live tracker is attached.
static NOOP_PROGRESS: relate_engine_api::LiveQueryProgress =
    relate_engine_api::LiveQueryProgress::new();

fn progress_or_noop(
    p: Option<&std::sync::Arc<relate_engine_api::LiveQueryProgress>>,
) -> &relate_engine_api::LiveQueryProgress {
    p.map(std::sync::Arc::as_ref).unwrap_or(&NOOP_PROGRESS)
}

/// Statement-level context threaded through clause execution: the
/// statement's source text (which feeds `SHOW TRANSACTIONS`'
/// `currentQuery` column) and the connection's authenticated principal
/// (ADR-0273: set by a surface that verified an identity — the Bolt server
/// after a validated HELLO — else `None`). The principal is display-only;
/// both readers (`dbms.showCurrentUser`, `SHOW TRANSACTIONS`) render it
/// through `exec::catalog::principal_cell`, each passing the placeholder its command
/// documents for an unauthenticated connection.
#[derive(Clone, Copy)]
pub(crate) struct QueryCtx<'a> {
    pub query_text: &'a str,
    pub principal: Option<&'a str>,
    /// ADR-0210: per-batch durable-commit sink for `CALL { … } IN
    /// TRANSACTIONS`. Set by the facade's auto-commit write path; `None`
    /// everywhere else (tests, nested execution, explicit transactions),
    /// where batching keeps the accumulate-in-scratch semantics.
    pub batch_commit: Option<&'a dyn BatchCommit>,
    pub tx_registry: Option<&'a dyn relate_engine_api::TransactionRegistry>,
    pub query_progress: Option<&'a std::sync::Arc<relate_engine_api::LiveQueryProgress>>,
}

// The PROFILE phase clocks (LABS-448) — the thread-locals behind
// [`PhaseTimes`] and the wrappers every walker stamps through. They live
// here, the crate's lowest shared module, so both walk engines (eval,
// exec) read them downward (LABS-668): the eval walkers' phase spans made
// the old home beside the exec-only counters (`exec/profiling`) an upward
// import for `eval`. The clocks and their stamp body stay private to this
// module: the stamp→run→count pairing is the wrappers' implementation
// detail, never an API a walker could hand-roll beside them.
thread_local! {
    /// Whether a PROFILE statement's clause arm is running (LABS-448) —
    /// the phase stamps read this before touching the clock, so a
    /// non-PROFILEd statement pays the thread-local read and nothing
    /// else. Armed by the clause's metric tick, disarmed by its drop.
    static PHASE_PROFILING: Cell<bool> = const { Cell::new(false) };
    /// The inclusive seek-phase sum (LABS-448): the elapsed time
    /// resolving and checking node candidates — the store work behind the
    /// `Nodes` kind. Inclusive like the table's `Total` column: a walk
    /// that triggers nested seeks counts both.
    static SEEK_NS: Cell<u128> = const { Cell::new(0) };
    /// The inclusive walk-phase sum (LABS-448): the elapsed time following
    /// relationships — the store work behind the `Rels`/`Degree` kinds.
    static WALK_NS: Cell<u128> = const { Cell::new(0) };
}

/// Arm the phase stamps for a PROFILE clause arm (LABS-448) — the metric
/// tick's first act, undone by its drop, so the stamps never run outside a
/// profiled statement.
pub(crate) fn arm_phase_profiling() {
    PHASE_PROFILING.with(|c| c.set(true));
}

/// Disarm the phase stamps (LABS-448) — the metric tick's last act.
pub(crate) fn disarm_phase_profiling() {
    PHASE_PROFILING.with(|c| c.set(false));
}

/// Whether phase profiling is currently armed on this thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_phase_profiling_armed() -> bool {
    PHASE_PROFILING.with(Cell::get)
}

/// Set the phase profiling arm flag on this thread, returning its prior value.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn replace_phase_profiling(armed: bool) -> bool {
    PHASE_PROFILING.with(|c| c.replace(armed))
}

/// Fold a worker thread's phase-time delta into this thread's sums.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_phase_times(delta: PhaseTimes) {
    if delta.seek_ns > 0 {
        SEEK_NS.with(|c| c.set(c.get() + delta.seek_ns));
    }
    if delta.walk_ns > 0 {
        WALK_NS.with(|c| c.set(c.get() + delta.walk_ns));
    }
}

/// The one phase-span body both wrappers delegate to (LABS-448; one
/// spelling since LABS-668's stellar round): take the stamp, run the
/// work, count its elapsed time into `sum`. The stamp is this helper's
/// local — taken only while a PROFILE statement's arm runs, so a
/// non-PROFILEd statement pays the one thread-local read and nothing
/// else, and a `None` stamp counts nothing. A run that errors counts
/// nothing either: the arm's `time_ns` covers what the phases do not.
fn phase_span<T>(sum: &'static LocalKey<Cell<u128>>, run: impl FnOnce() -> Result<T>) -> Result<T> {
    let stamp = PHASE_PROFILING.with(Cell::get).then(Instant::now);
    let out = run()?;
    if let Some(start) = stamp {
        sum.with(|c| c.set(c.get() + start.elapsed().as_nanos()));
    }
    Ok(out)
}

/// One seek-phase span around a pattern node's candidate resolution
/// (LABS-448). Since the PR-604 stellar round the stamp is the counted
/// funnel's, not a per-walker obligation: `node_candidates`
/// (`crate::pattern_walk`, the shared walk tier) resolves through this —
/// the one caller — so the seek stamp lives beside the read count it
/// pairs with and every path that bumps the `Nodes` counter (both walk
/// engines' candidate reads) carries seek time, never a re-stamped copy
/// per walker. `None` stamps (non-PROFILEd statements) resolve unchanged.
pub(crate) fn phase_seek<T>(resolve: impl FnOnce() -> Result<T>) -> Result<T> {
    phase_span(&SEEK_NS, resolve)
}

/// One walk-phase span around a relationship traversal (LABS-448): the
/// symmetric spelling of [`phase_seek`] over the walk clock — both
/// delegate to the one span body, so the walker sites never hand-roll
/// the stamp→run→count pairing, and the walk-phase contract (inclusive of
/// nested phases) is stated once, here. `None` stamps resolve unchanged
/// on non-PROFILEd statements.
pub(crate) fn phase_walk<T>(walk: impl FnOnce() -> Result<T>) -> Result<T> {
    phase_span(&WALK_NS, walk)
}

/// The phase-time sums right now (LABS-448), snapshotted at the clause
/// tick the way the store-read mix (`exec::profiling::store_reads`) is:
/// the delta across the arm is the clause's phase times, two thread-local
/// reads per clause.
pub(crate) fn phase_times() -> PhaseTimes {
    PhaseTimes {
        seek_ns: SEEK_NS.with(Cell::get),
        walk_ns: WALK_NS.with(Cell::get),
    }
}

// The node-store reads (LABS-375): one per candidate a node match
// examined (the all-nodes scan, the label scan, the index seek) — the
// scan work the hop/neighbor counters never see, because they count
// relationship traversal only. It lives beside the phase clocks because
// its one counting point is the node-candidate funnel
// (`crate::pattern_walk::node_candidates`), which both walk engines read:
// a counter with an engine's name on it would be an upward import from
// the walk tier that bumps it.
thread_local! {
    static NODE_READS: Cell<u64> = const { Cell::new(0) };
}

/// Count `count` node-store reads (LABS-375) — batched because the one
/// funnel yields the whole candidate list at once, and every node-match
/// path reads it.
pub(crate) fn count_node_reads(count: u64) {
    NODE_READS.with(|c| c.set(c.get() + count));
}

/// The node-read total right now — read by the store-read mix
/// ([`crate::exec::profiling::store_reads`]) at clause boundaries, so a
/// per-clause delta costs one thread-local read, never a per-row one.
pub(crate) fn node_reads() -> u64 {
    NODE_READS.with(Cell::get)
}

/// Take the node-read total, leaving zero — the test-side snapshot the
/// store-read pins assert against.
#[cfg(test)]
pub(crate) fn take_node_reads() -> u64 {
    NODE_READS.with(|c| c.replace(0))
}

/// Per-batch commit sink for `CALL { … } IN TRANSACTIONS` (ADR-0210).
/// Called by the executor after each successful batch with the batch's
/// drained redo ops and the snapshot timestamp they were built against;
/// the implementation commits them durably (WAL + apply) before the next
/// batch starts, so live scratch state stays bounded by one batch.
/// Returns the commit timestamp the batch was applied at — the caller
/// rebases its scratch onto it, so only the sink (which owns the commit)
/// ever reads the base graph's clock.
pub trait BatchCommit {
    fn commit_batch(&self, ops: Vec<RedoOp>, snapshot_ts: u64) -> Result<u64>;
}

impl<'a> QueryCtx<'a> {
    pub(crate) fn new(query_text: &'a str) -> Self {
        Self {
            query_text,
            principal: None,
            batch_commit: None,
            tx_registry: None,
            query_progress: None,
        }
    }

    /// ADR-0273: attach the connection's authenticated principal.
    pub(crate) fn with_principal(mut self, principal: Option<&'a str>) -> Self {
        self.principal = principal;
        self
    }

    /// ADR-0210: attach the per-batch commit sink.
    pub(crate) fn with_batch_commit(mut self, sink: Option<&'a dyn BatchCommit>) -> Self {
        self.batch_commit = sink;
        self
    }

    pub(crate) fn with_tx_registry(
        mut self,
        registry: Option<&'a dyn relate_engine_api::TransactionRegistry>,
    ) -> Self {
        self.tx_registry = registry;
        self
    }

    pub(crate) fn with_query_progress(
        mut self,
        progress: Option<&'a std::sync::Arc<relate_engine_api::LiveQueryProgress>>,
    ) -> Self {
        self.query_progress = progress;
        self
    }

    pub(crate) fn progress(&self) -> &relate_engine_api::LiveQueryProgress {
        progress_or_noop(self.query_progress)
    }

    /// Build a thread-shareable worker context by exhaustively destructuring `self`,
    /// dropping the `!Sync` `batch_commit` sink.
    pub(crate) fn for_worker(&self) -> WorkerQueryCtx<'a> {
        let QueryCtx {
            query_text,
            principal,
            batch_commit: _,
            tx_registry,
            query_progress,
        } = *self;
        WorkerQueryCtx {
            query_text,
            principal,
            tx_registry,
            query_progress,
        }
    }
}

/// The `Sync` subset of [`QueryCtx`] safe to hand across worker threads
/// in parallel union arms (ADR-0737).
///
/// Dropped fields:
/// - `batch_commit`: the `&dyn BatchCommit` trait object is `!Sync` and
///   carries write-scratch transaction commit state; parallel arms run only
///   read-only stages (`arms_run_parallel`), so no batch commit can occur.
#[derive(Clone, Copy)]
pub(crate) struct WorkerQueryCtx<'a> {
    pub query_text: &'a str,
    pub principal: Option<&'a str>,
    pub tx_registry: Option<&'a dyn relate_engine_api::TransactionRegistry>,
    pub query_progress: Option<&'a std::sync::Arc<relate_engine_api::LiveQueryProgress>>,
}

impl<'a> WorkerQueryCtx<'a> {
    pub(crate) fn into_query_ctx(self) -> QueryCtx<'a> {
        QueryCtx {
            query_text: self.query_text,
            principal: self.principal,
            batch_commit: None,
            tx_registry: self.tx_registry,
            query_progress: self.query_progress,
        }
    }
}

/// Per-part view of the planner's `PlanPart` strategies for one stage part (ADR-0737).
#[derive(Clone, Copy)]
pub(crate) struct PartStrategies<'p> {
    part: &'p PlanPart,
    offset: usize,
}

impl<'p> PartStrategies<'p> {
    pub(crate) fn for_part(plan: &'p LogicalPlan, part_idx: usize) -> Self {
        Self {
            part: &plan.parts[part_idx],
            offset: 0,
        }
    }

    pub(crate) fn get(self, clause_idx: usize) -> Option<&'p MatchStrategy> {
        self.part.match_strategy(self.offset + clause_idx)
    }

    pub(crate) fn wcoj_plan(self, clause_idx: usize) -> Option<&'p CachedWcojPlan> {
        self.get(clause_idx).and_then(MatchStrategy::wcoj_plan)
    }

    pub(crate) fn at_clause_offset(self, offset: usize) -> Self {
        let next = self.offset + offset;
        assert!(
            next <= self.part.clauses.len(),
            "clause offset {next} exceeds part length {}",
            self.part.clauses.len()
        );
        Self {
            part: self.part,
            offset: next,
        }
    }
}

/// Graph view + query parameters shared by clause execution and evaluation.
/// `principal` is the connection's authenticated principal (ADR-0273), read
/// by the `dbms.showCurrentUser` procedure arm; `None` when the surface set
/// none. `strategies` carries the planner's per-clause `MatchStrategy` view
/// (ADR-0737) rebased to the active clause slice.
#[derive(Clone, Copy)]
pub(crate) struct ExecCtx<'a> {
    pub graph: &'a ExecGraph<'a>,
    pub params: &'a BTreeMap<String, Value>,
    pub principal: Option<&'a str>,
    /// The VALUE scope-constant row the clause runs under — the empty
    /// row ([`empty_row`]) when it runs under none. No reader
    /// distinguishes absence from an empty row ([`scope_seed`] hands
    /// the row straight to the evaluators, [`value_scope`] answers
    /// every admission question the same), so the field carries the
    /// row, never a nullable mode.
    pub scope_consts: &'a Row,
    pub query_progress: Option<&'a std::sync::Arc<relate_engine_api::LiveQueryProgress>>,
    strategies: Option<PartStrategies<'a>>,
}

/// The one shared empty row — the absent spelling of every row-typed
/// optional fact: an empty row answers every read the same way absence
/// does, so a field that would otherwise be an `Option<&Row>` no reader
/// distinguishes points here instead.
pub(crate) fn empty_row() -> &'static Row {
    static EMPTY: std::sync::OnceLock<Row> = std::sync::OnceLock::new();
    EMPTY.get_or_init(Row::new)
}

/// The one empty parameter map: contexts that evaluate nothing (a
/// parameterless build, a context-free guard) share it.
pub(crate) static EMPTY_PARAMS: BTreeMap<String, Value> = BTreeMap::new();

impl<'a> ExecCtx<'a> {
    pub(crate) fn new(graph: &'a ExecGraph<'a>, params: &'a BTreeMap<String, Value>) -> Self {
        Self {
            graph,
            params,
            principal: None,
            scope_consts: empty_row(),
            strategies: None,
            query_progress: None,
        }
    }

    /// No parameters, no principal, no strategies: the context for a
    /// build that evaluates nothing (the fulltext corpus build's pool
    /// driver, ADR-0832).
    pub(crate) fn of_graph(graph: &'a ExecGraph<'a>) -> Self {
        Self::new(graph, &EMPTY_PARAMS)
    }

    /// ADR-0273: attach the connection's authenticated principal.
    pub(crate) fn with_principal(mut self, principal: Option<&'a str>) -> Self {
        self.principal = principal;
        self
    }

    pub(crate) fn with_scope_consts(mut self, scope_consts: &'a Row) -> Self {
        self.scope_consts = scope_consts;
        self
    }

    pub(crate) fn with_query_progress(
        mut self,
        progress: Option<&'a std::sync::Arc<relate_engine_api::LiveQueryProgress>>,
    ) -> Self {
        self.query_progress = progress;
        self
    }

    pub(crate) fn progress(&self) -> &relate_engine_api::LiveQueryProgress {
        progress_or_noop(self.query_progress)
    }

    /// The context a VALUE-scoped entry runs under: the scope-constant
    /// row a [`ValueScope`](crate::eval::ValueScope) carries, the empty
    /// row for none — the one derivation the count folds' entry and the
    /// shortest-route fold rung take, so the context every step runs
    /// under and the scope the contract compiles with are one value.
    pub(crate) fn with_value_scope(mut self, scope: crate::eval::ValueScope<'a>) -> Self {
        self.scope_consts = scope.consts().unwrap_or(empty_row());
        self
    }

    /// The statement-level fields a parallel worker inherits from this
    /// context, as one `Send` value: the coordinator's graph view is the
    /// one field a worker cannot carry (it is `!Sync` and each worker
    /// materializes its own from the shared read view), and the
    /// exhaustive destructure below names every other field — a field a
    /// later change adds fails to compile here until it rides, never
    /// silently defaulting in a worker.
    // The parallel workers exist on native only; wasm32 runs serially.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn for_worker(self) -> WorkerCtx<'a> {
        let ExecCtx {
            graph: _,
            params,
            principal,
            scope_consts,
            strategies,
            query_progress,
        } = self;
        WorkerCtx {
            params,
            principal,
            scope_consts,
            strategies,
            query_progress,
        }
    }

    /// The scope-constants row as the evaluation seed: the VALUE
    /// bindings when the clause runs under them, an empty row otherwise
    /// — the one derivation every seed-reading site (the candidate
    /// funnels, the bytecode and comparison prepares) takes, never a
    /// fabricated local.
    pub(crate) fn scope_seed(&self) -> &'a Row {
        self.scope_consts
    }

    /// The clause's VALUE scope as the predicate compilers read it —
    /// the one [`ValueScope`](crate::eval::ValueScope) derivation: the
    /// scope-constant row itself (an empty row is the scope every
    /// question answers the same as none), built the one way so the
    /// scan-filter chain (`exec/batch.rs`), the kernel compiler
    /// (`exec/kernels/mod.rs`), the join (`exec/join/intersect.rs`) and
    /// the fold ladder (`exec/match_folds.rs`) all read it off the
    /// context here, never the scope-consts field by hand.
    pub(crate) fn value_scope(&self) -> crate::eval::ValueScope<'a> {
        crate::eval::ValueScope::of_consts(self.scope_consts)
    }

    /// ADR-0737: attach the planner's per-part `MatchStrategy` view.
    pub(crate) fn with_strategies(mut self, strategies: Option<PartStrategies<'a>>) -> Self {
        self.strategies = strategies;
        self
    }

    /// Rebase the strategy view to a sub-slice starting at `offset` clauses
    /// past the current base.
    pub(crate) fn at_clause_offset(mut self, offset: usize) -> Self {
        self.strategies = self.strategies.map(|s| s.at_clause_offset(offset));
        self
    }

    /// Planner-selected `MatchStrategy` for `clause_idx` relative to this
    /// context's clause base, if planned.
    pub(crate) fn strategy(self, clause_idx: usize) -> Option<&'a MatchStrategy> {
        self.strategies.and_then(|s| s.get(clause_idx))
    }

    /// Planner-cached WCOJ plan for `clause_idx` relative to this context's
    /// clause base, if WCOJ was selected.
    pub(crate) fn wcoj_plan(self, clause_idx: usize) -> Option<&'a CachedWcojPlan> {
        self.strategies.and_then(|s| s.wcoj_plan(clause_idx))
    }
}

/// A parallel worker's starting context: the statement-level fields it
/// inherits from the coordinator's [`ExecCtx`] — the parameters, the
/// authenticated principal, the VALUE scope constants and the planner's
/// per-part strategy view — with the worker's own materialized graph
/// view re-attached by [`Self::over_graph`]. It exists because the
/// coordinator's context itself cannot cross the thread boundary (its
/// graph view is `!Sync`); the field set is exactly the coordinator's
/// minus that view, kept whole by [`ExecCtx::for_worker`]'s exhaustive
/// destructure.
#[derive(Clone, Copy)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct WorkerCtx<'a> {
    params: &'a BTreeMap<String, Value>,
    principal: Option<&'a str>,
    scope_consts: &'a Row,
    strategies: Option<PartStrategies<'a>>,
    query_progress: Option<&'a std::sync::Arc<relate_engine_api::LiveQueryProgress>>,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
impl<'a> WorkerCtx<'a> {
    /// The worker's context: the inherited fields over the worker's own
    /// graph view — the one rebase constructor, riding the same builder
    /// path every other context construction takes (never a second
    /// positional literal spelling the four fields again), so a worker
    /// can never run on a hand-copied subset of what the coordinator
    /// carried.
    pub(crate) fn over_graph(self, graph: &'a ExecGraph<'a>) -> ExecCtx<'a> {
        ExecCtx::new(graph, self.params)
            .with_principal(self.principal)
            .with_scope_consts(self.scope_consts)
            .with_strategies(self.strategies)
            .with_query_progress(self.query_progress)
    }
}

/// Expression-evaluation context: graph view, current row, and parameters.
#[derive(Clone, Copy)]
pub(crate) struct EvalCtx<'a> {
    pub graph: &'a ExecGraph<'a>,
    pub row: &'a Row,
    pub params: &'a BTreeMap<String, Value>,
}
