//! The frontier core (ADR-0478 Decision 1): the level-synchronous BFS
//! over deduplicated (node, automaton-state) pairs that a compiled
//! [`FrontierNfa`] drives — the production form of the research
//! prototype's `reach` (`graph/qpp.rs`, ADR-0476), running over the
//! executor's `ExecGraph` overlay view instead of the base `Graph` the
//! prototype reads.
//!
//! Semantics (the prototype's, per the design note §1):
//!
//! - **One expansion per (node, state) pair ever** — an ever-visited
//!   `u64` bitmask per node slot (the 64-state ceiling is the compiler's
//!   decline), so work is O(incidences × transitions) per level, never
//!   per path: the memory and time collapse ADR-0478 exists for.
//! - **Accept on arrival, before the dedup filter** (Decision 1): an
//!   accepting transition reaching `v` at a hop count in `[min, max]`
//!   marks the endpoint even when `v` was first visited at an earlier
//!   level — the measured seed-re-reached-at-hop-2 class. Dedup gates
//!   *expansion* only.
//! - **Unbounded runs terminate by pair-saturation fixpoint** (`max` =
//!   `None`): the level loop ends when a level adds no pair, not at a
//!   depth cap.
//! - **Epsilon edges** (the optional-copy skips of unrolled bounded
//!   quantifiers, which the prototype's two families never produce) are
//!   expanded at the pair's own level: they consume neither a hop nor a
//!   relationship, and the acceptance table's epsilon closure is already
//!   hoisted onto the transitions' `accepts` flags by the compiler.
//! - **The zero-length endpoint**: `min_hops == 0` with an accepting
//!   start state marks the seed itself (hop 0, no predecessor).
//!
//! Fidelity: every hop runs through [`ExecGraph::try_for_each_neighbor_resolved`]
//! and [`ExecGraph::hop`] — the one overlay-visible neighbor iteration
//! (write scratch, pinned snapshot `ts`, rel liveness) and the one
//! endpoint resolution, the same checks the chain kernel and the
//! per-row walker's `hop` apply. Direction rides per transition
//! (`Outgoing`/`Incoming`/`Both`): a `Both` transition visits each
//!   incident rel exactly once per endpoint (both adjacency sides,
//!   rel-deduplicated — a self-loop once, not twice). The cancellation
//!   window is sampled once per level (ADR-0111's statement-wide counter,
//!   so recursion depth cannot reset it), and the edge-visit work budget
//!   (Decision 6, the ADR-0395 fixed-constant family) is checked per
//!   level: a frontier that would blow up fails with the authored
//!   `ErrorKind::WalkBudgetExceeded` error in milliseconds instead of
//!   running to fixpoint.
//!
//! **The allocation bound (Decision 6's allocation half, sparse)**: the
//! tables — the run's per-touched-node records and first-arrival pair
//! ledger plus the re-arrival rule's memo and chain-proof visit set —
//! are sized by the (node, state) pairs the run touches, never by the
//! store's node-id span ([`FrontierTables`](super::frontier_tables) in
//! the table module, [`RuleBuffers`](super::rearival) in the rule's).
//! One set per engaged clause, recycled across its seeds, reset per
//! seed in O(1) (generation-stamped maps,
//! [`NodeMap`](super::node_map)). The exact bytes the set holds are
//! checked against
//! [`FRONTIER_TABLE_BUDGET`](super::frontier_tables) at every level
//! boundary, beside the work budget; a run that crosses it declines at
//! run time (`FrontierRunDecline::TableBudget`, the DFS fall-through, which
//! has its own caps). The two bounds compose: the work budget bounds
//! each run's edge visits, this ceiling the tables those visits grow —
//! a run that passes both is bounded in both, and neither is measured
//! in the other's units.
//!
//! What this core deliberately does not do (the feature's later gbuild
//! nodes): matcher and cost-gate engagement, the rider wiring and its
//! one nested-evaluation tick per evaluation. Witness reconstruction
//! and capped emission are the sibling module
//! [`super::frontier_emit`] — the reader of these tables. The
//! re-arrival
//! rule (ADR-0478 §3) is wired in through its own
//! rule's module ([`super::rearival`]) as a seam — the runner asks "is this
//! accepting arrival trail-admissible?" (the default pool) and "is
//! this below-min candidate an in-bounds endpoint?" (either pool) and
//! the rule answers, the runner's structure intact and the
//! witness-emit node building on the same tables.
//! The tables (in [`super::frontier_tables`]) are shaped for those
//! consumers: the parent table
//! records predecessor node, predecessor state, and the traversed rel
//! (or the epsilon skip) per
//! first arrival; the endpoint list carries each accepted endpoint's
//! own accepting arrival (state, hop count, predecessor pair, traversed
//! rel), which is
//! information the parent table alone cannot recover — its slot may
//! hold an *earlier* first arrival of the same pair. The capped
//! consumer's early exit is the `halt` probe of [`run_with_halt`]:
//! asked at every level boundary, never inside an expansion.

use relate_core::{Error, NodeId, RelId, Result};

use crate::ctx::ExecCtx;
use crate::frontier_decline::FrontierRunDecline;
use crate::metrics::FrontierCounters;
use crate::overlay::ExecGraph;

use super::frontier_tables::{
    arms, within_table_budget, Arm, Arrival, Endpoint, FrontierTables, Parent, Parents, Step,
    TableCeiling,
};
use super::guard::RunGuards;
use super::guard_memo::StateMemos;
use super::nfa::{Admission, FrontierNfa};
use super::rearival::{RearivalRule, RuleBuffers, Verdict};

/// The frontier run's edge-visit work budget (ADR-0478 Decision 6, the
/// ADR-0395 fixed-constant family): a fixed constant, no ambient knob —
/// the remedy for legitimate work that needs more is a new ADR. Sized
/// against the prototype's measurements: the worst SF0.1 class measured
/// 247,026 edge visits (`(knows|likes)+`, degree-sum bound), SF1
/// projects to ~2.5M at the same bound, so 10M leaves ~4x headroom over
/// the largest legitimate single-seed run while a pathological shape
/// (huge diameter × states) still fails in well under a second.
pub(crate) const FRONTIER_WALK_BUDGET: u64 = crate::pattern_walk::WALK_BUDGET;

/// The budget a frontier run is held to: [`WalkBudget::standard`] is the
/// only production constructor — there is no ambient knob to turn — and
/// the sole alternative, [`WalkBudget::for_tests`], is the test seam
/// that lets a budget-exceeded test fail a small graph fast instead of
/// building a shape that crosses [`FRONTIER_WALK_BUDGET`].
pub(crate) struct WalkBudget(u64);

impl WalkBudget {
    /// The production budget: [`FRONTIER_WALK_BUDGET`] edge visits per
    /// run.
    pub(crate) fn standard() -> Self {
        Self(FRONTIER_WALK_BUDGET)
    }

    /// The test seam: an explicit edge-visit ceiling.
    #[cfg(test)]
    pub(crate) fn for_tests(edge_visits: u64) -> Self {
        Self(edge_visits)
    }
}

/// The authored budget error (Decision 6): the `Kind:` prefix names the
/// `ErrorKind::WalkBudgetExceeded` row the error channel classifies, in
/// the ADR-0395 `NestedEvaluationBudgetExceeded` message's shape.
pub(super) fn walk_budget_exceeded() -> Error {
    Error::execution(format!(
        "WalkBudgetExceeded: frontier walk exceeds {FRONTIER_WALK_BUDGET} edge \
         visits per run; a frontier that would blow up fails here instead of \
         running to fixpoint (work budget)."
    ))
}

/// One frontier run's tables and counters — the core's whole output and
/// the witness-emit / rider-integration nodes' input. The run carries
/// its tables (the clause's recycled set, handed back through
/// [`Self::reclaim`] when the consumers are done — the
/// allocation bound's recycling half) and its resolved [`Arm`] table so
/// the emission's deferred asks reuse the same name-resolved expansion
/// instead of rebuilding it per capped run (the chosen remedy for the
/// arms+rule rebuild: one resolution per run; the rule itself is the
/// emission's own, its memo recycled per capped run).
#[derive(Debug)]
pub(crate) struct FrontierRun {
    /// The run's tables — first-arrival parents (the [`Self::parents`]
    /// view), the pair ledger, the per-node marks — the clause's
    /// recycled set carried for the hand-back ([`Self::reclaim`]).
    tables: FrontierTables,
    /// The accepted endpoints, in arrival order, one per node.
    pub(crate) endpoints: Vec<Endpoint>,
    /// First arrivals per BFS level; level 0 is the seed's pair set (the
    /// start state plus its epsilon closure).
    pub(crate) per_level: Vec<usize>,
    /// Incident-edge visits — the work counter the budget caps. Each
    /// live rel of a transition's types is visited exactly once per
    /// endpoint node per direction the transition asks for (a `Both`
    /// transition: once per endpoint, both adjacency sides,
    /// rel-deduplicated).
    pub(crate) edge_visits: u64,
    /// The run's resolved expansion table — the same one the BFS loop
    /// and the run's re-arrival rule walked, handed to the emission.
    pub(crate) arms: Vec<Vec<Arm>>,
    /// The run's re-arrival rule facts — the memo's hits and misses and
    /// the admission asks by verdict, a [`FrontierCounters`] carrying
    /// only the rule's own fields (the runner's instance tally, read
    /// once when the run was packaged; the emission's deferred-ask rule
    /// is its own instance, and its tally merges into this field when
    /// its pass finishes — `add_assign` over zeroed walk fields).
    pub(crate) rule: FrontierCounters,
}

impl FrontierRun {
    /// The first-arrival parent table view — the reconstruction's read
    /// over the run's carried tables.
    pub(crate) fn parents(&self) -> Parents<'_> {
        self.tables.parents()
    }

    /// The run's PROFILE facts — the [`FrontierCounters`] the record
    /// pass counts, the one derivation (levels = the per-level vector's
    /// length, endpoints = the endpoint list's, cells = the pairs the
    /// levels created, the rule's facts carried whole), never re-split
    /// at a use site.
    pub(crate) fn facts(&self) -> FrontierCounters {
        FrontierCounters {
            edge_visits: self.edge_visits,
            levels: self.per_level.len() as u64,
            endpoints: self.endpoints.len() as u64,
            cells: self.per_level.iter().sum::<usize>() as u64,
            ..self.rule
        }
    }

    /// Take the finished run's tables back — the recycling hand-off
    /// (the allocation bound's recycling half): the run's consumers are
    /// done, and the stale entries are the next
    /// [`FrontierTables::begin_seed`]'s to clear, through the ledger
    /// the run carried. The consuming side lives here, beside the run
    /// type it owns — the table module never reaches up for the run.
    pub(super) fn reclaim(self) -> FrontierTables {
        self.tables
    }
}

/// One frontier run's outcome (ADR-0516): the re-arrival budget's
/// exhaustion fact is typed into the run's result, never a flag a
/// consumer could patch onto a run — and never a run an unproven
/// answer could be emitted from.
///
/// [`RunOutcome::Served`] carries the run whole: its tables for the
/// caller's recycle, its endpoints and arms for the consumers. A
/// declined run carries no run at all — only the counters (the record
/// pass keeps counting the walk) and the typed reason; the run's tables
/// drop with it, the clause's pool aborting exactly as an errored run's
/// does, and no consumer arm can reach an endpoint set the rule could
/// not prove.
#[derive(Debug)]
// The run rides unboxed, exactly as the emission's own paired answer
// (`CappedRun`) rides it: the declined arm's counters trip the lint's
// threshold, not a real size problem — every consumer matches the two
// arms once per run.
#[allow(clippy::large_enum_variant)]
pub(crate) enum RunOutcome {
    /// Every endpoint the run answered is proven (the chain proof or a
    /// search that ran to its verdict): the consumers' input.
    Served(FrontierRun),
    /// A search of the run's re-arrival rule cut on its shared work
    /// budget — the endpoint set is unproven — or the run's tables
    /// crossed the allocation ceiling. The rider wiring declines the
    /// clause to the next rung unchanged — the DFS answers these shapes
    /// exactly, and no partial answer ever escapes.
    Declined {
        /// The declined run's counters — the record pass's input.
        facts: FrontierCounters,
        /// The decline's typed reason: one of the two run-time
        /// declines — ADR-0516's `FrontierRunDecline::RearrivalBudget`,
        /// or the allocation ceiling's `FrontierRunDecline::TableBudget`
        /// (ADR-0521). Both are run-time: the rung ran, so its counters
        /// ride beside the reason.
        reason: FrontierRunDecline,
    },
}

impl RunOutcome {
    /// The outcome's PROFILE facts, either arm — the record pass's one
    /// input (a declined run still walked; its counters still count).
    pub(crate) fn facts(&self) -> FrontierCounters {
        match self {
            RunOutcome::Served(run) => run.facts(),
            RunOutcome::Declined { facts, .. } => *facts,
        }
    }

    /// The direct-run suites' served-run reader: a run pinned inside
    /// the budget (every suite that compares endpoint sets), where a
    /// declined outcome is a failure to name, not an endpoint set to
    /// compare — the decline path's own pin lives in the rider suite
    /// (`frontier_rider_tests`), never here.
    #[cfg(test)]
    pub(crate) fn unwrap_served(self) -> FrontierRun {
        match self {
            RunOutcome::Served(run) => run,
            RunOutcome::Declined { facts, reason } => {
                panic!("the run declined on {reason:?}: {facts:?}")
            }
        }
    }
}

/// Run `nfa` from `seed` over the overlay view to fixpoint or `max`:
/// the every-arrival shape — the DistinctEndpoints and Exists
/// consumers' runner, over the admission the caller's contract
/// resolved ([`super::frontier_match::FrontierContract::admission`]).
/// See [`run_with_halt`] for the BFS's own contract and [`RunOutcome`]
/// for the run's answer shape.
pub(crate) fn run(
    ctx: ExecCtx<'_>,
    seed: NodeId,
    nfa: &FrontierNfa,
    budget: WalkBudget,
    admission: Admission,
    tables: &mut FrontierTables,
    bufs: &mut RuleBuffers,
) -> Result<RunOutcome> {
    run_with_halt(ctx, seed, nfa, budget, admission, tables, bufs, |_, _| {
        Ok(false)
    })
}

/// Run `nfa` from `seed` over the overlay view: the level-synchronous
/// BFS of ADR-0478 Decision 1. The seed is the caller's admitted, live
/// node (the engagement proofs' scan segment), and the caller owns the
/// answer-shape gate — this core answers pair-level facts only.
/// `admission` is the run's admission contract, resolved once by the
/// contract the caller holds
/// ([`super::frontier_match::FrontierContract::admission`]): which
/// in-bounds accepting arrivals the run admits outright and which the
/// re-arrival rule proves, plus — through [`Admission::pool`] — the
/// pool whose search policy the rule and the below-min candidates
/// answer in ([`super::nfa::Pool::Walk`] — the frontier's native
/// walks, its below-min candidates answered by the rule's
/// walk-length check — or [`super::nfa::Pool::Default`] — the
/// default pool's trails, the re-arrival rule's jurisdiction,
/// ADR-0478 §3).
///
/// [`Admission::PairWitness`] is the Exists consumer's verdict contract
/// (REL8-2951): an in-bounds accepting arrival is a witness outright,
/// never a per-arrival trail proof — existence is pair-level, so the
/// re-arrival rule's admission asks (and the shared work budget they
/// can exhaust, ADR-0516) do not govern the run. The caller may pass
/// it only over an NFA whose arrivals are pair-exact witnesses — the
/// empty window (`min_hops == 0`), or `min_hops == 1` with no
/// per-state guards and, for the self-target pair, no undirected hop
/// (a directed closed walk contains a simple cycle, an open walk a
/// simple path, but a closed walk over an undirected hop can be the
/// rel-reusing out-and-back that contains no trail); a
/// bounded-below quantifier (`min_hops >= 2`) admits pair arrivals
/// whose every realizing trail falls below the floor, so those runs
/// keep the rule and the row consumers' discipline
/// ([`Admission::Rule`]).
///
/// `tables` and `bufs` are the clause's recycled table set (the
/// allocation bound above): this run takes the tables whole and returns
/// them inside a served outcome's run — the caller recycles them into
/// the next seed through [`FrontierRun::reclaim`] once this run's
/// consumers are done. A declined outcome (the run's re-arrival rule
/// cut a search on its shared work budget, ADR-0516, or the run's
/// tables crossed [`FRONTIER_TABLE_BUDGET`](super::frontier_tables) at a
/// level boundary) drops the tables with the run, exactly an errored run
/// does. The tables must be shaped for this run's automaton (the
/// rider's engagement did; a mismatch is a wiring bug, asserted).
///
/// `halt` is the capped consumer's early-exit seam (ADR-0478
/// Consequences: the BFS stops once `cap` witnesses are reconstructed
/// and accepted): asked once after the level-0 setup and once after
/// every level completes, with the tables as they stand — a `true`
/// verdict stops the BFS at that level boundary. The candidate
/// pass below is then skipped whole: a capped run that halted has its
/// answer, and the below-min candidates are dropped exactly as the
/// DFS's own cap rider drops every path it never enumerated (the
/// MatchCap semantics, ADR-0475). `None` runs to fixpoint or `max` —
/// the DistinctEndpoints and Exists consumers' shape, every arrival
/// answered.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_with_halt<HALT: FnMut(&Parents<'_>, &[Endpoint]) -> Result<bool>>(
    ctx: ExecCtx<'_>,
    seed: NodeId,
    nfa: &FrontierNfa,
    budget: WalkBudget,
    admission: Admission,
    tables: &mut FrontierTables,
    bufs: &mut RuleBuffers,
    mut halt: HALT,
) -> Result<RunOutcome> {
    let view = ctx.graph;
    let states = nfa.states as usize;
    // The clause's sparse tables, shaped for the automaton at the
    // engagement — this run borrows the set wholesale and carries it
    // back out in the run.
    relate_core::invariant!(
        tables.shaped_for(states),
        "the clause's frontier tables are shaped for the run's automaton"
    );
    // The per-seed reset, before the set is taken: O(1), the previous
    // run's records retired by a generation bump.
    tables.begin_seed();
    let mut tables = std::mem::take(tables);
    // The endpoint marker is per node (distinct-endpoint answers), the
    // arrival record per arrival — one per node, in arrival order.
    let mut endpoints: Vec<Endpoint> = Vec::new();
    let arms = arms(view, nfa);
    // The re-arrival rule (ADR-0478 §3), under the run's pool — derived
    // from the one admission fact (`Admission::pool`), never spelled
    // beside it: the
    // default pool consults it at every accepting arrival it cannot
    // already prove a trail for; the walk pool's in-bounds arrivals are
    // its native semantics (never asked), and its below-min candidates
    // are — the walk-length check. The rule's span-indexed memo rides
    // the clause's recycled buffers, stamped fresh for this run.
    let mut rule = RearivalRule::new(view, nfa, &arms, seed, admission.pool(), bufs);
    // The pair-witness marking's one identity exception (REL8-2951,
    // ADR-0809 D1): over an undirected hop a closed walk can reuse its
    // rel — the out-and-back `s -r- u -r- s` — so the seed's own
    // re-arrival is proven by the rule like a rule-admitted arrival,
    // never marked a witness outright; every spelling of the
    // self-target (the shared boundary name, which the exists arm
    // declines statically, two variables bound to one node, a
    // `WHERE a = b`) is this one arrival-identity fact, never the
    // variable spelling. The question is the admission contract's own
    // ([`Admission::self_arrivals_need_rule`], beside the pool it
    // qualifies).
    let self_arrivals_proven = admission.self_arrivals_need_rule(nfa.has_undirected_hop());
    // Below-min accepting arrivals, under either pool: a node whose
    // every observed accepting arrival sits below `min` may still hold
    // an in-bounds path whose final hop departs a pair the dedup filter
    // expanded only at its own, earlier level — the rule's candidate
    // set, asked once per node after the BFS (ADR-0478 §3, the
    // differential corpus's measured generalization).
    let mut candidates: Vec<Endpoint> = Vec::new();

    // The run's guard facts (the forced rung's gap classes): the NFA's
    // own guard tables read against the run's evaluation context — one
    // bundle the BFS's three check points share, never a second copy of
    // either table. An unguarded NFA pays the empty-table checks only.
    let guards = RunGuards {
        ctx,
        nfa,
        memos: StateMemos::new(view, states),
    };

    // Level 0: the seed pair, its epsilon closure, and — at
    // `min_hops == 0` — the zero-length endpoint. The seed's mark rides
    // the dedup filter's own check-and-set: the per-seed reset above
    // left the tables empty, so the arrival is new by construction (the
    // one parentless pair — every chain's terminator).
    // The run's typed ceiling fact — the run-time decline's answer,
    // read when the outcome is typed below. Set at the level boundary
    // by the byte check and per arrival by the table backstop: either
    // way the run stops before another level expands, and the one tail
    // below declines it. A recycled table set keeps its capacity, so
    // even the seed's arrival and closure can cross the ceiling: the
    // crossing is the same run-time decline, never an expect — it rides
    // the one tail.
    let mut closed = if tables.arrive(seed, nfa.start, None).is_err() {
        Closed::Ceiling
    } else {
        close_epsilons(seed, nfa.start, &guards, &mut tables, &nfa.eps_from)?
    };
    if closed == Closed::Done && nfa.min_hops == 0 {
        // The walk completes at hop 0 in any accepting state of the
        // seed's pair set; the first in state order is the recorded one
        // (the node sequence is empty either way).
        for state in 0..states as u32 {
            if tables.pair_seen(seed, state) && nfa.accepting[state as usize] {
                tables.mark_endpoint(seed);
                endpoints.push(Endpoint {
                    node: seed,
                    state,
                    hops: 0,
                    arrival: Arrival::Zero,
                });
                break;
            }
        }
    }

    let max_level = nfa.max_hops.unwrap_or(u32::MAX);
    let mut per_level = vec![tables.pair_count()];
    // The early-halt seam's first ask: the zero-length endpoint can
    // fill a `LIMIT 1` cap before any expansion runs at all.
    let mut halted = halt(&tables.parents(), &endpoints)?;
    let mut level_start = 0usize;
    let mut level_end = tables.pair_count();
    // The level loop's per-hop bundle owns the run's mutable state for
    // the loop's duration ([`NeighborPass`]); the edge-visit counter
    // comes back out for the run's tail, the ceiling fact already home
    // in the typed [`Closed`] channel the pass's expansion returns.
    let edge_visits = {
        let mut pass = NeighborPass {
            nfa,
            guards,
            rule: &mut rule,
            admission,
            seed,
            self_arrivals_proven,
            hops: 0,
            in_bounds: false,
            tables: &mut tables,
            endpoints: &mut endpoints,
            candidates: &mut candidates,
            edge_visits: 0,
        };
        // The level loop: expand every pair of the current level over its
        // state's transitions, accept on arrival before the dedup filter,
        // and gate expansion on the pair bitmask. The pairs of the level
        // sit in the ledger's `[level_start, level_end)` window — the level
        // grows the ledger in place, level boundaries in `per_level`. `max_hops
        // = None` runs to the pair-saturation fixpoint (an empty level),
        // never a depth cap; a bounded run stops after `max_hops`
        // expansions.
        while !halted && closed == Closed::Done && level_start != level_end {
            if pass.hops == max_level {
                break;
            }
            // The work budget, checked per level (Decision 6): the check
            // sees every level before it, so a run may overshoot its budget
            // by at most one level's bounded expansion, never a fixpoint.
            if pass.edge_visits > budget.0 {
                return Err(walk_budget_exceeded());
            }
            // The allocation ceiling, checked at the same boundary over the
            // exact bytes the tables and the rule's buffers hold — the same
            // one-level overshoot bound as the work budget's. A crossing
            // declines the run (the DFS fall-through), never an error.
            if !within_table_budget(pass.tables.heap_bytes() + pass.rule.heap_bytes()) {
                closed = Closed::Ceiling;
                break;
            }
            // The cancellation window, sampled per level (ADR-0111: the
            // statement-wide counter, so depth cannot reset it).
            view.cancel_tick()?;
            pass.hops += 1;
            // The loop's `max_level` break pins `hops <= max_level`; the
            // interval is spelled for the contract the arrival check reads.
            pass.in_bounds = pass.hops >= nfa.min_hops && pass.hops <= max_level;
            closed = pass.expand_level(view, &arms, level_start, level_end)?;
            per_level.push(pass.tables.pair_count() - level_end);
            level_start = level_end;
            level_end = pass.tables.pair_count();
            // The early-halt seam's per-level ask: every arrival of the
            // level just expanded is already recorded, so the capped
            // consumer's reconstruction sees a complete level.
            halted = halt(&pass.tables.parents(), &*pass.endpoints)?;
        }
        pass.edge_visits
    };

    // The below-min candidates, after the BFS: one rule question per
    // node under either pool (memoized, budget-shared — the default
    // pool's question is the same trail search every in-bounds unproven
    // arrival used; the walk pool's is the walk-length check). The
    // recorded arrival is the observed below-min one; the proven
    // path's own arrival is the search's, recorded nowhere (the
    // witness reconstruction's business). An early-halted run skips
    // the pass whole: its cap is full, and the candidates are dropped
    // exactly as the DFS's cap rider drops every path it never
    // enumerated (the MatchCap semantics, ADR-0475). A run over the
    // allocation ceiling skips it too: it declines below, whatever the
    // candidates would answer.
    if !halted && closed == Closed::Done {
        for candidate in candidates {
            // Only a proven path admits: a disproof rejects, and a
            // budget cut neither admits nor rejects — the run's
            // outcome below declines the clause (ADR-0516).
            if !tables.endpoint_marked(candidate.node)
                && matches!(rule.pool_witness(candidate.node)?, Verdict::Proven(_))
            {
                tables.mark_endpoint(candidate.node);
                endpoints.push(candidate);
            }
        }
    }

    // The rule's exhaustion and PROFILE facts, read before the arms move
    // into the run (the rule borrows them) and typed into the outcome
    // (ADR-0516): a declined run carries its counters — the record pass
    // still counts the walk — and drops its tables (the clause is
    // declining, the pool aborting, exactly an errored run's semantics),
    // so no consumer can reach an endpoint set the rule could not prove.
    // The ceiling's crossing is the second run-time decline (ADR-0521),
    // typed the same way.
    let declined = if closed == Closed::Ceiling {
        Some(FrontierRunDecline::TableBudget)
    } else if rule.budget_exhausted() {
        Some(FrontierRunDecline::RearrivalBudget)
    } else {
        None
    };
    let rule_facts = rule.counters();
    let run = FrontierRun {
        tables,
        endpoints,
        per_level,
        edge_visits,
        arms,
        rule: rule_facts,
    };
    Ok(match declined {
        Some(reason) => RunOutcome::Declined {
            facts: run.facts(),
            reason,
        },
        None => RunOutcome::Served(run),
    })
}

/// The level loop's typed outcome: every arrival joined the ledger, or
/// the table ceiling cut one of them — the typed fact `hop`,
/// `expand_level` and `close_epsilons` return and the run folds into
/// its table-budget decline (never an untyped bool on the success
/// channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closed {
    /// Every epsilon target was recorded.
    Done,
    /// A target could not be recorded: the run declines.
    Ceiling,
}

/// Expand one newly-marked pair's epsilon edges at the pair's own level:
/// every epsilon-reachable state of the same node joins the ledger's
/// current level (an epsilon consumes neither a hop nor a rel), its
/// parent recording the skip — the guard of each target state checked
/// first: a failing guard means the walk cannot stand at that position,
/// so the cell is never marked. A target already marked had its own
/// closure expanded when it was marked — the bitmask check is the whole
/// dedup.
fn close_epsilons(
    node: NodeId,
    state: u32,
    guards: &RunGuards<'_, '_>,
    tables: &mut FrontierTables,
    eps_from: &[Vec<u32>],
) -> Result<Closed> {
    let mut work = vec![(node, state)];
    while let Some((n, s)) = work.pop() {
        for &to in &eps_from[s as usize] {
            let parent = Parent {
                node: n,
                state: s,
                step: Step::Epsilon,
            };
            if !guards.state_admits(to, n)? {
                continue;
            }
            match tables.arrive(n, to, Some(parent)) {
                Ok(arrived) if arrived.new => work.push((n, to)),
                Ok(_) => {}
                // The ledger's index ceiling: the caller folds the fact
                // into the run's ceiling decline — a closure that could
                // not record its target never silently drops it.
                Err(TableCeiling) => return Ok(Closed::Ceiling),
            }
        }
    }
    Ok(Closed::Done)
}

/// The level loop's neighbour pass: everything one hop of an expansion
/// reads — the automaton, the run's guard bundle, the re-arrival rule,
/// the admission contract with its self-arrival fact, the seed, and the
/// level's hop count with its bounds window — owning the run's mutable
/// state (the tables, the endpoint and candidate lists, the edge-visit
/// counter) for the level loop's duration. One [`Self::hop`] entry per
/// resolved neighbour answers whether the pass kept admitting or
/// crossed the table ceiling — the typed [`Closed`] fact the run's
/// decline reads, the same shape [`close_epsilons`] returns.
struct NeighborPass<'n, 'c, 'r, 'a, 'g> {
    nfa: &'n FrontierNfa,
    guards: RunGuards<'c, 'n>,
    rule: &'r mut RearivalRule<'a, 'g>,
    admission: Admission,
    seed: NodeId,
    self_arrivals_proven: bool,
    hops: u32,
    in_bounds: bool,
    tables: &'r mut FrontierTables,
    endpoints: &'r mut Vec<Endpoint>,
    candidates: &'r mut Vec<Endpoint>,
    edge_visits: u64,
}

impl NeighborPass<'_, '_, '_, '_, '_> {
    /// One level's expansion: every pair of the ledger's
    /// `[level_start, level_end)` window over its state's resolved arms,
    /// each resolved neighbour through [`Self::hop`] — the typed
    /// [`Closed`] fact folded across the level's hops.
    fn expand_level(
        &mut self,
        view: &ExecGraph<'_>,
        arms: &[Vec<Arm>],
        level_start: usize,
        level_end: usize,
    ) -> Result<Closed> {
        let mut closed = Closed::Done;
        for index in level_start..level_end {
            let (u, s) = self.tables.pair_at(index);
            for arm in &arms[s as usize] {
                let direction = self.nfa.transitions[arm.transition].direction;
                view.try_for_each_hop_resolved::<Error>(u, direction, &arm.types, |rid, v| {
                    if self.hop(u, s, arm, rid, v)? == Closed::Ceiling {
                        closed = Closed::Ceiling;
                    }
                    Ok(())
                })?;
            }
        }
        Ok(closed)
    }

    /// One resolved neighbour `v` of the pair `(u, s)` over `arm`'s
    /// transition: the guard checks, the dedup filter's check-and-set,
    /// acceptance on arrival before the dedup filter's expansion
    /// verdict, the below-min candidate mark, and the newly-marked
    /// pair's epsilon closure — the BFS's one-hop contract, one entry.
    /// A table-ceiling crossing is the returned [`Closed::Ceiling`] —
    /// the run's table-budget decline fact, the one channel the level
    /// loop's condition ends the run on — and this hop stops there.
    fn hop(&mut self, u: NodeId, s: u32, arm: &Arm, rid: RelId, v: NodeId) -> Result<Closed> {
        self.edge_visits += 1;
        let t = &self.nfa.transitions[arm.transition];
        // The guards (the forced rung's gap classes): an
        // arrival failing its state's admission or the
        // transition's group predicate is not admitted — no
        // endpoint, no candidate, no cell — the (node, state)
        // pair the DFS would never bind. `node_ok` is the
        // walker's own check, so a marked cell's admission is
        // the DFS's semantics exactly; the predicate reads the
        // referenced variables' last bindings (the class F
        // contract, `TransitionPredicate`).
        if !self.guards.state_admits(t.to, v)?
            || !self.guards.predicate_admits(
                arm.transition,
                (u, s),
                v,
                t.to,
                &self.tables.parents(),
            )?
        {
            return Ok(Closed::Done);
        }
        // The dedup filter's check-and-set, one record
        // lookup: a newly-marked pair joins the ledger (the
        // level's window grows in place) with its
        // first-arrival parent, and the node's endpoint mark
        // as it stood BEFORE this arrival rides the answer.
        let arrived = match self.tables.arrive(
            v,
            t.to,
            Some(Parent {
                node: u,
                state: s,
                step: Step::Rel(rid),
            }),
        ) {
            // The ledger's index backstop: an arrival the ledger
            // could not record is the returned ceiling fact and this
            // hop stops there — the level loop's condition ends the
            // run before another level expands, and the crossing
            // declines it.
            Ok(arrived) => arrived,
            Err(TableCeiling) => return Ok(Closed::Ceiling),
        };
        // Accept on arrival, BEFORE the dedup filter decides
        // expansion: a node first seen earlier is still an
        // endpoint at this hop count — and in a
        // rule-admitted run, only when the rule can prove a
        // trail (ADR-0478 §3: the representative-chain proof
        // settles most arrivals without a search, first or
        // re-; the bounded search settles the rest). A
        // walk-native run admits every in-bounds arrival
        // outright — its native semantics — and so does a
        // pair-witness run (REL8-2951) except its one
        // identity exception: the seed's own re-arrival over
        // an undirected hop, which the rule proves — the
        // out-and-back reuses its rel, so marking it outright
        // would answer true where no closed trail exists.
        if t.accepts && !arrived.endpoint {
            let endpoint = Endpoint {
                node: v,
                state: t.to,
                hops: self.hops,
                arrival: Arrival::Rel {
                    pred: (u, s),
                    rel: rid,
                },
            };
            if self.in_bounds {
                let admitted = if self.admission == Admission::Rule
                    || (self.self_arrivals_proven && v == self.seed)
                {
                    // The rule's admission answer: a
                    // disproof is the one rejection, and a
                    // budget cut neither admits nor rejects
                    // — the cut surfaces through the rule's
                    // exhaustion flag, which declines the
                    // run's outcome (ADR-0516), so no
                    // answer escapes on an unproven arrival.
                    self.rule.admits(&self.tables.parents(), (u, s), v)?
                } else {
                    true
                };
                if admitted {
                    self.tables.mark_endpoint(v);
                    self.endpoints.push(endpoint);
                }
            } else if !self.tables.candidate_marked(v) {
                // Below `min` — the loop's break pins
                // `hops <= max_level`, so out of bounds can
                // only be under the floor. A candidate under
                // either pool: the observed arrival is out
                // of bounds, but an in-bounds path to this
                // node may exist unobserved (the dedup
                // filter expanded its departure pair only
                // at an earlier level).
                self.tables.mark_candidate(v);
                self.candidates.push(endpoint);
            }
        }
        // Expansion only for the newly-marked pair: its
        // epsilon closure joins the same level.
        if arrived.new {
            return close_epsilons(v, t.to, &self.guards, self.tables, &self.nfa.eps_from);
        }
        Ok(Closed::Done)
    }
}
