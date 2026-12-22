//! ADR-0468's first live operator chain: label scan, filter, and
//! projection as batch operators over [`Chunk`], engaged for scan-shaped
//! `MATCH` clauses (LABS-359 — the substrate's first consumer).
//!
//! The engagement gate ([`compile`]) is deliberately conservative: a
//! single unpatterned node over the one unbound seed row, a static label
//! conjunction, and `WHERE` conjuncts over the scan variable (single-property
//! null/comparison fast paths or single-node boolean bytecode, ADR-0720). Anything
//! it cannot prove it declines, and the dispatcher runs today's per-row
//! `match_clause` unchanged — same plan, same rows, so the openCypher TCK
//! is the net either way.
//!
//! The chain, pull-based inside the clause (ADR-0468's discipline):
//!
//! - the **scan operator** resolves candidates through the one existing
//!   funnel ([`node_candidates_for_want`] / [`node_candidate_stream`], so index
//!   seeks, the PROFILE node-read counter, and the seek-phase stamp all keep
//!   working) and builds one [`Chunk`] per [`CHUNK_ROWS`] batch: one scratch
//!   column per property the conjuncts read, encoded by the type layer's one
//!   encoder (no node-binding column is materialized in the chunk);
//! - the **filter operator** walks the compiled conjuncts over the chunk,
//!   one column at a time, consulting the null bitmap before every
//!   comparison (a null operand makes the comparison null — Cypher's
//!   three-valued logic, exactly what [`binary_pure`] computes for a null
//!   operand — and a `WHERE` keeps only `true`). It keeps a selection
//!   vector, so a row an earlier conjunct dropped never reaches a later
//!   one — the per-row short-circuit `residual_ok` keeps, lazily
//!   including the bound's own evaluation;
//! - the **consumer** takes the surviving [`NodeId`]s directly: either
//!   building `Row::from_names` with [`bind_node_stub`] per batch (for
//!   materialized or `RowFold` consumers) or folding directly into a zero-hop
//!   aggregate table without constructing `Row`s or `Arc<Node>`s at all. The
//!   scratch property columns are dropped at the end of each batch.
//!
//! Zone maps on batches (LABS-645, ADR-0468 layer 2): every column's
//! construction derives its zone — null-presence, and for the typed
//! kinds the min/max over the non-null values — and the filter consults
//! it before walking a conjunct's rows. The metadata is DERIVED from the
//! batch's contents, never estimated: a skip decision must be a provable
//! implication of the predicate and the min/max ([`zone_proves_no_match`]
//! states each rule), because a wrong zone map is a correctness bug, not
//! a missed optimization. The skip IS the correct result — a conjunct
//! that provably holds for no value makes the survivor set empty — and
//! the skipped evaluation is counted (the `count_zone_skip` counter,
//! PROFILEd per clause as `zone_skips`). Two
//! boundaries, stated once: the zone is consulted only when a predicate
//! exists (a predicate-free path never reads it), and there are no bloom
//! filters — build+probe costs more than a plain small-batch scan (the
//! literature-anchored call, ADR-0468 layer 2). Top-K boundary pushdown
//! (an ORDER BY limit cut against a future sort's zone) is deliberately
//! NOT here: it needs the ORDER BY plumbing, and the extension point is
//! this filter's conjunct loop — a top-K bound is one more provable
//! no-match decision over the same zone facts.
//!
//! One ordering caveat, stated once here: the per-row path evaluates a
//! row's whole conjunct list before moving to the next row, while the
//! filter walks one conjunct across the batch. Both stop at the first
//! error, so a clause that errors errors either way — but a pathological
//! `WHERE` whose *first* conjunct errors on a late row and whose *second*
//! errors on an early one can surface the other conjunct's message. Every
//! other behavior — rows kept, rows dropped, nulls, error timing against
//! an empty survivor set — is the per-row path's, by construction.

use std::cmp::Ordering;

use relate_core::{CancelToken, NodeId, Result, Value};
use relate_ir::{
    is_pred_op, var_prop_named, BinaryOp, Expr, MatchMode, NodePattern, PathPattern, UnaryOp,
};
use relate_names::{NamedToken, PropKeyId, SmallName};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{NodeBytecode, SelectionMask};
use crate::eval::ValueScope;
use crate::eval::{binary_pure, eval};
use crate::metrics::WalkStart;
use crate::overlay::ExecGraph;
use crate::pattern_walk::{
    bind_node_stub, node_candidate_stream, node_candidates_for_want, pattern_match_props,
};
use crate::row::{Row, RowNames};

use super::candidates::{node_labels_ok, node_props_ok};
use super::chunk::{Chunk, Column, ColumnZone, CHUNK_ROWS};
use super::ladder_facts::MatchClauseInputs;
use super::parallel::BatchSource;
use super::pushdown::flatten_and_owned;
use super::scope::{carry_scope_bindings, seed_is_scope_only};

/// A single-candidate batch (e.g. a unique index point read) skips columnar
/// `Chunk` construction and evaluates predicates directly on the `NodeId`
/// (eliminating `Vec<Vec<Value>>`, `Vec<Column>`, and `Vec<String>` scratch
/// allocations), while multi-candidate batches keep `ColumnZone` zone-skipping.
const SMALL_BATCH_LIMIT: usize = 1;

/// Lazily evaluated scope-invariant `node.properties` entries for one batch run.
/// Evaluated at most once on the first candidate that passes label/visibility
/// checks, matching `node_ok`'s error timing on empty candidate sets.
struct LazyNodeProps {
    evaluated: std::cell::OnceCell<Vec<(NamedToken<PropKeyId>, Value)>>,
}

impl LazyNodeProps {
    fn new() -> Self {
        Self {
            evaluated: std::cell::OnceCell::new(),
        }
    }

    fn admit(
        &self,
        graph: &ExecGraph<'_>,
        id: NodeId,
        np: &NodePattern,
        seed: &Row,
        params: &std::collections::BTreeMap<String, Value>,
    ) -> Result<bool> {
        if !node_labels_ok(graph, id, np, seed, params)? {
            return Ok(false);
        }
        let want: &[(NamedToken<PropKeyId>, Value)] = match self.evaluated.get() {
            Some(w) => w.as_slice(),
            None if np.properties.is_none() => return Ok(true),
            None => {
                let w = pattern_match_props(
                    graph,
                    seed,
                    np.properties.as_ref(),
                    &np.prop_keys,
                    params,
                )?;
                let _ = self.evaluated.set(w);
                self.evaluated.get().map_or(&[][..], Vec::as_slice)
            }
        };
        Ok(node_props_ok(graph, id, np, seed, want))
    }
}

/// Filter one non-empty admitted batch of candidate [`NodeId`]s through `plan`
/// into `surviving`, enforcing cancellation and test scan-accounting in one place.
fn filter_batch(
    ctx: ExecCtx<'_>,
    seed: &Row,
    plan: &BatchPlan<'_>,
    batch: &[NodeId],
    surviving: &mut Vec<NodeId>,
) -> Result<()> {
    surviving.clear();
    ctx.graph.cancel_tick()?;
    #[cfg(test)]
    batch_scanned(batch.len());
    if plan.preds.is_empty() {
        surviving.extend_from_slice(batch);
    } else if batch.len() <= SMALL_BATCH_LIMIT {
        filter_small_batch(ctx, seed, plan, batch, surviving)?;
    } else {
        let chunk = scan_chunk(ctx.graph, plan, batch);
        let indices = filter_chunk(ctx, seed, plan, &chunk, batch)?;
        surviving.extend(indices.into_iter().map(|idx| batch[idx]));
    }
    Ok(())
}

/// Direct per-candidate filter for tiny batches (`batch.len() <= SMALL_BATCH_LIMIT`),
/// avoiding `Chunk`/`Column`/`Vec<String>` scratch allocations on indexed point reads.
fn filter_small_batch(
    ctx: ExecCtx<'_>,
    seed: &Row,
    plan: &BatchPlan<'_>,
    batch: &[NodeId],
    surviving: &mut Vec<NodeId>,
) -> Result<()> {
    let ExecCtx { graph, params, .. } = ctx;
    let mut active: Vec<usize> = (0..batch.len()).collect();
    for pred in &plan.preds {
        if active.is_empty() {
            break;
        }
        match pred {
            BatchPred::Null { slot, is_null } => {
                let key = &plan.keys[*slot];
                active.retain(|&idx| {
                    let is_n = graph
                        .node_prop_resolved(batch[idx], key)
                        .is_none_or(|v| v.is_null());
                    is_n == *is_null
                });
            }
            BatchPred::Cmp { slot, op, bound } => {
                let bound_value = eval(graph, seed, bound, params)?;
                if bound_value.is_null() {
                    active.clear();
                    continue;
                }
                let key = &plan.keys[*slot];
                let mut kept = Vec::with_capacity(active.len());
                for idx in active {
                    if let Some(val) = graph.node_prop_resolved(batch[idx], key) {
                        if !val.is_null()
                            && binary_pure(graph.cancel_token(), *op, val, bound_value.clone())?
                                .truthy()
                                == Some(true)
                        {
                            kept.push(idx);
                        }
                    }
                }
                active = kept;
            }
            BatchPred::Bytecode(code) => {
                active = apply_bytecode(ctx, code, batch, active)?;
            }
        }
    }
    surviving.extend(active.into_iter().map(|idx| batch[idx]));
    Ok(())
}

/// Bounded-output tracker for the batch chain's plain `SKIP+LIMIT` cap.
struct Want {
    cap: Option<usize>,
    emitted: usize,
}

impl Want {
    fn new(cap: Option<usize>) -> Self {
        Self { cap, emitted: 0 }
    }

    fn remaining(&self) -> Option<usize> {
        self.cap.map(|w| w.saturating_sub(self.emitted))
    }

    fn met(&self) -> bool {
        self.cap.is_some_and(|w| self.emitted >= w)
    }

    fn take(&mut self, available: usize) -> usize {
        let n = self
            .remaining()
            .map_or(available, |left| available.min(left));
        self.emitted += n;
        n
    }
}

/// Run one scan-shaped `MATCH` clause as the batch chain, or decline it.
///
/// `Ok(false)` is the decline: the shape is not scan-shaped (or a test
/// hook forced the per-row path), and the caller runs its per-row
/// `match_clause` unchanged. `Ok(true)` means the chain engaged and
/// delivered every surviving batch's boundary `Row`s to `on_rows` in scan
/// order.
///
/// `want` is the plain cap's `SKIP+LIMIT` (LABS-1452), `Some` only when
/// the clause's suffix is a plain `RETURN`/`WITH … LIMIT` the cap gate
/// proved cannot reorder or drop rows (`match_cap::plain_limit_cap`):
/// the chain then emits the first `want` kept rows in scan order and
/// reads no node past the chunk that produced them. `None` is the
/// unbounded chain.
pub(super) fn try_scan_filter_batch_into(
    ctx: ExecCtx<'_>,
    rows: &[Row],
    clause: MatchClauseInputs<'_>,
    want: Option<usize>,
    mut on_rows: impl FnMut(Vec<Row>) -> Result<std::ops::ControlFlow<()>>,
) -> Result<bool> {
    // LABS-359 test hook: force the decline so a differential test can
    // pin the per-row path's answer on a shape the chain would take.
    #[cfg(test)]
    if batch_disabled() {
        return Ok(false);
    }
    let conjuncts = clause
        .where_clause
        .map(flatten_and_owned)
        .unwrap_or_default();
    let Some(plan) = compile(
        rows,
        clause.optional,
        clause.match_mode,
        clause.patterns,
        &conjuncts,
        ctx.value_scope(),
    ) else {
        return Ok(false);
    };
    let [seed] = rows else {
        return Ok(false);
    };
    #[cfg(test)]
    batch_engaged();
    let ExecCtx { graph, params, .. } = ctx;
    // The walk-start fact (LABS-369) the per-row path records per walk:
    // this clause's only walk starts at the pattern's only element,
    // forward, the un-optimised default — recorded once, the way the
    // single driving row records it once.
    super::record_walk_start(WalkStart::seed_side_forward());
    // LABS-1452: the plain cap's want bounds the output, so the chain stops
    // once that many kept rows exist; no cap is `None` and the chain runs
    // to the end, as before. The test hook below stands the pushdown down
    // so a differential can compare it against the unbounded chain.
    #[cfg(test)]
    let want = if pushdown_disabled() { None } else { want };
    let seek_conjuncts = seek_conjuncts_for(plan.node, &conjuncts);
    let candidates =
        node_candidates_for_want(graph, plan.node, seed, params, &seek_conjuncts, want)?;
    let mut candidates = candidates.into_iter();
    let mut want = Want::new(want);
    let props = LazyNodeProps::new();
    let mut batch: Vec<NodeId> = Vec::new();
    let mut surviving: Vec<NodeId> = Vec::new();
    let row_names = RowNames::new(std::slice::from_ref(&plan.var));
    while !want.met() {
        let size = plan.batch_size(want.remaining());
        batch.clear();
        while batch.len() < size {
            let Some(id) = candidates.next() else { break };
            if props.admit(graph, id, plan.node, seed, params)? {
                batch.push(id);
            }
        }
        if batch.is_empty() {
            break;
        }
        filter_batch(ctx, seed, &plan, &batch, &mut surviving)?;
        let take = want.take(surviving.len());
        let mut chunk_rows: Vec<Row> = Vec::with_capacity(take);
        for &id in &surviving[..take] {
            chunk_rows.push(Row::from_names(&row_names, vec![bind_node_stub(graph, id)]));
        }
        // The one carry spelling, unguarded: an empty seed row makes the
        // carry's own row loop a no-op, so a branch around it changes no
        // answer — and would invite a fourth copy of the policy.
        carry_scope_bindings(&mut chunk_rows, seed);
        if !chunk_rows.is_empty() && on_rows(chunk_rows)?.is_break() {
            break;
        }
    }
    Ok(true)
}

/// Admitted 0-hop scan/filter batch plan ready to stream surviving [`NodeId`]
/// batches into a consumer without materializing `Row`s or `Arc<Node>`s
/// (ADR-0468 batch chain, REL8-3252).
pub(super) struct ZeroHopBatchPlan<'a> {
    ctx: ExecCtx<'a>,
    plan: BatchPlan<'a>,
    seed: &'a Row,
    conjuncts: &'a [Expr],
}

/// Admit a scan-shaped 0-hop `path` for ADR-0468's batch scan/filter chain.
/// Callers allocate downstream state only after this returns `Some`.
pub(super) fn prepare_zero_hop_batch<'a>(
    ctx: ExecCtx<'a>,
    rows: &'a [Row],
    path: &'a PathPattern,
    conjuncts: &'a [Expr],
) -> Option<ZeroHopBatchPlan<'a>> {
    #[cfg(test)]
    if batch_disabled() {
        return None;
    }
    let plan = compile(
        rows,
        false,
        MatchMode::DifferentRelationships,
        std::slice::from_ref(path),
        conjuncts,
        ctx.value_scope(),
    )?;
    let [seed] = rows else {
        return None;
    };
    Some(ZeroHopBatchPlan {
        ctx,
        plan,
        seed,
        conjuncts,
    })
}

impl ZeroHopBatchPlan<'_> {
    /// Run a single-candidate indexed point read without allocating chunk
    /// scratch buffers.
    fn run_single_candidate(
        &self,
        id: NodeId,
        props: &LazyNodeProps,
        on_survivors: &mut impl FnMut(&[NodeId]) -> Result<()>,
    ) -> Result<()> {
        let ExecCtx { graph, params, .. } = self.ctx;
        if props.admit(graph, id, self.plan.node, self.seed, params)? {
            let single = [id];
            if self.plan.preds.is_empty() {
                graph.cancel_tick()?;
                #[cfg(test)]
                batch_scanned(1);
                on_survivors(&single)?;
            } else {
                let mut surviving = Vec::with_capacity(1);
                filter_batch(self.ctx, self.seed, &self.plan, &single, &mut surviving)?;
                if !surviving.is_empty() {
                    on_survivors(&surviving)?;
                }
            }
        }
        Ok(())
    }

    /// Stream surviving [`NodeId`] batches into `on_survivors`, preserving
    /// `ColumnZone` zone-skipping and `cancel_tick` accounting.
    pub(super) fn run(self, mut on_survivors: impl FnMut(&[NodeId]) -> Result<()>) -> Result<()> {
        #[cfg(test)]
        batch_engaged();
        super::record_walk_start(WalkStart::seed_side_forward());

        let ExecCtx { graph, params, .. } = self.ctx;
        let seek_conjuncts = seek_conjuncts_for(self.plan.node, self.conjuncts);
        let stream =
            node_candidate_stream(graph, self.plan.node, self.seed, params, &seek_conjuncts)?;
        let props = LazyNodeProps::new();
        if let crate::pattern_walk::CandidateStream::Ids(ids) = &stream {
            if let [id] = ids.as_slice() {
                return self.run_single_candidate(*id, &props, &mut on_survivors);
            }
        }
        let mut batch: Vec<NodeId> = Vec::with_capacity(CHUNK_ROWS);
        let mut surviving: Vec<NodeId> = Vec::with_capacity(CHUNK_ROWS);

        let mut flush = |batch: &mut Vec<NodeId>| -> Result<()> {
            if batch.is_empty() {
                return Ok(());
            }
            filter_batch(self.ctx, self.seed, &self.plan, batch, &mut surviving)?;
            batch.clear();
            if !surviving.is_empty() {
                on_survivors(&surviving)?;
            }
            Ok(())
        };

        BatchSource::Serial(&stream).for_each_batch(graph, |raw| {
            for &id in raw {
                if props.admit(graph, id, self.plan.node, self.seed, params)? {
                    batch.push(id);
                    if batch.len() == CHUNK_ROWS {
                        flush(&mut batch)?;
                    }
                }
            }
            Ok(())
        })?;
        flush(&mut batch)?;
        Ok(())
    }
}

/// Borrow `conjuncts` directly when the node has no inline `WHERE`, or combine
/// both into an owned list when `node.where_clause` is present so candidate
/// seeks see inline predicates too.
fn seek_conjuncts_for<'a>(
    node: &NodePattern,
    conjuncts: &'a [Expr],
) -> std::borrow::Cow<'a, [Expr]> {
    match node.where_clause.as_ref() {
        None => std::borrow::Cow::Borrowed(conjuncts),
        Some(inline) => {
            let mut out = conjuncts.to_vec();
            out.extend(flatten_and_owned(inline));
            std::borrow::Cow::Owned(out)
        }
    }
}

/// The compiled engagement: the scan's subject, the binding variable's
/// name, the scratch property columns, and the filter's predicates —
/// everything the chain needs at run time, derived once here.
struct BatchPlan<'a> {
    /// The lone node pattern — the scan operator's subject (its label
    /// conjunction drives [`node_candidates_for_want`] and [`node_ok`]).
    node: &'a NodePattern,
    /// The variable the pattern binds.
    var: String,
    /// Distinct properties read by [`BatchPred`] (indexed 0-based by each
    /// predicate's `slot`).
    keys: Vec<NamedToken<PropKeyId>>,
    /// The compiled `WHERE` conjuncts, in evaluation order.
    preds: Vec<BatchPred>,
}

impl BatchPlan<'_> {
    /// How many admitted candidates the next chunk takes. A chunk is
    /// [`CHUNK_ROWS`] wide, narrowed to the rows still wanted when no
    /// predicate can drop one (every admitted candidate then survives, so
    /// a `LIMIT 1` reads one node, not a chunk of them).
    fn batch_size(&self, remaining_want: Option<usize>) -> usize {
        debug_assert!(
            remaining_want != Some(0),
            "the loop guard keeps a want unmet"
        );
        match remaining_want {
            Some(left) if self.preds.is_empty() => left.min(CHUNK_ROWS),
            _ => CHUNK_ROWS,
        }
    }
}

/// One `WHERE` conjunct in the filter operator's vocabulary. `slot` is the
/// 0-based index into [`BatchPlan::keys`] (the scratch chunk column the
/// predicate reads).
enum BatchPred {
    /// `<var>.<key> <op> <bound>`: the column compared against a
    /// row-invariant bound. The bound is evaluated lazily, once per
    /// chunk, at this conjunct's turn — the timing the per-row
    /// short-circuit keeps (an earlier conjunct that empties the batch
    /// never pays for it).
    Cmp {
        slot: usize,
        op: BinaryOp,
        bound: Expr,
    },
    /// `<var>.<key> IS [NOT] NULL` — answered from the column's null
    /// bitmap alone; no value is decoded and nothing can error.
    Null { slot: usize, is_null: bool },
    /// General single-node predicate program compiled to bytecode (ADR-0720).
    Bytecode(NodeBytecode),
}

/// The engagement gate. Every condition is a proof, not a heuristic: the
/// driving table is exactly the one unbound seed row (the statement's
/// first clause, a `NEXT` stage's unit seed), the pattern is one node
/// with no traversal and no GPM-only feature, and every flattened `WHERE`
/// conjunct compiles. A mid-pipeline clause — bindings carried, multiple
/// driving rows, an `OPTIONAL`, a traversal — keeps today's path.
fn compile<'a>(
    rows: &[Row],
    optional: bool,
    match_mode: MatchMode,
    patterns: &'a [PathPattern],
    conjuncts: &[Expr],
    scope: ValueScope<'_>,
) -> Option<BatchPlan<'a>> {
    if rows.len() != 1 || !seed_is_scope_only(&rows[0], scope) {
        return None;
    }
    if optional || match_mode != MatchMode::DifferentRelationships {
        return None;
    }
    let [path] = patterns else {
        return None;
    };
    if path.needs_gpm()
        || path.is_shortest_path_function
        || path.has_path_name()
        || !path.rels.is_empty()
        || path.nodes.len() != 1
    {
        return None;
    }
    let node = &path.nodes[0];
    let var = node.variable.as_ref()?;
    // The scope-constant form of the collision test ([`ValueScope::binds`]):
    // the seed row was proven to hold nothing but the scope's constants,
    // so the variable colliding with a row binding is it being a VALUE
    // binding — never a second, hand-rolled test against the row.
    if scope.binds(var) {
        return None;
    }
    if !node.labels_serve_by_name() {
        return None;
    }
    if let Some(props) = node.properties.as_ref() {
        if !scope.bound_invariant(props) {
            return None;
        }
    }
    let mut plan = BatchPlan {
        node,
        var: var.to_string(),
        keys: Vec::new(),
        preds: Vec::new(),
    };
    if let Some(inline) = node.where_clause.as_ref() {
        for conjunct in flatten_and_owned(inline) {
            plan.preds
                .push(compile_pred(&conjunct, var, &mut plan.keys, scope)?);
        }
    }
    for conjunct in conjuncts {
        plan.preds
            .push(compile_pred(conjunct, var, &mut plan.keys, scope)?);
    }
    Some(plan)
}

/// Whether `<prop> <op> <bound>` is a string test the bytecode's string
/// column gather answers on the record bytes: `=` and `<>` against a string
/// literal, `STARTS WITH` against a literal or a parameter (its bound is a
/// string whenever it holds).
fn gathers_strings(op: BinaryOp, bound: &Expr) -> bool {
    matches!(
        (op, bound),
        (
            BinaryOp::Eq | BinaryOp::Neq | BinaryOp::StartsWith,
            Expr::String(_)
        ) | (BinaryOp::StartsWith, Expr::Parameter(_))
    )
}

/// Compile one conjunct, appending any new scratch key to `keys`.
///
/// Single-property `Null` and row-invariant `Cmp` compile to their fast-path
/// variants. All other single-node boolean predicates (`OR`, `NOT`, mirrored
/// comparisons, two-property comparisons) compile to [`BatchPred::Bytecode`]
/// (ADR-0720). `None` declines the whole clause when bytecode compilation
/// declines (e.g. functions over the row, cross-variable predicates).
fn compile_pred(
    expr: &Expr,
    var: &SmallName,
    keys: &mut Vec<NamedToken<PropKeyId>>,
    scope: ValueScope<'_>,
) -> Option<BatchPred> {
    /// The chunk slot a predicate's key reads: an already-seen key keeps
    /// its column, a new one claims the next scratch slot.
    fn slot_of(key: NamedToken<PropKeyId>, keys: &mut Vec<NamedToken<PropKeyId>>) -> usize {
        // Compare by written name: one token per name within a plan.
        match keys.iter().position(|(name, _)| *name == key.0) {
            Some(index) => index,
            None => {
                let index = keys.len();
                keys.push(key);
                index
            }
        }
    }
    // The predicate as one bytecode program over the node: the string-test
    // route and the general fallback below compile it the same way.
    let bytecode_pred = || {
        NodeBytecode::compile_entries_and_exprs_in_scope(
            Some(var),
            std::iter::empty(),
            std::slice::from_ref(expr),
            scope,
        )
        .map(BatchPred::Bytecode)
    };
    match expr {
        Expr::Unary {
            op: op @ (UnaryOp::IsNull | UnaryOp::IsNotNull),
            expr: inner,
        } => {
            if let Some((v, key)) = var_prop_named(inner) {
                if v == var {
                    return Some(BatchPred::Null {
                        slot: slot_of(key, keys),
                        is_null: *op == UnaryOp::IsNull,
                    });
                }
            }
        }
        Expr::Binary { op, left, right } if is_pred_op(*op) => {
            if let Some((v, key)) = var_prop_named(left) {
                // A string test reads the property off the record in place
                // (the bytecode's string column gather) instead of
                // materializing an owned string per row into a chunk column.
                // The route is decided by the predicate's shape alone: the
                // bytecode answers it or the clause declines, never a silent
                // second kind for the same shape.
                if v == var && gathers_strings(*op, right) {
                    return bytecode_pred();
                }
                if v == var && scope.admits_bound(right, var) {
                    return Some(BatchPred::Cmp {
                        slot: slot_of(key, keys),
                        op: *op,
                        bound: (**right).clone(),
                    });
                }
            }
        }
        _ => {}
    }
    bytecode_pred()
}

/// The scan operator: one chunk over a batch of admitted candidates —
/// one scratch column per predicate key, read through the store's canonical
/// property accessor without materializing `Arc<Node>` bindings (REL8-3252).
fn scan_chunk(graph: &ExecGraph<'_>, plan: &BatchPlan<'_>, batch: &[NodeId]) -> Chunk {
    let mut scratch: Vec<Vec<Value>> = plan
        .keys
        .iter()
        .map(|_| Vec::with_capacity(batch.len()))
        .collect();
    for &id in batch {
        for (key, column) in plan.keys.iter().zip(&mut scratch) {
            column.push(graph.node_prop_resolved(id, key).unwrap_or(Value::Null));
        }
    }
    let names: Vec<String> = plan.keys.iter().map(|(name, _)| name.to_string()).collect();
    let columns: Vec<Column> = scratch.iter().map(|c| Column::from_values(c)).collect();
    Chunk::from_columns(&names, columns)
}

/// The filter operator: the chunk's surviving rows, as a selection
/// vector in row order. Each conjunct walks its column once — the zone
/// check first (LABS-645), then the rows; a row the conjunct drops is
/// gone before the next conjunct runs.
fn filter_chunk(
    ctx: ExecCtx<'_>,
    seed: &Row,
    plan: &BatchPlan<'_>,
    chunk: &Chunk,
    batch: &[NodeId],
) -> Result<Vec<usize>> {
    let ExecCtx { graph, params, .. } = ctx;
    let mut survivors: Vec<usize> = (0..batch.len()).collect();
    for pred in &plan.preds {
        if survivors.is_empty() {
            break;
        }
        match pred {
            BatchPred::Null { slot, is_null } => {
                survivors = apply_null(chunk.column(*slot), *is_null, survivors);
            }
            BatchPred::Cmp { slot, op, bound } => {
                let bound_value = eval(graph, seed, bound, params)?;
                if bound_value.is_null() {
                    // A null bound makes every comparison null, and a
                    // `WHERE` drops null — every row goes, here, without
                    // evaluating anything else.
                    survivors.clear();
                    continue;
                }
                survivors = apply_cmp(
                    graph.cancel_token(),
                    chunk.column(*slot),
                    *op,
                    &bound_value,
                    survivors,
                )?;
            }
            BatchPred::Bytecode(code) => {
                survivors = apply_bytecode(ctx, code, batch, survivors)?;
            }
        }
    }
    Ok(survivors)
}

/// The zone skip's one decision (LABS-645): whether `op` against `bound`
/// provably cannot hold for any non-null value of a column whose zone is
/// `zone`. Every answer is an implication of the engine's own comparison
/// semantics — the zone's bounds are `Value`s of the column's kind, so
/// [`binary`] and [`Value::compare`] decide over them exactly as the row
/// loop decides over the column's values, and a typed column's single
/// kind makes comparability uniform across its slots:
///
/// - the ordering operators are monotone over the totally ordered kind,
///   so `<`/`<=` hold for some value iff they hold at the minimum,
///   `>`/`>=` at the maximum; an incomparable pair (cross-kind) is null
///   for every slot uniformly, and a null comparison drops;
/// - `=` holds for some value iff the bound lies within the bounds — the
///   kind is totally ordered, so a bound outside them equals no value,
///   and cross-kind equality is false, so it holds for no value either;
/// - `<>` holds for no value only when both bounds fail it, which pins
///   every value between them to the bound.
///
/// `Ok(false)` for the ops the zone cannot speak to (`IN`, the string
/// predicates, `=~`) and for every column without bounds (the fallback,
/// a NaN-bearing Float buffer, no non-null value) — no facts, no skip,
/// never an estimate.
fn zone_proves_no_match(op: BinaryOp, zone: &ColumnZone, bound: &Value) -> Result<bool> {
    let Some((min, max)) = zone.min_max() else {
        return Ok(false);
    };
    // The zone bounds are the constant-time ordering and equality
    // comparisons only — `=~` (and every string predicate) takes the
    // `_ => false` arm above before a bound is evaluated, so no poll is
    // needed here: nothing this fn can run costs more than a compare.
    Ok(match op {
        BinaryOp::Lt | BinaryOp::Lte => {
            binary_pure(None, op, min.clone(), bound.clone())?.truthy() != Some(true)
        }
        BinaryOp::Gt | BinaryOp::Gte => {
            binary_pure(None, op, max.clone(), bound.clone())?.truthy() != Some(true)
        }
        BinaryOp::Eq => {
            !(min.compare(bound).is_some_and(|o| o != Ordering::Greater)
                && max.compare(bound).is_some_and(|o| o != Ordering::Less))
        }
        BinaryOp::Neq => {
            binary_pure(None, op, min.clone(), bound.clone())?.truthy() != Some(true)
                && binary_pure(None, op, max.clone(), bound.clone())?.truthy() != Some(true)
        }
        _ => false,
    })
}

/// One `Cmp` conjunct's pass over the survivor set (LABS-645: the zone
/// check first). The zone describes the WHOLE chunk's column — an
/// over-approximation once an earlier conjunct selected rows — so a skip
/// stays a proof and a non-skip falls through to the row loop.
fn apply_cmp(
    cancel: Option<&CancelToken>,
    column: &Column,
    op: BinaryOp,
    bound: &Value,
    survivors: Vec<usize>,
) -> Result<Vec<usize>> {
    if zone_proves_no_match(op, column.zone(), bound)? {
        // The skip IS the correct result: the conjunct holds for no
        // non-null value in the column, so the survivor set is empty and
        // this conjunct's row walk for the chunk never runs.
        super::count_zone_skip();
        return Ok(Vec::new());
    }
    let mut kept = Vec::with_capacity(survivors.len());
    for row in survivors {
        // The null bitmap first: a null property makes the comparison
        // null (three-valued), which the `WHERE` drops — the shortcut is
        // `binary`'s own null arm.
        if column.is_null(row) {
            continue;
        }
        let value = column.value_at(row);
        // The handle threads the one regex poll (ADR-0763) into this row
        // walk: a `=~` conjunct's match is a bounded backtracking
        // attempt, and the survivor loop cannot wait for the batch's own
        // cadence to observe a cancellation.
        if binary_pure(cancel, op, value, bound.clone())?.truthy() == Some(true) {
            kept.push(row);
        }
    }
    Ok(kept)
}

/// One `IS [NOT] NULL` conjunct's pass over the survivor set (LABS-645:
/// the zone's null-presence fact answers the `IS NULL` direction — no
/// null slot anywhere in the column means no row can satisfy it).
fn apply_null(column: &Column, is_null: bool, survivors: Vec<usize>) -> Vec<usize> {
    if is_null && !column.zone().null_present() {
        // See `apply_cmp`: the provable no-match skip is the correct
        // empty result.
        super::count_zone_skip();
        return Vec::new();
    }
    survivors
        .into_iter()
        .filter(|&row| column.is_null(row) == is_null)
        .collect()
}

/// One general bytecode predicate's pass over the survivor set (ADR-0720, ADR-0726).
fn apply_bytecode(
    ctx: ExecCtx<'_>,
    code: &NodeBytecode,
    batch: &[NodeId],
    survivors: Vec<usize>,
) -> Result<Vec<usize>> {
    let mut prepared = code.prepare(ctx)?;
    let mut mask = SelectionMask::empty();
    for &idx in &survivors {
        mask.set(idx);
    }
    prepared.eval_batch(ctx, batch, &mut mask)?;
    let mut kept = Vec::with_capacity(mask.count_ones(batch.len()));
    for idx in survivors {
        if mask.is_set(idx) {
            kept.push(idx);
        }
    }
    Ok(kept)
}

#[cfg(test)]
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    /// LABS-359 test hook: force the decline, so a differential test can
    /// pin the per-row path's answer on a shape the chain would take.
    static BATCH_DISABLED: Cell<bool> = const { Cell::new(false) };
    /// LABS-359 test counter: how many clauses the chain took since the
    /// last take.
    static BATCH_ENGAGED: Cell<u32> = const { Cell::new(0) };
    /// LABS-1452 test hook: stand the plain cap's pushdown down, so the
    /// chain runs unbounded and a differential can pin the pushed run
    /// against it.
    static PUSHDOWN_DISABLED: Cell<bool> = const { Cell::new(false) };
    /// LABS-1452 test counter: how many admitted nodes the chain scanned
    /// into chunks since the last take.
    static BATCH_SCANNED: Cell<usize> = const { Cell::new(0) };
}

/// Whether the test hook stood the pushdown down.
#[cfg(test)]
fn pushdown_disabled() -> bool {
    PUSHDOWN_DISABLED.with(Cell::get)
}

/// Count `n` scanned nodes.
#[cfg(test)]
fn batch_scanned(n: usize) {
    BATCH_SCANNED.with(|c| c.set(c.get() + n));
}

/// LABS-1452 test helper: run `f` with the cap pushdown off (the chain
/// still engages, unbounded), restoring the flag on the way out.
#[cfg(test)]
pub(crate) fn with_pushdown_disabled<R>(f: impl FnOnce() -> R) -> R {
    super::test_support::with_flag_disabled(&PUSHDOWN_DISABLED, f)
}

/// LABS-1452 test helper: drain the scanned-node counter.
#[cfg(test)]
pub(crate) fn take_batch_scanned() -> usize {
    BATCH_SCANNED.with(|c| c.replace(0))
}

/// Whether the test hook forced the per-row path.
#[cfg(test)]
fn batch_disabled() -> bool {
    BATCH_DISABLED.with(Cell::get)
}

/// Count one engagement.
#[cfg(test)]
fn batch_engaged() {
    BATCH_ENGAGED.with(|c| c.set(c.get() + 1));
}

/// LABS-359 test helper: run `f` with the batch chain forced off (the
/// per-row path), restoring the flag afterwards — including on unwind,
/// so a panicking assertion inside the closure cannot leave the chain
/// disabled for every later test on the thread (the shared guard).
#[cfg(test)]
pub(crate) fn with_batch_disabled<R>(f: impl FnOnce() -> R) -> R {
    super::test_support::with_flag_disabled(&BATCH_DISABLED, f)
}

/// LABS-359 test helper: drain the engagement counter (0 = the per-row
/// path took every scan-shaped clause since the last take).
#[cfg(test)]
pub(crate) fn take_batch_engagements() -> u32 {
    BATCH_ENGAGED.with(|c| c.replace(0))
}

#[cfg(test)]
#[path = "batch_zone_tests.rs"]
mod tests;
