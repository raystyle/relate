//! The morsel pipeline's terminal sink (ADR-0727): the [`MorselSink`]
//! contract every terminal consumer implements (the rows and exists
//! sinks for their entries, the count fold beside this file in
//! `morsel_pipeline_count.rs`, the aggregate and degree-count sinks in
//! their own modules), plus those entries themselves —
//! [`try_morsel_match_rows`] and [`try_morsel_match_exists`].
//! Split from `morsel_pipeline.rs`, which keeps the expansion stages
//! and the runner.

use std::collections::HashSet;

use relate_core::{Error, Result, Value};
use relate_ir::{var_prop_named, Expr};
use relate_names::{NamedToken, PropKeyId};

use super::morsel_agg_types::{chain_variables, resolve_var, VarSlot};
use crate::ctx::ExecCtx;
use crate::exec::chunk::{Chunk, Column};
use crate::exec::kernels::matcher::Chain;
use crate::exec::morsel_pipeline::{MorselChunk, PipelineRunner};
use crate::pattern_walk::{bind_node_stub, bind_rel_stub, CandidateStream};
use crate::row::Row;

pub(crate) fn binding_value(
    ctx: ExecCtx<'_>,
    chunk: &MorselChunk,
    r: usize,
    slot: VarSlot,
) -> Value {
    let graph = ctx.graph;
    // The one chunk-column addressing: `VarSlot::Node(0)` the start,
    // `Node(j + 1)` a hop target, `Rel(j)` a hop rel — the same table
    // the aggregate sinks read, resolved through `resolve_var`.
    match slot {
        VarSlot::Node(slot) => bind_node_stub(graph, chunk.nodes[slot][r]),
        VarSlot::Rel(j) => bind_rel_stub(graph, chunk.rels[j][r]),
    }
}

/// Extract unique named variable bindings in pattern order, each
/// resolved through the one name→slot resolver ([`resolve_var`]) —
/// one walk over the chain's variables (the start, then each hop's
/// rel and target), never the same bind-and-push block per position.
pub(crate) fn named_bindings(chain: &Chain<'_>) -> Vec<(String, VarSlot)> {
    // The one binding table, first occurrence of each name kept — the
    // slot `resolve_var` would answer for it, with no second walk.
    let mut seen = HashSet::new();
    let mut named = Vec::new();
    for (var, slot) in chain_variables(chain) {
        let name = var.to_string();
        if seen.insert(name.clone()) {
            named.push((name, slot));
        }
    }
    named
}

/// Pipeline terminal sink trait for consuming chunks. The cap pair is
/// one contract: `halted()` is `remaining_want()`'s `Some(0)` edge — a
/// sink that no longer wants anything reports `Some(0)`, a sink with
/// no cap at all reports `None`.
pub(crate) trait MorselSink {
    /// The cap contract's `Some(0)` edge, derived — a sink states its
    /// one cap fact in `remaining_want` and never re-spells it here.
    fn halted(&self) -> bool {
        self.remaining_want() == Some(0)
    }

    fn remaining_want(&self) -> Option<usize> {
        None
    }

    /// Fold one surviving chunk. Never called with an empty chunk —
    /// both drivers (the pipeline's terminal stage and the two-hop
    /// intersect) skip one — so no sink re-decides the empty case.
    fn consume(&mut self, ctx: ExecCtx<'_>, chunk: &MorselChunk) -> Result<()>;
}

/// The rows sink's materialization shape, named rather than inferred
/// from an empty column list: count-only rows (the statement binds no
/// variable the rows carry) or the projected columns — each output
/// name beside the chunk binding it reads, never a parallel
/// names/bindings pair; the names split off locally at the one
/// consumer that needs them apart ([`Chunk::from_columns`]).
enum Columns {
    CountOnly,
    Projected(Vec<(String, VarSlot)>),
}

impl Columns {
    /// The one place the shape is decided: no column to bind is the
    /// count-only mode.
    fn of(columns: Vec<(String, VarSlot)>) -> Self {
        if columns.is_empty() {
            Self::CountOnly
        } else {
            Self::Projected(columns)
        }
    }
}

/// The rows sink: the materialization shape, the halt cap, and the
/// emitted rows.
pub(crate) struct RowsSink {
    halt: Option<usize>,
    columns: Columns,
    rows: Vec<Row>,
}

impl MorselSink for RowsSink {
    #[inline]
    fn remaining_want(&self) -> Option<usize> {
        self.halt.map(|want| want.saturating_sub(self.rows.len()))
    }

    fn consume(&mut self, ctx: ExecCtx<'_>, chunk: &MorselChunk) -> Result<()> {
        // The batch's row count under the cap, one spelling for both
        // shapes: the whole chunk, or what the halt still wants of it.
        let take = self.halt.map_or(chunk.len(), |want| {
            want.saturating_sub(self.rows.len()).min(chunk.len())
        });
        match &self.columns {
            Columns::CountOnly => {
                for _ in 0..take {
                    ctx.graph.cancel_tick()?;
                    self.rows.push(Row::new());
                }
            }
            Columns::Projected(columns) => {
                let mut chunk_cols: Vec<Vec<Value>> = vec![Vec::with_capacity(take); columns.len()];
                for r in 0..take {
                    ctx.graph.cancel_tick()?;
                    for (col_idx, (_, slot)) in columns.iter().enumerate() {
                        chunk_cols[col_idx].push(binding_value(ctx, chunk, r, *slot));
                    }
                }
                // The names split at the one consumer that needs them
                // apart, from the one column list.
                let names: Vec<String> = columns.iter().map(|(name, _)| name.clone()).collect();
                let cols: Vec<Column> = chunk_cols.iter().map(|c| Column::from_values(c)).collect();
                self.rows
                    .extend(Chunk::from_columns(&names, cols).to_rows());
            }
        }
        Ok(())
    }
}

/// The existence sink: stops at the first complete binding whose
/// counted property read is non-null (the `count(DISTINCT var.key)`
/// family), or the first complete binding when nothing is counted.
pub(crate) struct ExistsSink {
    counted: Option<(usize, NamedToken<PropKeyId>)>,
    hit: bool,
}

impl MorselSink for ExistsSink {
    #[inline]
    fn remaining_want(&self) -> Option<usize> {
        // The cap contract's `Some(0)` edge: one binding wanted, none
        // left once hit — never `None`, which the contract reserves
        // for an uncapped sink.
        Some(usize::from(!self.hit))
    }

    fn consume(&mut self, ctx: ExecCtx<'_>, chunk: &MorselChunk) -> Result<()> {
        let chunk_len = chunk.len();
        if let Some((slot, key)) = &self.counted {
            for r in 0..chunk_len {
                ctx.graph.cancel_tick()?;
                let node = chunk.nodes[*slot][r];
                if matches!(
                    ctx.graph.node_prop_resolved(node, key),
                    Some(v) if !v.is_null()
                ) {
                    self.hit = true;
                    break;
                }
            }
        } else {
            // A non-empty chunk (the trait contract) holds a complete
            // binding, and nothing is counted: the existence answer.
            self.hit = true;
        }
        Ok(())
    }
}

/// When `proj` is an unordered pass-through of variables bound directly in
/// `chain` (e.g. `WITH p, i` or `WITH p, s`), return `(output_name, VarSlot)`
/// pairs so [`RowsSink`] materializes only the projected columns without
/// intermediate row construction or expression evaluation — each variable
/// resolved through the one name→slot resolver, never a scanned table.
pub(crate) fn direct_projection_bindings(
    chain: &Chain<'_>,
    proj: &crate::exec::sink::SinkProjection<'_>,
) -> Option<Vec<(String, VarSlot)>> {
    let fields = proj.fields();
    if !fields.order.is_empty() {
        return None;
    }
    let mut columns = Vec::with_capacity(fields.items.len());
    for (item, out_name) in proj.item_pairs() {
        let relate_ir::Expr::Variable(var) = &item.expr else {
            return None;
        };
        let slot = resolve_var(chain, var)?;
        columns.push((out_name.to_string(), slot));
    }
    Some(columns)
}

/// Execute a chain contract via the morsel pipeline in rows mode:
/// every complete binding materialized through the projected
/// `columns`, halting at `want` complete bindings when capped. Only
/// complete bindings are counted, so the answer is exactly
/// `min(want, total)` — count-exact by construction, never starved:
/// no intermediate stage is capped, because the first `want` partials
/// can all die downstream.
pub(crate) fn try_morsel_match_rows(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    starts: CandidateStream,
    want: Option<usize>,
    columns: Vec<(String, VarSlot)>,
) -> Result<Vec<Row>> {
    let mut runner = PipelineRunner::new(ctx, chain)?;
    let mut sink = RowsSink {
        halt: want,
        columns: Columns::of(columns),
        rows: Vec::new(),
    };
    runner.execute_stream(&starts, &chain.start, None, &mut sink)?;
    Ok(sink.rows)
}

/// Execute a chain contract in exists mode: `true` at the first
/// complete binding whose counted expression is a non-null property
/// read, or at the first complete binding when nothing is counted.
pub(crate) fn try_morsel_match_exists(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    starts: CandidateStream,
    counted: Option<&Expr>,
) -> Result<bool> {
    let counted_slot = match counted {
        Some(expr) => {
            let (var, key) = var_prop_named(expr)
                .ok_or_else(|| Error::semantic("counted expression must be var.prop"))?;
            let slot = if chain.start.pattern.variable.as_ref() == Some(var) {
                0
            } else {
                let mut found = None;
                for (j, hop) in chain.hops.iter().enumerate() {
                    if hop.target.pattern.variable.as_ref() == Some(var) {
                        found = Some(j + 1);
                        break;
                    }
                }
                found.ok_or_else(|| Error::semantic("counted variable not bound in chain"))?
            };
            Some((slot, key))
        }
        None => None,
    };
    let mut runner = PipelineRunner::new(ctx, chain)?;
    let mut sink = ExistsSink {
        counted: counted_slot,
        hit: false,
    };
    runner.execute_stream(&starts, &chain.start, None, &mut sink)?;
    Ok(sink.hit)
}
