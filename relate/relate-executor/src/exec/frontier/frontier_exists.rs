//! The frontier family's `EXISTS` probe arm: unreachable-target short-circuit,
//! pinned-target / bound-endpoint admission, and early-halt level-synchronous
//! BFS (`run_with_halt` / multi-seed MS-BFS).

use std::collections::HashSet;
use std::ops::ControlFlow;

use relate_core::{NodeId, Result, Value};
use relate_ir::{Expr, MatchMode, PathPattern};

use crate::ctx::ExecCtx;
use crate::eval::{eval, expr_vars, predicate_value_holds};
use crate::metrics::WalkStart;
use crate::row::Row;

use super::super::graph_stats::GraphStats;
use super::super::pushdown::{match_scope, Residual};
use super::super::record_walk_start;
use super::frontier::{self, WalkBudget};
use super::frontier_match::{compile_frontier, BoundaryPair, Consumer, FrontierContract};
use super::frontier_names::names_boundary_only;
use super::frontier_run::{bind_boundary, recorded_run, seeds, single_quantified};
use super::frontier_tables::{Endpoint, FrontierTables};
use super::nfa::Admission;
use super::rearival::RuleBuffers;
use crate::exec::kernels::memo::Memoized;
use crate::exec::kernels::program::{NodePred, NodeTarget};

/// Whether `target`'s static label conjunction is guaranteed to admit zero
/// nodes in `ctx.graph` without scanning or traversing.
///
/// Returns `false` whenever a write overlay is active (uncommitted writes may
/// carry labels absent from the base interner or label index).
pub(super) fn target_statically_empty(ctx: ExecCtx<'_>, target: &NodeTarget<'_>) -> bool {
    if ctx.graph.has_write_overlay() || !target.pattern.labels_serve_by_name() {
        return false;
    }
    let base = ctx.graph.base();
    target.pattern.labels.iter().any(|(label, token)| {
        let id = token.id_or_else(|| label.with_str(|text| base.interned_label_id(text)));
        match id {
            None => true,
            Some(lid) => base.label_count_by_id(lid) == 0,
        }
    })
}

/// The EXISTS arm (ADR-0478 Decision 2's first shape): a witness existence
/// answer — a pair reaching an accepting state is a witness, the target's
/// admission, pinned-target match, boundary-pair constraint, and counted
/// expression deciding which. `Ok(None)` is the decline — the exists probe
/// keeps its seek.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_frontier_exists(
    ctx: ExecCtx<'_>,
    patterns: &[PathPattern],
    row: &Row,
    match_mode: MatchMode,
    conjuncts: &[Expr],
    counted: Option<&Expr>,
    stats: &GraphStats<'_>,
) -> Result<Option<bool>> {
    let Some(pattern) = single_quantified(ctx.graph.base(), patterns) else {
        return Ok(None);
    };
    if let Some(counted) = counted {
        let Some((start, target)) = pattern.boundary_nodes() else {
            return Ok(None);
        };
        let mut vars = HashSet::new();
        expr_vars(counted, &mut vars);
        if !names_boundary_only(&vars, start, target) {
            return Ok(None);
        }
    }
    let contract = match compile_frontier(
        ctx.graph.base(),
        patterns,
        match_mode,
        conjuncts,
        std::slice::from_ref(row),
        Consumer::Exists {
            pair: BoundaryPair::Unconstrained,
        },
        stats,
        ctx.params,
    ) {
        Ok(contract) => contract,
        Err(_) => return Ok(None),
    };
    if target_statically_empty(ctx, &contract.target) {
        return Ok(Some(false));
    }

    let pred = Memoized(&contract.target);
    let target = match contract
        .target
        .pattern
        .variable
        .as_ref()
        .and_then(|name| row.get_name(name))
    {
        None => TargetAdmission::Pred {
            pred,
            prepared: None,
        },
        Some(Value::Node(t)) => {
            let mut prepared = None;
            if !pred.admits(&mut prepared, ctx, t.id)? {
                return Ok(Some(false));
            }
            TargetAdmission::Pinned(t.id)
        }
        // Bound to Null or a non-Node value: prebound node reconciliation fails.
        Some(_) => return Ok(Some(false)),
    };

    let scope = match_scope(ctx.graph, row, std::slice::from_ref(contract.pattern));
    let residual = Residual::complete(conjuncts, &scope);
    let seed_list = seeds(ctx, &contract, row, &residual)?;
    if seed_list.is_empty() {
        return Ok(Some(false));
    }

    record_walk_start(WalkStart::seed_side_forward());
    let pair = contract.consumer.pair();
    // The run's verdict contract (REL8-2951): an in-bounds accepting
    // arrival is a witness outright, the re-arrival rule's per-arrival
    // proofs and their budget never governing the run — the one
    // admission fact the contract resolves
    // ([`FrontierContract::admission`]).
    let admission = contract.admission();
    let mut probe = Arrival {
        ctx,
        entering: row,
        contract: &contract,
        target,
        pair,
        counted,
    };

    // The batch answers pure pair reachability — the pair-witness and
    // walk-native contracts' own semantics — so a rule-governed run
    // never rides it: its verdicts are the re-arrival rule's
    // trail-exact ones, which the batch can neither prove (an
    // undirected self-target's true verdict on a cyclic store rides a
    // closed trail the batch never reports) nor soundly approximate.
    if admission != Admission::Rule
        && seed_list.len() >= 2
        && super::ms_bfs::eligible(&contract, ctx.graph)
    {
        let mut ws = super::ms_bfs::MsBfsWorkspace::new(ctx.graph)?;
        let flow = super::ms_bfs::run_endpoints_batch(
            ctx,
            &contract,
            &mut ws,
            &seed_list,
            |seed_idx, endpoint| {
                let s = seed_list[seed_idx];
                if probe.hits(s, endpoint)? {
                    Ok(ControlFlow::Break(()))
                } else {
                    Ok(ControlFlow::Continue(()))
                }
            },
        )?;
        return Ok(Some(flow.is_break()));
    }

    let mut tables = FrontierTables::new(contract.nfa.states as usize);
    let mut bufs = RuleBuffers::new();
    for seed in seed_list {
        ctx.graph.cancel_tick()?;
        let mut checked = 0usize;
        let mut found = false;
        let outcome = frontier::run_with_halt(
            ctx,
            seed,
            &contract.nfa,
            WalkBudget::standard(),
            admission,
            &mut tables,
            &mut bufs,
            |_parents, endpoints| {
                if probe.first_hit(seed, &endpoints[checked..])? {
                    found = true;
                    return Ok(true);
                }
                checked = endpoints.len();
                Ok(false)
            },
        )?;
        let walked = match recorded_run(outcome) {
            Ok(w) => w,
            Err(_) => return Ok(None),
        };
        if found {
            return Ok(Some(true));
        }
        // Check any endpoints appended by the post-BFS below-min candidate pass.
        if probe.first_hit(seed, &walked.endpoints[checked..])? {
            return Ok(Some(true));
        }
        tables = walked.reclaim();
    }
    Ok(Some(false))
}

/// The arrival target's one admission: the pinned row's own node, or
/// the compiled target's memoized predicate with its prepared slot —
/// the two exclusive modes the probe's target half reads, one typed
/// value instead of a nullable field spread.
enum TargetAdmission<P: NodePred> {
    Pinned(NodeId),
    Pred {
        pred: P,
        prepared: Option<P::Prepared>,
    },
}

impl<P: NodePred> TargetAdmission<P> {
    /// Whether `node` answers the target half: identity against the
    /// pin, or the predicate's own admission.
    fn admits(&mut self, ctx: ExecCtx<'_>, node: NodeId) -> Result<bool> {
        match self {
            TargetAdmission::Pinned(pinned) => Ok(node == *pinned),
            TargetAdmission::Pred { pred, prepared } => pred.admits(prepared, ctx, node),
        }
    }
}

/// The run's arrival probe (REL8-2951): everything an accepting
/// arrival's witness check reads, bound once per evaluation — the
/// evaluation context, the entering row, the contract (its pair
/// conjuncts and the boundary bindings), the target's typed admission
/// ([`TargetAdmission`]), the boundary pair, and the counted
/// expression. The one seam the run's three ask sites — the MS-BFS
/// batch, the level halt, the post-BFS pass — share, so the widened
/// verdict contract threads through as one value instead of a
/// ten-argument list re-spelled at each.
struct Arrival<'a, P: NodePred> {
    ctx: ExecCtx<'a>,
    entering: &'a Row,
    contract: &'a FrontierContract<'a>,
    target: TargetAdmission<P>,
    pair: BoundaryPair,
    counted: Option<&'a Expr>,
}

impl<P: NodePred> Arrival<'_, P> {
    /// Whether one (seed, endpoint) arrival's target half answers: the
    /// typed admission's one spelling ([`TargetAdmission::admits`]) —
    /// then the boundary pair's own comparison, the one spelling either
    /// arm reads, so the pinned/unpinned match above is a target test
    /// only.
    fn admits_target(&mut self, seed: NodeId, endpoint: NodeId) -> Result<bool> {
        let target = self.target.admits(self.ctx, endpoint)?;
        Ok(target && self.pair.admits(seed, endpoint))
    }

    /// The witness gate's one scan: `endpoints` in order, each ticked
    /// and probed — the first hit the answer. The level halt and the
    /// post-BFS pass below differ only in which slice they hand here.
    fn first_hit(&mut self, seed: NodeId, endpoints: &[Endpoint]) -> Result<bool> {
        for ep in endpoints {
            self.ctx.graph.cancel_tick()?;
            if self.hits(seed, ep.node)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether one (seed, endpoint) arrival is a witness: the target
    /// half, the pair-level conjuncts, and the counted expression —
    /// each on the pair check's one row.
    fn hits(&mut self, seed: NodeId, endpoint: NodeId) -> Result<bool> {
        if !self.admits_target(seed, endpoint)? {
            return Ok(false);
        }
        if self.contract.pair_conjuncts.is_empty() && self.counted.is_none() {
            return Ok(true);
        }
        // The pair check's one row: the entering row's own bindings — an
        // outer name a pair-level conjunct reads — plus the boundary pair's
        // full node values, the same complete binding the walker judges the
        // conjunct on.
        let mut row = self.entering.clone();
        bind_boundary(&mut row, self.ctx, self.contract, seed, endpoint);
        for conjunct in &self.contract.pair_conjuncts {
            if !predicate_value_holds(&eval(self.ctx.graph, &row, conjunct, self.ctx.params)?)? {
                return Ok(false);
            }
        }
        let Some(counted) = self.counted else {
            return Ok(true);
        };
        Ok(!eval(self.ctx.graph, &row, counted, self.ctx.params)?.is_null())
    }
}
