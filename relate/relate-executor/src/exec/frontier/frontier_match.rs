//! The frontier family's plan-time matcher arm (ADR-0478 §2): the proofs
//! that decide whether one `MATCH` clause's quantified pattern is
//! frontier-eligible, and the compiled artifact the BFS runner and its
//! wiring (this feature's `frontier-core` / `rider-integration` nodes)
//! consume. Every gate is a proof, never a heuristic — linear in pattern
//! size plus the NFA compile (itself linear in the unrolled state
//! count), nothing reads the graph beyond the interner the NFA interns
//! through and the planner's estimate machinery the cost gate reads —
//! and every decline keeps the unchanged per-row DFS: answers identical,
//! so the decline is always safe.
//!
//! Three gate halves:
//!
//! - **Structural** ([`compile_frontier`]'s pattern proofs plus the NFA
//!   compiler, [`super::nfa`]): one pattern with exactly one top-level
//!   `Quantified` element — the element every var-length spelling lowers
//!   to since ADR-0471, so every spelling reaches this arm — whose inner
//!   elements are plain rel hops over static type lists, nested bounded
//!   quantifiers per the compiler's soundness rule. **The compiler's own
//!   declines are this arm's declines** ([`FrontierDecline::NfaShape`]):
//!   a second top-level quantified element, a subpath variable, a pattern
//!   WHERE or a selector, rel-predicate inner hops, admission-bearing
//!   interior nodes, the 64-state ceiling, a nested unbounded quantifier,
//!   broken alternation, an uninterned type name, overflowing bounds. The
//!   boundary nodes' own admission rides the kernel layer's closed
//!   predicate vocabulary ([`NodeTarget`] — the chain/hub-star matcher's
//!   own fold, [`compile_node_in_scope`]), plus one pair
//!   comparison between the two boundary variables ([`BoundaryPair`],
//!   `n <> p`) that the distinct-endpoint consumer decides per
//!   (seed, endpoint) pair.
//! - **Answer-shape** ([`Consumer`] and [`decode_consumer`]): the
//!   semantic half, as much a proof as the structural one — the frontier
//!   serves exactly the consumers whose answers are functions of the
//!   (node, state) *pair*, not of the *path*. ADR-0478 Decision 2's
//!   fourth shape — bounded WALK mode — is carried as the pool fact
//!   ([`FrontierContract::pool`]), not a consumer variant: WALK
//!   changes which witnesses are exact (the frontier's native semantics
//!   for in-bounds arrivals, the re-arrival rule's walk-length check for
//!   below-min candidates, ADR-0478 §3), never which consumers are
//!   pair-functions, and full enumeration declines under every mode.
//! - **Cost** ([`frontier_engages`], in [`super::frontier_cost`]): engage
//!   when the quantifier is unbounded (the DFS cannot halt below its
//!   rel-count cap, so a cyclic type system makes the enumeration
//!   exponential while the answer stays pair-shaped), or when the
//!   measured per-unit costs say the DFS's trails cost more than the
//!   frontier's pairs and probes; under that break-even the DFS keeps
//!   the clause (short bounds, the bounded acyclic-schema recursions). The diagnostic
//!   switch's forced rung (ADR-0519, `RELATE_PATTERN_ENGINE=nfa`)
//!   bypasses this gate alone — every other proof stands.

use std::collections::{BTreeMap, HashSet};

use relate_core::{NodeId, Value};
use relate_ir::{
    classify_aggregate, AggregateKind, Clause, Expr, MatchMode, PathMode, PathPattern,
    PatternElement,
};
use relate_names::SmallName;
use relate_planner::PatternStats;

use crate::eval::expr_vars;
use crate::frontier_decline::FrontierDecline;
use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::pattern_engine::PatternEngine;
use crate::row::Row;

use super::super::match_cap::return_with_suffix;
use super::super::pattern_policies::inlined_all_reduces;
use super::frontier_cost::frontier_engages;
use super::frontier_names::{
    boundary_contains, boundary_vars, exists_boundary, is_boundary_pair_neq, names_boundary_only,
    names_boundary_or_outer, names_unique_for, pattern_binds_non_boundary,
};
use super::nfa::{self, Admission, FrontierNfa, Pool};
use crate::exec::kernels::program::{compile_node_in_scope, NodeTarget};

/// The answer shapes the frontier serves (ADR-0478 Decision 2): the
/// consumers whose answers are functions of the (node, state) pair, not
/// of the path. Constructed by the wiring site — the EXISTS probe arm
/// builds [`Consumer::Exists`] directly; everything row-shaped goes
/// through [`decode_consumer`], the statement-suffix decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Consumer {
    /// An EXISTS probe (or boolean-count fold) arm: a verdict, nothing
    /// consumed — a pair reaching an accepting state is a witness. Carries
    /// the clause's [`BoundaryPair`] so `EXISTS { (s)-[:R*]->(t) WHERE s <> t }`
    /// stays on the frontier path.
    Exists { pair: BoundaryPair },
    /// A distinct-endpoint answer: `count(DISTINCT y)`, `RETURN DISTINCT
    /// y`, `collect(DISTINCT y)`, `min`/`max` over the endpoint — one row
    /// per accepting arrival over the boundary variables, running to
    /// fixpoint or `max` (a riding `LIMIT` only truncates the endpoint
    /// rows afterwards, a contract-free prefix either way). Carries the
    /// clause's [`BoundaryPair`]: only this consumer's answer is the pair
    /// set the comparison filters, so no other consumer can hold one.
    DistinctEndpoints { pair: BoundaryPair },
    /// A walk count (`count(*)`/`count(<boundary var>)`, no DISTINCT)
    /// under the bounded WALK pool (a target filter rides the last leg) — the
    /// counting arm (`frontier_count`): the walk multiset contracts to
    /// per-level (node, state) multiplicities and the last leg to a
    /// degree sum, so no walk is enumerated. Constructed by that fold's
    /// own wiring, never by [`decode_consumer`] (a row-shaped rung has
    /// no row to emit for it).
    WalkCount,
    /// Un-ordered capped emission (`LIMIT` without `ORDER BY`, the cap
    /// rider's `Plain` shape): at most `want` witnesses reconstructed
    /// output-sensitively after the BFS, the path variable and group
    /// lists consumed through them. BFS-discovery order replaces DFS
    /// order (ADR-0478 Decision 4 — LIMIT without ORDER BY has no order
    /// contract). An emission that ends short of `want` is not a prefix
    /// of the answer — the pair-level witnesses drop every further path
    /// to a reached pair, and the cap admitted them — so it declines
    /// (`FrontierRunDecline::ShortCap`) and the walker answers (REL8-2076
    /// finding 29).
    Capped { want: usize },
}

/// The boundary-pair comparison a `WHERE` conjunct between the two
/// boundary variables states (`n <> p`), or the pattern itself states by
/// naming one variable at both ends (`(s)-[:R*]->(s)`): the vocabulary
/// beyond the per-variable property predicates, decided per (seed,
/// endpoint) pair at arrival. `<>` between two distinct boundary names is
/// admitted for the pair-set consumers (`BoundaryPair::Distinct`); the
/// shared name is the Exists consumer's self-target shape
/// (`BoundaryPair::Same`), whose verdict is exactly "the seed re-reached
/// itself" — the walker's pre-bound reconciliation of one variable at
/// both ends, a pair fact. Every other consumer declines both
/// (`Conjunct`/`PinnedBinding`), as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundaryPair {
    /// No conjunct between the boundary variables: every admitted
    /// endpoint answers.
    Unconstrained,
    /// `start <> target`: an endpoint that is the seed itself — the seed
    /// re-reached by a cycle or a self-loop, or the zero-length arrival
    /// of a `min = 0` quantifier — does not answer.
    Distinct,
    /// The two boundary node patterns share their variable — the
    /// self-target shape: an endpoint answers only when it is the seed
    /// itself. Set by the compile for the `Exists` consumer alone (a row
    /// consumer's emission binds both slots from one witness trail, the
    /// reconstruction's business, never a pair fact).
    Same,
}

impl BoundaryPair {
    /// Whether the endpoint answers for its seed. Identity, not value
    /// equality: the walker's `<>` over two node values compares node
    /// identity.
    pub(crate) fn admits(self, seed: NodeId, endpoint: NodeId) -> bool {
        match self {
            BoundaryPair::Unconstrained => true,
            BoundaryPair::Distinct => seed != endpoint,
            BoundaryPair::Same => seed == endpoint,
        }
    }

    /// The lane-mask form of [`BoundaryPair::admits`]: `arrived` folded
    /// to the lanes whose seeds the pair admits for the node carrying
    /// `self_bit`'s lane bit (the chunk's `SeedLookup`) — the one
    /// spelling of the pair decision the 64-lane folds read
    /// (`ms_bfs::exists`'s batch and `ms_bfs::distinct_fold`'s sweeps),
    /// so the mask and the per-endpoint verdict cannot drift.
    pub(crate) fn lanes(self, arrived: u64, self_bit: u64) -> u64 {
        match self {
            BoundaryPair::Unconstrained => arrived,
            BoundaryPair::Distinct => arrived & !self_bit,
            BoundaryPair::Same => arrived & self_bit,
        }
    }
}

impl Consumer {
    /// The boundary-pair comparison this consumer's answer filters by:
    /// the distinct-endpoint consumer's payload, [`BoundaryPair::Unconstrained`]
    /// for every consumer that cannot carry one.
    pub(crate) fn pair(self) -> BoundaryPair {
        match self {
            Consumer::DistinctEndpoints { pair } | Consumer::Exists { pair } => pair,
            Consumer::WalkCount | Consumer::Capped { .. } => BoundaryPair::Unconstrained,
        }
    }
}

/// Whether the NFA's in-bounds accepting arrivals are pair-exact
/// witnesses — the `Exists` consumer's run contract (REL8-2951): the
/// empty window (`min_hops == 0`, whose zero-length arrival is the
/// witness outright), or `min_hops == 1` over an unguarded spine whose
/// closed walks stay directed when the pair is the self-target. The
/// walk an arrival's chain realizes then always contains a
/// rel-distinct trail of in-window length: an open walk contains a
/// simple path, and a directed closed walk a simple directed cycle —
/// a closed walk over an undirected hop does not (the out-and-back
/// `s -r- u -r- s` reuses `r` and contains no closed trail at all, so
/// an acyclic store answers false where the pair arrival says true).
/// The undirected self-target therefore keeps the re-arrival rule's
/// per-arrival proofs and its budget in every spelling: the shared
/// boundary name declines the whole run statically here (one fact the
/// MS-BFS batch's `admission != Rule` gate reads too — the batch
/// answers pure pair reachability), and every other spelling of the
/// same identity — two variables bound to one node, a `WHERE a = b`
/// — is gated per arrival in the runner (`run_with_halt` marks the
/// seed's own re-arrival only when the rule proves its trail), never
/// on the variable spelling. A floor of two or more hops admits pair
/// arrivals whose every realizing trail falls below the floor (a
/// two-node two-rel digraph: the `>= 2`-hop walks to the target all
/// reuse a rel), and a guarded spine (the forced rung's class K) pins
/// nodes to positions a contained trail reassigns — both keep the
/// rule as well.
fn pair_level_witness(nfa: &FrontierNfa, pair: BoundaryPair) -> bool {
    nfa.min_hops <= 1
        && nfa.state_guards.iter().all(Vec::is_empty)
        && (nfa.min_hops == 0 || pair != BoundaryPair::Same || !nfa.has_undirected_hop())
}

/// The plan-time artifact the matcher returns: everything the BFS runner
/// (`frontier-core`) and the wiring (`rider-integration`) run on. Built
/// once per clause and shared by every seed of the run — the capped
/// consumer's per-seed remaining want rides the emission's own
/// parameter, never a contract copy.
pub(crate) struct FrontierContract<'a> {
    /// The pattern the NFA compiled from — the row-binding vocabulary
    /// (boundary variables, group lists, subpath and path variables) the
    /// witness reconstruction reads.
    pub(crate) pattern: &'a PathPattern,
    /// The compiled NFA (ADR-0478 Decision 1): states, transitions, hop
    /// bounds — the BFS runner's input.
    pub(crate) nfa: FrontierNfa,
    /// The seed-side boundary admission (labels plus at most one
    /// predicate program) — the scan segment's target, the single-seed
    /// frontier's start.
    pub(crate) start: NodeTarget<'a>,
    /// The target-side boundary admission — the arrival check.
    pub(crate) target: NodeTarget<'a>,
    /// The answer shape the runner serves (the answer-shape gate's
    /// survivor).
    pub(crate) consumer: Consumer,
    /// The `Exists` consumer's pair-level conjuncts (REL8-2951): the
    /// flattened `WHERE` conjuncts that read the boundary pair together —
    /// or a boundary variable beside an outer name — cloned at compile
    /// time and evaluated per (seed, endpoint) pair at the exists arm's
    /// arrival check, on the entering row plus the boundary bindings.
    /// Empty for every other consumer (they decline such conjuncts,
    /// `Conjunct`) and for an `Exists` compile whose conjuncts all decode
    /// onto single boundary variables (those ride the boundary admissions
    /// as before).
    pub(crate) pair_conjuncts: Vec<Expr>,
    /// The pool a run of this contract answers in (ADR-0478 §3), set
    /// once here from the match mode and the written path mode — the
    /// typed fact every driver reads, never re-derived: `Walk` for the
    /// bounded WALK spelling (the frontier's native semantics for
    /// in-bounds arrivals, the re-arrival rule's walk-length check for
    /// its below-min candidates), `Default` for everything else (the
    /// default pool's trail exactness is the rule's jurisdiction).
    pub(crate) pool: Pool,
}

impl FrontierContract<'_> {
    /// The run's admission contract — the one derivation, beside the
    /// fields it reads: the pool plus the consumer, the `Exists`
    /// consumer's verdict folding its pair-level witness
    /// ([`pair_level_witness`]) into the pool it qualifies. Every
    /// driver — the exists arm, the capped emission, the row rung's
    /// `frontier::run` — consults this instead of re-spelling the
    /// resolution beside the pool.
    pub(crate) fn admission(&self) -> Admission {
        Admission::resolve(
            self.pool,
            match self.consumer {
                Consumer::Exists { pair } => pair_level_witness(&self.nfa, pair),
                Consumer::DistinctEndpoints { .. }
                | Consumer::WalkCount
                | Consumer::Capped { .. } => false,
            },
        )
    }
}

/// The clause's row gate: the two proofs that read the entering row and
/// nothing else, so a clause whose contract compiles once still judges
/// every entering row on its own bindings. [`compile_frontier`] runs it
/// over the clause's rows as its first proof; `Err` names the gate that
/// declined — the caller keeps the unchanged per-row DFS, answers
/// identical.
///
/// Call with the same entering row and flattened MATCH-WHERE conjuncts
/// the GPM expansion site sees: the allReduce gate reads the inliner's
/// own extraction against that row, so its answer is exact there.
pub(crate) fn frontier_row_gate(
    pattern: &PathPattern,
    row: &Row,
    conjuncts: &[Expr],
    consumer: Consumer,
) -> Result<(), FrontierDecline> {
    // Non-`EXISTS` consumers require the entering row to bind at most the
    // seed-side variable. `EXISTS` probes additionally permit prebound target
    // endpoints and unrelated outer variables — rejecting only bindings that
    // collide with the pattern's non-boundary variables (interior nodes, rels,
    // path/subpath vars, QPP group vars). The `EXISTS` arm reads no boundary
    // here: a sole quantified group (REL8-2951) has no top-level boundary
    // slots, and its admission boundary is the compile's own read
    // (`exists_boundary`).
    if matches!(consumer, Consumer::Exists { .. }) {
        if row
            .keys()
            .any(|name| pattern_binds_non_boundary(pattern, name.as_str()))
        {
            return Err(FrontierDecline::CarryingRow);
        }
    } else {
        let (start_node, _) = pattern.boundary_nodes().ok_or(FrontierDecline::NfaShape)?;
        let seed_var = start_node.variable.as_ref();
        if row
            .keys()
            .any(|name| seed_var.is_none_or(|var| var != name.as_str()))
        {
            return Err(FrontierDecline::CarryingRow);
        }
    }
    // The allReduce conflict (ADR-0478 §2, hard decline): the inliner's
    // own extraction, against this row — a spec it returns is a group of
    // this quantification (its qualification rules require exactly that).
    // The proof reads the conjuncts, so a clause without any skips it: the
    // extraction allocates, and this gate runs once per entering row.
    if !conjuncts.is_empty() && !inlined_all_reduces(pattern, row, conjuncts).is_empty() {
        return Err(FrontierDecline::AllReduceGroup);
    }
    Ok(())
}

/// The frontier family's matcher arm: the plan-time proofs that decide
/// whether one `MATCH` clause's quantified pattern is frontier-eligible,
/// returning the compiled artifact. `Err` names the gate that declined —
/// the caller keeps the unchanged per-row DFS, answers identical.
///
/// The contract is the clause's, not a row's: every proof below reads the
/// pattern, the match mode and the consumer, so one compile serves every
/// entering row of the clause. The two proofs that do read a row are
/// [`frontier_row_gate`]'s, run over `rows` here rather than by the
/// caller: the row gate is the compile's premise, so no entry can build
/// a contract for a row it never proved.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_frontier<'a>(
    graph: &Graph,
    patterns: &'a [PathPattern],
    match_mode: MatchMode,
    conjuncts: &[Expr],
    rows: &[Row],
    consumer: Consumer,
    stats: &dyn PatternStats,
    params: &BTreeMap<String, Value>,
) -> Result<FrontierContract<'a>, FrontierDecline> {
    // One pattern: the frontier is a single-pattern, single-quantifier
    // family (each UNION arm is its own clause).
    let [pattern] = patterns else {
        return Err(FrontierDecline::MultiplePatterns);
    };
    // The entering rows' own proofs, before any clause-level proof is
    // spent: a row binding more than the seed-side variable, or carrying
    // an inlined allReduce over the quantification, declines the whole
    // clause — every row falls to the walker together, exactly as the
    // walker serves them.
    for row in rows {
        frontier_row_gate(pattern, row, conjuncts, consumer)?;
    }
    // The admission boundary: every consumer's is the pattern's
    // top-level pair but the `Exists` consumer's sole quantified group
    // (REL8-2951), whose boundary is the group's own first/last node
    // patterns — [`exists_boundary`], the one canonical read of that
    // fact.
    let (start_node, target_node) = match consumer {
        Consumer::Exists { .. } => exists_boundary(pattern),
        _ => pattern.boundary_nodes(),
    }
    .ok_or(FrontierDecline::NfaShape)?;
    // The mode proofs. The default pool's per-witness mode checks are
    // the emission's (`frontier_emit`): an explicit TRAIL rides the
    // default pool exactly like the unwritten mode, and the CAPPED
    // consumer carries the per-witness ACYCLIC/SIMPLE cycle checks —
    // every other consumer of an explicit mode stays per-path (full
    // enumeration: two trails to one node are two answers;
    // distinct-endpoint: an acyclic endpoint set is not a pair
    // function), and the REPEATABLE pool has no version of a
    // trail-enforcing mode at all.
    if match_mode == MatchMode::RepeatableElements
        && matches!(
            pattern.mode,
            Some(PathMode::Trail | PathMode::Acyclic | PathMode::Simple)
        )
    {
        return Err(FrontierDecline::Mode);
    }
    if matches!(
        pattern.mode,
        Some(PathMode::Trail | PathMode::Acyclic | PathMode::Simple)
    ) && !matches!(consumer, Consumer::Capped { .. })
    {
        return Err(FrontierDecline::Mode);
    }
    // The pool a run answers in (ADR-0478 §3): the bounded WALK
    // spelling — the REPEATABLE pool with no trail-enforcing path mode,
    // the one spelling whose rel reuse is legal. Its in-bounds arrivals
    // are the frontier's native pair answers, and its below-min
    // candidates are answered by the re-arrival rule's walk-length
    // check — the candidate rule the walk pool shares with the default
    // pool's own candidate rule. Everything else answers in the default
    // pool.
    let pool = if match_mode == MatchMode::RepeatableElements
        && pattern.mode.is_none_or(|mode| mode == PathMode::Walk)
    {
        Pool::Walk
    } else {
        Pool::Default
    };
    if pool == Pool::Walk
        && pattern
            .elements
            .iter()
            .any(|element| matches!(element, PatternElement::Quantified(q) if q.max.is_none()))
    {
        // Unbounded REPEATABLE ELEMENTS keeps its authored rejection
        // (ADR-0478 §5) — declining keeps the DFS path that raises it.
        return Err(FrontierDecline::Mode);
    }
    // The `Exists` consumer's self-target (REL8-2951): the two boundary
    // node patterns sharing one variable — the walker's one-variable
    // pre-bound reconciliation, a pair fact here, answered by
    // `BoundaryPair::Same` ("the seed re-reached itself"). The shared
    // name must span exactly the two boundary slots; any other repeat of
    // it, and every other repeated name, stays the walker's
    // pre-bound reconciliation, which the pair-dedup cannot reproduce.
    let mut consumer = consumer;
    let shared_boundary = match &mut consumer {
        Consumer::Exists { pair } => {
            let shared = start_node
                .variable
                .as_ref()
                .filter(|name| target_node.variable.as_ref() == Some(name));
            if shared.is_some() {
                *pair = BoundaryPair::Same;
            }
            shared
        }
        _ => None,
    };
    if !names_unique_for(pattern, shared_boundary) {
        return Err(FrontierDecline::PinnedBinding);
    }
    // The spine gate (the emission's premise, `frontier_emit`): the one
    // quantified element's inner chain must be plain one-hop rels. A
    // var-length inner rel or a nested quantified group unrolls the
    // spine (variable round length) or accumulates list-of-list groups,
    // and the fixed-round reconstruction cannot bind those rows — the
    // DFS keeps the shape, answers identical.
    if pattern.elements.iter().any(|element| {
        matches!(
            element,
            PatternElement::Quantified(qpp) if qpp.elements.iter().any(PatternElement::unrolls)
        )
    }) {
        return Err(FrontierDecline::NestedSpine);
    }
    // The boundary conjuncts: every flattened WHERE conjunct decodes into
    // the closed predicate vocabulary onto one boundary variable, at most
    // one per variable (the property-map fold's own bound) — or, for the
    // `Exists` consumer alone, into the pair-check list (REL8-2951's
    // pair-level conjuncts). The vocabulary's boundary names are the
    // pattern's **top-level** pair — a sole quantified group's own
    // first/last nodes bind group lists, one entry per round, so they
    // are not decidable per (seed, endpoint) pair: for that shape the
    // comparison, the per-variable property admission and the
    // pair-check list's boundary arm all collapse, and only conjuncts
    // reading outer names (facts of the entering row) admit.
    // Text render: the compiled boundary programs are keyed by the
    // variable's String spelling (sorted iteration stays text order).
    let checkable: [Option<&SmallName>; 2] = match pattern.boundary_nodes() {
        Some((start, target)) => boundary_vars(start, target),
        None => [None, None],
    };
    let mut grouped: BTreeMap<SmallName, Vec<&Expr>> = BTreeMap::new();
    let mut pair_conjuncts = Vec::new();
    for conjunct in conjuncts {
        if is_boundary_pair_neq(conjunct, checkable) {
            // The pair comparison rides the consumers whose answer is a
            // function of the endpoint pair (`DistinctEndpoints` and `Exists`).
            match &mut consumer {
                Consumer::DistinctEndpoints { pair } | Consumer::Exists { pair } => {
                    *pair = BoundaryPair::Distinct;
                    continue;
                }
                Consumer::WalkCount | Consumer::Capped { .. } => {
                    return Err(FrontierDecline::Conjunct);
                }
            }
        }
        let Some(var) = relate_ir::single_var_of(conjunct) else {
            // The `Exists` consumer's pair-level conjunct (REL8-2951):
            // one reading the boundary pair together, or a boundary
            // variable beside an outer name the pattern never binds —
            // decidable per (seed, endpoint) pair at the exists arm's
            // arrival check, on the entering row plus the boundary
            // bindings. Existence is pair-level, so a conjunct over the
            // pair is a pair fact; a conjunct naming anything a
            // non-boundary element binds — an interior node, a rel, a
            // group list, the path variable — reads a binding only a
            // witness trail carries, and keeps the `Conjunct` decline
            // for every consumer, the `Exists` consumer included.
            if matches!(consumer, Consumer::Exists { .. })
                && names_boundary_or_outer(conjunct, pattern, checkable)
            {
                pair_conjuncts.push(conjunct.clone());
                continue;
            }
            return Err(FrontierDecline::Conjunct);
        };
        if !var.with_str(|s| boundary_contains(checkable, s)) {
            return Err(FrontierDecline::Conjunct);
        }
        grouped.entry(var).or_default().push(conjunct);
    }
    let none = crate::eval::ValueScope::none();
    let start =
        compile_node_in_scope(start_node, &grouped, none).ok_or(FrontierDecline::Conjunct)?;
    let target =
        compile_node_in_scope(target_node, &grouped, none).ok_or(FrontierDecline::Conjunct)?;
    // The diagnostic switch (ADR-0519), resolved once here for the two
    // facts it decides: the NFA compiler's rung (the forced rung compiles
    // the gap classes) and the cost gate below.
    let engine = graph.pattern_engine();
    // The structural proof engine: the NFA compiler's declines are this
    // arm's declines.
    // A quantified group predicate reading a name only a later element
    // declares is decided against that name's final binding, per
    // iteration (`relate_ir::qpp_predicate_split`): the frontier holds no
    // such per-iteration state, so the DFS answers.
    if relate_ir::path_defers_qpp_predicates(pattern) {
        return Err(FrontierDecline::GuardedGroup);
    }
    let nfa = nfa::compile(graph, pattern, engine).ok_or(FrontierDecline::NfaShape)?;
    // A predicate-guarded NFA (the forced rung's class F — a quantified
    // group whose WHERE references its own pattern variables) compiles,
    // and the runner evaluates its guards, but no consumer proof covers
    // serving it: the pair-dedup answers these shapes approximately (the
    // predicate reads each referenced variable's last binding on the
    // first-arrival chain), so every consumer declines and the DFS
    // answers exactly. Per-state guards (class K) carry no such fact —
    // a node either satisfies the position's pattern or not — and serve.
    if nfa.predicates.iter().any(Option::is_some) {
        return Err(FrontierDecline::GuardedGroup);
    }
    // The cost gate, forced off by the diagnostic switch (ADR-0519):
    // `RELATE_PATTERN_ENGINE=nfa` takes every frontier-compilable
    // clause — every proof above (and the allocation ceiling and the
    // run-time budget below) still stands, and a decline still fails
    // through.
    // The walk count needs no cost gate: its level multiplicities touch
    // each (node, state) pair once per level the DFS would reach it at
    // least once on, it allocates no span tables, and the DFS it
    // replaces enumerates every walk.
    if engine != PatternEngine::Nfa
        && consumer != Consumer::WalkCount
        // An unbounded spine engages on shape alone: no gate to run.
        && nfa.max_hops.is_some()
        && !frontier_engages(
            graph,
            rows,
            stats,
            conjuncts,
            start_node,
            target_node,
            &pattern.elements,
            params,
        )
    {
        return Err(FrontierDecline::Cost);
    }
    Ok(FrontierContract {
        pattern,
        nfa,
        start,
        target,
        consumer,
        pair_conjuncts,
        pool,
    })
}

/// The consumer of a `MATCH`'s rows as the statement's suffix proves it —
/// the answer-shape gate's plan-time half over the first suffix clause
/// (the same parse the cap riders read, `match_cap::return_with_suffix`).
/// Conservative everywhere the shape is only approximately knowable: a
/// suffix outside the frontier-sound vocabulary declines, and the DFS
/// answers identically.
pub(crate) fn decode_consumer(
    suffix: &[Clause],
    pattern: &PathPattern,
    graph: &ExecGraph<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Consumer, FrontierDecline> {
    let Some(clause) = suffix.first() else {
        // No suffix at all cannot happen for a planned statement; this is
        // the defensive arm of "not a RETURN/WITH" below.
        return Err(FrontierDecline::FullEnumeration);
    };
    let Some(s) = return_with_suffix(clause) else {
        // A suffix that starts with anything but a RETURN/WITH feeds the
        // rows onward — every row is the answer.
        return Err(FrontierDecline::FullEnumeration);
    };
    // Grouped output is not one row per match (CIP-236 — every per-match
    // cap declines it, and so does the pair-shaped answer); a filtered
    // WITH re-filters rows the enumeration would have to produce whole.
    if s.group_by.is_some() || s.where_clause.is_some() {
        return Err(FrontierDecline::FullEnumeration);
    }
    let (start, target) = pattern.boundary_nodes().ok_or(FrontierDecline::NfaShape)?;
    // Every name the clause consumes: the projection items and the order
    // keys (an `ORDER BY` over a path shape consumes it as surely as a
    // projected item does).
    let mut referenced: HashSet<String> = HashSet::new();
    for item in s.items {
        expr_vars(&item.expr, &mut referenced);
    }
    for order in s.order {
        expr_vars(&order.expr, &mut referenced);
    }

    // The aggregate calls: an endpoint fold is sound exactly when the
    // aggregate is idempotent over duplicates (min/max) or collapses them
    // itself (`count`/`collect` with DISTINCT); everything else folds the
    // path multiset.
    let mut calls: Vec<(AggregateKind, bool)> = Vec::new();
    let mut count_star = false;
    for item in s.items {
        count_star |= aggregate_calls(&item.expr, &mut calls);
    }
    if count_star {
        // `count(*)` counts rows — paths, not endpoints.
        return Err(FrontierDecline::PathCount);
    }
    // Both endpoint-shaped answers (an endpoint fold, `RETURN DISTINCT`)
    // are one consumer: the pair set, whose comparison the matcher fills
    // in once it has read the clause's conjuncts.
    if !calls.is_empty() || s.distinct {
        let endpoint_fold = |(kind, distinct): &(AggregateKind, bool)| {
            matches!(kind, AggregateKind::Min | AggregateKind::Max)
                || (matches!(kind, AggregateKind::Count | AggregateKind::Collect) && *distinct)
        };
        if !calls.iter().all(endpoint_fold) {
            return Err(FrontierDecline::PathCount);
        }
        if !names_boundary_only(&referenced, start, target) {
            // An endpoint fold over the path variable or a group list
            // (`min(length(p))`) reads bindings only witnesses carry.
            return Err(FrontierDecline::PathConsumer);
        }
        return Ok(Consumer::DistinctEndpoints {
            pair: BoundaryPair::Unconstrained,
        });
    }
    // The capped shape: `LIMIT` without `ORDER BY`, the cap rider's own
    // `Plain` want (`SKIP + LIMIT`). Any projection rides — the ≤ want
    // reconstructed witnesses bind everything the DFS's rows bind. When a
    // bounded collector fold rides a chained `MATCH` stage into this arm,
    // `serve_capped_rows` filters into its local buffer and replays into the
    // fold only after the `ShortCap` check passes.
    let want = match s.skip_limit_want(graph, params) {
        Ok(want) => want,
        // A LIMIT that errors here declines; the DFS path's own cap
        // construction (`match_limit_cap`) raises the identical error.
        Err(_) => return Err(FrontierDecline::FullEnumeration),
    };
    let Some(want) = want else {
        // No LIMIT (or an overflowing SKIP+LIMIT): every row is consumed.
        return Err(FrontierDecline::FullEnumeration);
    };
    if !s.order.is_empty() {
        return Err(FrontierDecline::OrderedCap);
    }
    if want == 0 {
        // `LIMIT 0`: the cap rider declines it too (nothing to halt on) —
        // keep the DFS path's own behavior.
        return Err(FrontierDecline::FullEnumeration);
    }
    Ok(Consumer::Capped { want })
}

/// The aggregate calls inside `expr`, each as its typed kind plus the
/// call's DISTINCT flag; the return value is whether a `count(*)` rides.
fn aggregate_calls(expr: &Expr, calls: &mut Vec<(AggregateKind, bool)>) -> bool {
    let mut count_star = false;
    expr.visit(&mut |expr| match expr {
        Expr::CountStar => count_star = true,
        Expr::Function { name, distinct, .. } => {
            if let Some(kind) = name.with_str(classify_aggregate) {
                calls.push((kind, *distinct));
            }
        }
        _ => {}
    });
    count_star
}
