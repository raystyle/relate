//! Opt-in fixed-seed budgeted walk sampler for high-uncertainty patterns
//! (`RELATE_PLAN_SAMPLE_BUDGET`, ADR-0889).
//!
//! When a pattern orientation carries high hop-degree skew (`uncertainty >= 10.0`)
//! and the caller has opted into plan-time sampling, this module runs a bounded,
//! deterministic wander-join / Horvitz–Thompson work probe from the chosen
//! endpoint, spending at most `budget` index/adjacency lookups.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;

use relate_core::{NodeId, Result, Value};
use relate_ir::{Direction, Expr, NodePattern, PathPattern};
use relate_names::TokenResolver;

use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::pattern_walk::node_candidate_stream;
use crate::row::Row;
use crate::store::RelTypes;

use super::candidates::node_ok;

/// Fixed deterministic seed (`"RELATESM"` in ASCII) so plan choices are
/// reproducible across runs.
const SAMPLE_SEED: u64 = 0x5245_4C41_5445_534D;

/// Maximum start candidates pulled before running random walks so multi-hop
/// probes keep lookup budget for downstream hops.
const MAX_START_SAMPLES: usize = 64;

/// Deterministic SplitMix64 PRNG (zero external dependencies).
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, upper: NonZeroUsize) -> usize {
        (self.next_u64() as usize) % upper.get()
    }
}

/// Lookup budget counter shared across start admission and hop probing.
struct SampleBudget(usize);

impl SampleBudget {
    fn remaining(&self) -> usize {
        self.0
    }

    fn is_exhausted(&self) -> bool {
        self.0 == 0
    }

    fn spend(&mut self) -> bool {
        if self.0 == 0 {
            false
        } else {
            self.0 -= 1;
            true
        }
    }
}

struct CompiledHop<'a> {
    dir: Direction,
    types: RelTypes,
    next_node: &'a NodePattern,
}

fn compile_hops<'a>(graph: &Graph, path: &'a PathPattern, reverse: bool) -> Vec<CompiledHop<'a>> {
    let mut hops: Vec<CompiledHop<'a>> = path
        .rels
        .iter()
        .enumerate()
        .map(|(i, rel)| CompiledHop {
            dir: if reverse {
                rel.direction.flip()
            } else {
                rel.direction
            },
            types: graph.rel_types_of(rel, |name, tok| {
                tok.id_or_else(|| graph.resolve_rel_type(name).id())
            }),
            next_node: if reverse {
                &path.nodes[i]
            } else {
                &path.nodes[i + 1]
            },
        })
        .collect();
    if reverse {
        hops.reverse();
    }
    hops
}

struct StartSample {
    admitted: Vec<NodeId>,
    scanned: usize,
    est_stream_len: usize,
}

fn admit_starts(
    exec_graph: &ExecGraph<'_>,
    start_node: &NodePattern,
    seed_row: &Row,
    params: &BTreeMap<String, Value>,
    owned_conjuncts: &[Expr],
    budget: &mut SampleBudget,
) -> Option<StartSample> {
    let stream =
        node_candidate_stream(exec_graph, start_node, seed_row, params, owned_conjuncts).ok()?;
    let est_stream_len = super::parallel_budget::stream_estimated_len(&stream, exec_graph);
    let start_cap = MAX_START_SAMPLES.min(budget.remaining().max(1));
    let mut admitted = Vec::with_capacity(start_cap);
    let mut scanned = 0usize;

    stream
        .for_each_batch(exec_graph, start_cap, |batch| {
            for &id in batch {
                if admitted.len() >= start_cap || !budget.spend() {
                    return Ok(ControlFlow::Break(()));
                }
                scanned += 1;
                if node_ok(exec_graph, id, start_node, seed_row, params)? {
                    admitted.push(id);
                }
            }
            Ok(ControlFlow::Continue(()))
        })
        .ok()?;
    Some(StartSample {
        admitted,
        scanned,
        est_stream_len,
    })
}

struct SampleCtx<'a> {
    graph: &'a Graph,
    exec_graph: ExecGraph<'a>,
    ts: u64,
    seed_row: Row,
    params: &'a BTreeMap<String, Value>,
}

fn walk_work_sample(
    ctx: &SampleCtx<'_>,
    hops: &[CompiledHop<'_>],
    admitted: &[NodeId],
    reverse: bool,
    budget: &mut SampleBudget,
) -> Option<(u128, u128)> {
    let mut rng = SplitMix64::new(SAMPLE_SEED ^ u64::from(reverse));
    let mut total_sample_work: u128 = 0;
    let mut walked_starts: u128 = 0;

    for &start_id in admitted {
        if budget.is_exhausted() {
            break;
        }
        walked_starts += 1;
        let mut cur = start_id;
        let mut mult: u128 = 1;
        let mut start_work: u128 = 1;

        for (hop_idx, hop) in hops.iter().enumerate() {
            if !budget.spend() {
                break;
            }
            let deg = ctx.graph.typed_adj_len(cur, hop.dir, &hop.types);
            start_work = start_work.saturating_add(mult.saturating_mul(deg as u128));
            let Some(nz_deg) = NonZeroUsize::new(deg) else {
                break;
            };
            if hop_idx + 1 == hops.len() || budget.is_exhausted() {
                break;
            }
            // Bound random-neighbor walk depth by remaining budget so each
            // adjacency step is accounted for (O(1) budget per step).
            let max_pick =
                NonZeroUsize::new(nz_deg.get().min(budget.remaining())).unwrap_or(nz_deg);
            let pick = rng.next_usize(max_pick);
            let mut seen = 0usize;
            let mut chosen: Option<NodeId> = None;
            let _ = ctx.graph.try_for_each_hop_resolved_at(
                cur,
                hop.dir,
                ctx.ts,
                &hop.types,
                |_, peer| {
                    if !budget.spend() {
                        return Err(());
                    }
                    if seen == pick {
                        chosen = Some(peer);
                        return Err(());
                    }
                    seen += 1;
                    Ok(())
                },
            );
            let Some(next_id) = chosen else {
                break;
            };
            let ok: Result<bool> = node_ok(
                &ctx.exec_graph,
                next_id,
                hop.next_node,
                &ctx.seed_row,
                ctx.params,
            );
            if !ok.ok()? {
                break;
            }
            mult = mult.saturating_mul(deg as u128);
            cur = next_id;
        }
        total_sample_work = total_sample_work.saturating_add(start_work);
    }

    (walked_starts > 0).then_some((total_sample_work, walked_starts))
}

/// Estimate cumulative traversal work for one orientation of `path` using at
/// most `budget` index/adjacency lookups on `graph`.
///
/// Returns `None` when `path` is not a fixed-length chain, when `budget == 0`,
/// or when candidate/probe evaluation errors or declines.
pub(crate) fn sample_walk_work(
    graph: &Graph,
    params: &BTreeMap<String, Value>,
    path: &PathPattern,
    reverse: bool,
    where_conjuncts: &[&Expr],
    budget: usize,
) -> Option<u128> {
    if budget == 0
        || path.needs_gpm()
        || path.rels.is_empty()
        || path.nodes.len() != path.rels.len() + 1
        || !path.all_rels_plain_single()
    {
        return None;
    }

    let ctx = SampleCtx {
        graph,
        exec_graph: ExecGraph::read(graph),
        ts: graph.commit_ts(),
        seed_row: Row::default(),
        params,
    };
    let owned_conjuncts: Vec<Expr> = where_conjuncts.iter().map(|e| (*e).clone()).collect();
    let start_node = if reverse {
        path.nodes.last()?
    } else {
        path.nodes.first()?
    };
    let hops = compile_hops(graph, path, reverse);
    let mut budget = SampleBudget(budget);

    let starts = admit_starts(
        &ctx.exec_graph,
        start_node,
        &ctx.seed_row,
        ctx.params,
        &owned_conjuncts,
        &mut budget,
    )?;
    if starts.scanned == 0 {
        return Some(0);
    }
    if starts.admitted.is_empty() {
        return Some(starts.est_stream_len.max(starts.scanned) as u128);
    }

    let total_admitted_est = if starts.scanned >= starts.est_stream_len {
        starts.admitted.len() as u128
    } else {
        ((starts.est_stream_len as u128).saturating_mul(starts.admitted.len() as u128)
            / (starts.scanned as u128))
            .max(starts.admitted.len() as u128)
    };

    let (total_sample_work, walked_starts) =
        walk_work_sample(&ctx, &hops, &starts.admitted, reverse, &mut budget)?;
    let scaled = total_admitted_est.saturating_mul(total_sample_work) / walked_starts;
    Some(scaled.max(total_admitted_est))
}
