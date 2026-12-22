//! Parallel zero-`Row` grouped count fold over WCOJ `Intersect` (morsel-batched).
//!
//! Handles cyclic fixed-length `MATCH` runs followed by a grouped `RETURN`:
//! `RETURN <group_keys_on_one_vertex>, count(*) [ORDER BY ...] [SKIP ...] [LIMIT ...]`.
//!
//! - When the grouping vertex is level 0 (the root candidate), each parallel
//!   morsel worker accumulates its count in a single `u128` register per root
//!   vertex (`WcojSink::PerRootCount`) — zero hash-table lookups and zero
//!   `Row` / `Arc<Node>` allocations during traversal.
//! - When the grouping vertex is a deeper level (`group_level > 0`), each
//!   parallel morsel worker accumulates into a thread-local `HashMap<NodeId, u128>`
//!   (`WcojSink::GroupedByLevel`) and merges across workers.
//! - Group-key properties (`v.prop`, `id(v)`, or `v`) are evaluated once per
//!   distinct `NodeId` with non-zero count, merged into ADR-0463-charged
//!   [`CountedGroups`], and finished via [`finish_grouped_rows`].

use std::collections::{HashMap, HashSet};

use relate_core::{NodeId, Result, Value};
use relate_ir::{var_prop_named, Clause, Expr, PathPattern, Projection};
use relate_names::{NamedToken, PropKeyId, SmallName};
use relate_planner::{FusedWcojRun, WcojPlan};

use crate::ctx::ExecCtx;
use crate::exec::agg_fold::{FoldedResult, FoldedReturn};
use crate::exec::order::order_on_columns;
use crate::exec::profiling::count_neighbor_walks;
use crate::exec::scope::{projection_names, Scope};
use crate::exec::shortcut_common::{
    count_of, finish_grouped_rows, grouped_row, Count, CountedGroups, GroupedPage,
};
use crate::overlay::ExecGraph;
use crate::pattern_walk::bind_node_stub;
use crate::row::Row;
use crate::UsedSet;

use super::csr_intersect::CsrCache;
use super::intersect::{note_wcoj_engaged, CompiledWcoj, WcojReadAccess, WcojSink, WcojState};
use super::wcoj_entry::run_wcoj_parallel_fold;

enum GroupKeySpec {
    Prop(NamedToken<PropKeyId>),
    Id,
    Node,
}

impl GroupKeySpec {
    fn eval(&self, graph: &ExecGraph<'_>, id: NodeId) -> Value {
        match self {
            Self::Prop(key) => graph.node_prop_resolved(id, key).unwrap_or(Value::Null),
            Self::Id => Value::Int(id),
            Self::Node => bind_node_stub(graph, id),
        }
    }
}

struct GroupedWcojShape<'a> {
    items: &'a [Projection],
    count_at: usize,
    group_level: usize,
    keys: Vec<GroupKeySpec>,
    page: GroupedPage<'a>,
}

fn parse_group_key(expr: &Expr, plan: &WcojPlan) -> Option<(usize, GroupKeySpec)> {
    let find_level = |var: &SmallName| {
        plan.vertices
            .iter()
            .position(|v| v.variable.as_ref() == Some(var))
    };
    if let Some((var, key)) = var_prop_named(expr) {
        return find_level(var).map(|lvl| (lvl, GroupKeySpec::Prop(key)));
    }
    if let Expr::Function {
        name,
        distinct: false,
        args,
    } = expr
    {
        if *name == "id" {
            if let [Expr::Variable(var)] = args.as_slice() {
                return find_level(var).map(|lvl| (lvl, GroupKeySpec::Id));
            }
        }
    }
    if let Expr::Variable(var) = expr {
        return find_level(var).map(|lvl| (lvl, GroupKeySpec::Node));
    }
    None
}

fn is_pattern_count(expr: &Expr, patterns: &[&PathPattern]) -> bool {
    match count_of(expr) {
        Some(Count::Star) => true,
        Some(Count::Of(var)) => patterns.iter().any(|p| {
            p.nodes.iter().any(|n| n.variable.as_ref() == Some(var))
                || p.rels.iter().any(|r| r.variable.as_ref() == Some(var))
        }),
        None => false,
    }
}

fn match_grouped_return<'a>(
    clause: &'a Clause,
    patterns: &[&PathPattern],
    plan: &WcojPlan,
) -> Option<GroupedWcojShape<'a>> {
    let Clause::Return {
        distinct: false,
        group_by: None,
        items,
        order,
        skip,
        limit,
    } = clause
    else {
        return None;
    };
    if items.len() < 2 {
        return None;
    }
    let mut counts = items
        .iter()
        .enumerate()
        .filter(|(_, p)| is_pattern_count(&p.expr, patterns))
        .map(|(i, _)| i);
    let count_at = counts.next()?;
    if counts.next().is_some() {
        return None;
    }
    let mut group_level: Option<usize> = None;
    let mut keys = Vec::with_capacity(items.len() - 1);
    for (i, item) in items.iter().enumerate() {
        if i == count_at {
            continue;
        }
        let (lvl, spec) = parse_group_key(&item.expr, plan)?;
        match group_level {
            None => group_level = Some(lvl),
            Some(prev) if prev != lvl => return None,
            Some(_) => {}
        }
        keys.push(spec);
    }
    let group_level = group_level?;
    let group_var = plan.vertices[group_level].variable.as_ref()?;
    let page_order = order_on_columns(order, items, group_var)?;
    Some(GroupedWcojShape {
        items,
        count_at,
        group_level,
        keys,
        page: GroupedPage {
            order: page_order,
            skip: skip.as_ref(),
            limit: limit.as_ref(),
        },
    })
}

const NODE_COUNT_ENTRY_BYTES: u64 = std::mem::size_of::<(NodeId, u128)>() as u64;
const HASH_COUNT_ENTRY_BYTES: u64 = 32;

fn run_per_root_chunks<'a>(
    ctx: ExecCtx<'a>,
    program: &CompiledWcoj<'a>,
    residual_scope: HashSet<String>,
    for_each_chunk: impl FnOnce(&mut dyn FnMut(&[NodeId]) -> Result<()>) -> Result<()>,
) -> Result<Vec<(NodeId, u128)>> {
    let n_verts = program.levels.len();
    let n_edges = program.edge_vars.len();
    let prepared_bytecodes = program.prepare_bytecodes(ctx)?;
    let cache = CsrCache::new(ctx.graph)?;
    let mut counts: Vec<(NodeId, u128)> = Vec::new();
    let mut retained = ctx.graph.retain_bytes(0)?;
    let mut charged_len: usize = 0;
    let store_reads = {
        let mut state = WcojState {
            ctx,
            program,
            prepared_bytecodes,
            cache,
            seen_scratch: UsedSet::default(),
            bound_nodes: vec![0; n_verts],
            bound_rels: vec![0; n_edges],
            used_rels: Vec::with_capacity(n_edges),
            residual_scope,
            sink: WcojSink::PerRootCount {
                counts: &mut counts,
                current: 0,
            },
        };
        for_each_chunk(&mut |chunk| {
            let access = WcojReadAccess::for_chunk(ctx.graph, state.program);
            state.run_chunk(chunk, access)?;
            if let WcojSink::PerRootCount { counts, .. } = &state.sink {
                let added = counts.len().saturating_sub(charged_len);
                if added > 0 {
                    retained.add_bytes(
                        ctx.graph,
                        (added as u64).saturating_mul(NODE_COUNT_ENTRY_BYTES),
                    )?;
                    charged_len = counts.len();
                }
            }
            Ok(())
        })?;
        state.cache.store_reads
    };
    count_neighbor_walks(store_reads);
    Ok(counts)
}

fn run_grouped_level_chunks<'a>(
    ctx: ExecCtx<'a>,
    program: &CompiledWcoj<'a>,
    residual_scope: HashSet<String>,
    group_level: usize,
    for_each_chunk: impl FnOnce(&mut dyn FnMut(&[NodeId]) -> Result<()>) -> Result<()>,
) -> Result<HashMap<NodeId, u128>> {
    let n_verts = program.levels.len();
    let n_edges = program.edge_vars.len();
    let prepared_bytecodes = program.prepare_bytecodes(ctx)?;
    let cache = CsrCache::new(ctx.graph)?;
    let mut counts: HashMap<NodeId, u128> = HashMap::new();
    let mut retained = ctx.graph.retain_bytes(0)?;
    let mut charged_len: usize = 0;
    let store_reads = {
        let mut state = WcojState {
            ctx,
            program,
            prepared_bytecodes,
            cache,
            seen_scratch: UsedSet::default(),
            bound_nodes: vec![0; n_verts],
            bound_rels: vec![0; n_edges],
            used_rels: Vec::with_capacity(n_edges),
            residual_scope,
            sink: WcojSink::GroupedByLevel {
                group_level,
                counts: &mut counts,
            },
        };
        for_each_chunk(&mut |chunk| {
            let access = WcojReadAccess::for_chunk(ctx.graph, state.program);
            state.run_chunk(chunk, access)?;
            if let WcojSink::GroupedByLevel { counts, .. } = &state.sink {
                let added = counts.len().saturating_sub(charged_len);
                if added > 0 {
                    retained.add_bytes(
                        ctx.graph,
                        (added as u64).saturating_mul(HASH_COUNT_ENTRY_BYTES),
                    )?;
                    charged_len = counts.len();
                }
            }
            Ok(())
        })?;
        state.cache.store_reads
    };
    count_neighbor_walks(store_reads);
    Ok(counts)
}

/// Try to fold a fused WCOJ run followed by a grouped `RETURN <keys>, count(*)`
/// using parallel morsel batching and zero-`Row` guarded counting.
pub(super) fn try_fold_wcoj_grouped(
    ctx: ExecCtx<'_>,
    entering: &Row,
    clauses: &[Clause],
    run: &FusedWcojRun<'_>,
    plan: &WcojPlan,
    scope: Scope<'_>,
) -> Result<Option<FoldedReturn>> {
    let k = run.clause_count;
    if clauses.len() != k + 1 {
        return Ok(None);
    }
    let Some(shape) = match_grouped_return(&clauses[k], &run.patterns, plan) else {
        return Ok(None);
    };
    let Some(program) = CompiledWcoj::compile(ctx, &run.patterns, &run.where_clauses, plan)? else {
        return Ok(None);
    };
    if !program.residual_conjuncts.is_empty() {
        return Ok(None);
    }

    note_wcoj_engaged();

    let mut retained = ctx.graph.retain_bytes(0)?;
    let mut node_counts: Vec<(NodeId, u128)> = if shape.group_level == 0 {
        run_wcoj_parallel_fold(
            ctx,
            entering,
            run,
            &program,
            Vec::<(NodeId, u128)>::new(),
            |worker_ctx, prog, scope, feed| run_per_root_chunks(worker_ctx, prog, scope, feed),
            |acc, part| {
                retained.add_bytes(
                    ctx.graph,
                    (part.len() as u64).saturating_mul(NODE_COUNT_ENTRY_BYTES),
                )?;
                acc.extend(part);
                Ok(())
            },
        )?
    } else {
        let group_level = shape.group_level;
        run_wcoj_parallel_fold(
            ctx,
            entering,
            run,
            &program,
            HashMap::<NodeId, u128>::new(),
            |worker_ctx, prog, scope, feed| {
                run_grouped_level_chunks(worker_ctx, prog, scope, group_level, feed)
            },
            |acc, part| {
                let before = acc.len();
                for (nid, c) in part {
                    let e = acc.entry(nid).or_insert(0);
                    *e = e.saturating_add(c);
                }
                let added = acc.len().saturating_sub(before);
                if added > 0 {
                    retained.add_bytes(
                        ctx.graph,
                        (added as u64).saturating_mul(HASH_COUNT_ENTRY_BYTES),
                    )?;
                }
                Ok(())
            },
        )?
        .into_iter()
        .collect()
    };

    // Canonical node-id order so grouped row emission is independent of
    // parallel worker scheduling and HashMap iteration order.
    node_counts.sort_unstable_by_key(|&(nid, _)| nid);

    let mut groups = CountedGroups::new();
    let mut total_matched: u64 = 0;
    for (nid, count) in node_counts {
        let count_u64 = u64::try_from(count).unwrap_or(u64::MAX);
        total_matched = total_matched.saturating_add(count_u64);
        let key_vals: Vec<Value> = shape
            .keys
            .iter()
            .map(|spec| spec.eval(ctx.graph, nid))
            .collect();
        groups.add(ctx.graph, &mut retained, key_vals, count_u64)?;
    }

    let names = projection_names(shape.items);
    let count_at = shape.count_at;
    let grouped = groups.into_rows(ctx.graph, &mut retained, |keys, count| {
        grouped_row(&names, count_at, keys, count)
    })?;
    let result = finish_grouped_rows(ctx, clauses, shape.items, shape.page, grouped, scope)?;
    Ok(Some(FoldedReturn {
        result: FoldedResult::Returned(result),
        rows: Vec::new(),
        consumed_after: k,
        matched_rows: Some(total_matched),
        operator: None,
    }))
}
