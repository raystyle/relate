//! Parallel 0-hop grouped & multi-aggregate `MorselAgg` fold (`REL8-3026`).
//!
//! Answers 0-hop `MATCH (u:Label) [WHERE ...] RETURN/WITH <keys>, <aggs>` —
//! including arbitrary read-only key/aggregate expressions such as
//! `u.gender`, `substring(u.registration, 0, 4)`, `count(*)`, `sum(u.x)`,
//! `avg(u.x)`, `min(u.x)`, and `max(u.x)` — by partitioning [`CandidateStream`]
//! morsels across read-only MVCC workers via [`super::parallel::run_stream_parallel`],
//! filtering batches through `NodeBytecode` (`PreparedNodeFilter`, ADR-0720)
//! when compilable, accumulating into per-worker `TableStorage` tables with
//! strict `RetainedTotal` + `WorkspaceCharge` accounting, and merging on the
//! coordinator via [`AggAccum::merge_from`].

use std::collections::BTreeMap;

use indexmap::map::Entry;
use indexmap::IndexMap;

use relate_core::tokens::{WorkspaceCharge, CHARGE_QUANTUM_BYTES};
use relate_core::{NodeId, Result, Value};
use relate_ir::{classify_aggregate, var_prop_named, AggregateKind, Expr, PathPattern};
use relate_names::{NamedToken, PropKeyId, SmallName};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::BATCH_ROWS;
use crate::eval::{
    char_range, eval, is_agg_expr, named_call, substring_call, Aggregate, Extreme, SumAcc,
};
use crate::group_key::GroupKey;
use crate::overlay::{ExecGraph, RetainedTotal, SeatShape};
use crate::pattern_walk::bind_node_stub;
use crate::row::Row;
use crate::store::{utf8_char_range, StrBlock, StrRef, ValueRef, STR_BLOCK};

use super::agg_fold::{finish_folded_rows, FoldOutput, FoldedReturn, Rank};
use super::morsel_agg::sync_group_charge;
use super::morsel_agg_types::{push_finished_group_rows, AggAccum, SingleScalarIndex};
use super::morsel_zero_hop_kit::{ParallelZeroHop, ZeroHopMatch};
use super::parallel::{self, BatchSource};

/// One 0-hop operand shared by grouping keys and aggregate arguments.
enum ZeroHopOperand<'a> {
    Star,
    Node,
    /// Bare `id(var)` call on the scanned node variable: evaluated directly
    /// from `NodeId` without materializing `Arc<Node>` or a `Row` (REL8-3252).
    NodeId,
    Prop(NamedToken<PropKeyId>),
    /// `substring(var.prop, start[, length])` with non-negative integer
    /// literals: the guarded fold slices the record's string in place and
    /// probes the group index by the slice. `expr` is the same call for the
    /// general evaluator.
    Substring {
        prop: NamedToken<PropKeyId>,
        start: usize,
        /// `None` for the two-argument spelling (to the end of the text).
        len: Option<usize>,
        expr: &'a Expr,
    },
    Expr(&'a Expr),
}

impl ZeroHopOperand<'_> {
    fn prop_token(&self) -> Option<&NamedToken<PropKeyId>> {
        match self {
            Self::Prop(p) => Some(p),
            _ => None,
        }
    }

    fn needs_row(&self) -> bool {
        matches!(self, Self::Expr(_) | Self::Substring { .. })
    }
}

struct ZeroHopAgg<'a> {
    kind: AggregateKind,
    operand: ZeroHopOperand<'a>,
}

impl ZeroHopAgg<'_> {
    fn new_accum(&self) -> AggAccum {
        match self.kind {
            AggregateKind::Count if matches!(self.operand, ZeroHopOperand::Star) => {
                AggAccum::CountStar(0)
            }
            AggregateKind::Count => AggAccum::Count(0),
            AggregateKind::Sum => AggAccum::Sum {
                acc: SumAcc::new(Aggregate::Sum),
                distinct: None,
            },
            AggregateKind::Avg => AggAccum::Avg {
                acc: SumAcc::new(Aggregate::Avg),
                distinct: None,
            },
            AggregateKind::Min => AggAccum::Extreme {
                kind: Extreme::Min,
                best: None,
            },
            AggregateKind::Max => AggAccum::Extreme {
                kind: Extreme::Max,
                best: None,
            },
            _ => unreachable!("classify_zero_hop_agg only admits Count/Sum/Avg/Min/Max"),
        }
    }
}

fn classify_operand<'a>(expr: &'a Expr, var: Option<&SmallName>) -> ZeroHopOperand<'a> {
    if let Some(v) = var {
        if let Expr::Variable(name) = expr {
            if name == v {
                return ZeroHopOperand::Node;
            }
        }
        if relate_ir::id_call_variable(expr) == Some(v) {
            return ZeroHopOperand::NodeId;
        }
        if let Some((owner, prop)) = var_prop_named(expr) {
            if owner == v {
                return ZeroHopOperand::Prop(prop);
            }
        }
        if let Some((prop, start, len)) = literal_substring(expr, v) {
            return ZeroHopOperand::Substring {
                prop,
                start,
                len,
                expr,
            };
        }
    }
    ZeroHopOperand::Expr(expr)
}

/// `substring(var.prop, start[, length])` over `var` with integer literal
/// bounds the builtin accepts (`0..=i32::MAX`); anything else is the
/// general evaluator's, including its range errors.
fn literal_substring(
    expr: &Expr,
    var: &SmallName,
) -> Option<(NamedToken<PropKeyId>, usize, Option<usize>)> {
    let args = named_call(expr, "substring", 3).or_else(|| named_call(expr, "substring", 2))?;
    let (owner, prop) = var_prop_named(&args[0])?;
    let bound = |e: &Expr| match e {
        Expr::Int(n) if (0..=i64::from(i32::MAX)).contains(n) => usize::try_from(*n).ok(),
        _ => None,
    };
    let start = bound(&args[1])?;
    let len = match args.get(2) {
        Some(e) => Some(bound(e)?),
        None => None,
    };
    (owner == var).then_some((prop, start, len))
}

fn classify_zero_hop_agg<'a>(expr: &'a Expr, var: Option<&SmallName>) -> Option<ZeroHopAgg<'a>> {
    match expr {
        Expr::CountStar => Some(ZeroHopAgg {
            kind: AggregateKind::Count,
            operand: ZeroHopOperand::Star,
        }),
        Expr::Function {
            name,
            args,
            distinct,
        } => {
            if *distinct || args.len() != 1 {
                return None;
            }
            let kind = name.with_str(classify_aggregate)?;
            if !matches!(
                kind,
                AggregateKind::Count
                    | AggregateKind::Sum
                    | AggregateKind::Avg
                    | AggregateKind::Min
                    | AggregateKind::Max
            ) {
                return None;
            }
            let arg = &args[0];
            if is_agg_expr(arg) {
                return None;
            }
            let operand = classify_operand(arg, var);
            // Non-count aggregates over a bare node variable decline to the
            // general evaluator's typed error path.
            if kind != AggregateKind::Count && matches!(operand, ZeroHopOperand::Node) {
                return None;
            }
            // `id(n)` is never null for any matched node, so `count(id(n))`
            // counts every surviving row directly without evaluating a Value.
            let operand =
                if kind == AggregateKind::Count && matches!(operand, ZeroHopOperand::NodeId) {
                    ZeroHopOperand::Star
                } else {
                    operand
                };
            Some(ZeroHopAgg { kind, operand })
        }
        _ => None,
    }
}

enum TableStorage {
    Ungrouped(Vec<AggAccum>),
    Grouped {
        groups: IndexMap<Vec<GroupKey>, (Vec<Value>, Vec<AggAccum>)>,
        scalar_idx: Option<SingleScalarIndex>,
    },
}

enum TableGroups {
    Ungrouped(std::option::IntoIter<(Vec<Value>, Vec<AggAccum>)>),
    Grouped(indexmap::map::IntoValues<Vec<GroupKey>, (Vec<Value>, Vec<AggAccum>)>),
}

impl Iterator for TableGroups {
    type Item = (Vec<Value>, Vec<AggAccum>);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Ungrouped(it) => it.next(),
            Self::Grouped(it) => it.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Ungrouped(it) => it.size_hint(),
            Self::Grouped(it) => it.size_hint(),
        }
    }
}

impl TableStorage {
    fn into_group_rows(self) -> TableGroups {
        match self {
            Self::Ungrouped(accs) => TableGroups::Ungrouped(Some((Vec::new(), accs)).into_iter()),
            Self::Grouped { groups, .. } => TableGroups::Grouped(groups.into_values()),
        }
    }
}

struct PartialTable {
    storage: TableStorage,
    retained: RetainedTotal,
    charge: WorkspaceCharge,
    /// The rows that survived the node filter: what PROFILE reports as the
    /// `MATCH`'s rows when this fold answers it (#1580). Merged across lanes.
    matched: u64,
}

impl PartialTable {
    fn new(
        graph: &ExecGraph<'_>,
        keys: &[ZeroHopOperand<'_>],
        aggs: &[ZeroHopAgg<'_>],
    ) -> Result<Self> {
        let mut retained = graph.retain_bytes(0)?;
        let storage = if !keys.is_empty() {
            TableStorage::Grouped {
                groups: IndexMap::new(),
                scalar_idx: (keys.len() == 1).then(SingleScalarIndex::default),
            }
        } else {
            retained.add_group_landing(graph, 0, &[], 0, SeatShape::of::<AggAccum>(aggs.len()))?;
            TableStorage::Ungrouped(aggs.iter().map(ZeroHopAgg::new_accum).collect())
        };
        let charge = WorkspaceCharge::retain_with(|| retained.total())?;
        Ok(Self {
            storage,
            retained,
            charge,
            matched: 0,
        })
    }

    fn merge_from(&mut self, graph: &ExecGraph<'_>, agg_count: usize, other: Self) -> Result<()> {
        let Self {
            storage: other_storage,
            charge,
            matched,
            ..
        } = other;
        self.matched = self.matched.saturating_add(matched);
        match (&mut self.storage, other_storage) {
            (TableStorage::Ungrouped(dst), TableStorage::Ungrouped(src)) => {
                for (a, b) in dst.iter_mut().zip(src) {
                    a.merge_from(b, &mut self.retained, graph)?;
                }
            }
            (
                TableStorage::Grouped { groups: dst, .. },
                TableStorage::Grouped { groups: src, .. },
            ) => {
                for (group_keys, (key_vals, src_accs)) in src {
                    let map_slots = dst.len();
                    match dst.entry(group_keys) {
                        Entry::Occupied(mut entry) => {
                            let (_, dst_accs) = entry.get_mut();
                            for (a, b) in dst_accs.iter_mut().zip(src_accs) {
                                a.merge_from(b, &mut self.retained, graph)?;
                            }
                        }
                        Entry::Vacant(entry) => {
                            self.retained.add_group_landing(
                                graph,
                                map_slots,
                                entry.key(),
                                key_vals.len(),
                                SeatShape::of::<AggAccum>(agg_count),
                            )?;
                            for acc in &src_accs {
                                acc.charge_moved_payload(&mut self.retained, graph)?;
                            }
                            entry.insert((key_vals, src_accs));
                        }
                    }
                }
            }
            _ => unreachable!("worker and coordinator PartialTable shapes always match"),
        }
        drop(charge);
        sync_group_charge(&self.retained, &mut self.charge)?;
        Ok(())
    }
}

struct WorkerScratch {
    key_bufs: Vec<Option<Vec<Option<Value>>>>,
    agg_bufs: Vec<Option<Vec<Option<Value>>>>,
    key_vals: Vec<Value>,
    group_keys: Vec<GroupKey>,
    row: Row,
    needs_row: bool,
    _charge: WorkspaceCharge,
}

impl WorkerScratch {
    fn byte_size(keys: &[ZeroHopOperand<'_>], aggs: &[ZeroHopAgg<'_>]) -> u64 {
        let prop_bufs = keys.iter().filter(|k| k.prop_token().is_some()).count()
            + aggs
                .iter()
                .filter(|a| a.operand.prop_token().is_some())
                .count();
        (BATCH_ROWS * std::mem::size_of::<NodeId>()) as u64
            + (prop_bufs as u64) * crate::workspace::value_buffer_bytes(BATCH_ROWS)
            + crate::workspace::value_buffer_bytes(keys.len())
            + (keys.len() * std::mem::size_of::<GroupKey>()) as u64
    }

    fn new(keys: &[ZeroHopOperand<'_>], aggs: &[ZeroHopAgg<'_>], entering: &Row) -> Result<Self> {
        let buf_bytes = Self::byte_size(keys, aggs);
        let _charge = WorkspaceCharge::retain(buf_bytes)?;
        let needs_row = keys.iter().any(ZeroHopOperand::needs_row)
            || aggs.iter().any(|a| a.operand.needs_row());
        Ok(Self {
            key_bufs: vec![None; keys.len()],
            agg_bufs: vec![None; aggs.len()],
            key_vals: Vec::with_capacity(keys.len()),
            group_keys: Vec::with_capacity(keys.len()),
            row: if needs_row {
                entering.clone()
            } else {
                Row::new()
            },
            needs_row,
            _charge,
        })
    }

    fn key_buf(&mut self, idx: usize) -> &mut [Option<Value>] {
        self.key_bufs[idx]
            .get_or_insert_with(|| vec![None; BATCH_ROWS])
            .as_mut_slice()
    }

    fn agg_buf(&mut self, idx: usize) -> &mut [Option<Value>] {
        self.agg_bufs[idx]
            .get_or_insert_with(|| vec![None; BATCH_ROWS])
            .as_mut_slice()
    }
}

#[inline]
fn slot_for_borrowed_single<'t>(
    graph: &ExecGraph<'_>,
    val: &Value,
    aggs: &[ZeroHopAgg<'_>],
    scratch: &mut WorkerScratch,
    storage: &'t mut TableStorage,
    retained: &mut RetainedTotal,
) -> Result<&'t mut [AggAccum]> {
    match storage {
        TableStorage::Ungrouped(accs) => Ok(accs.as_mut_slice()),
        TableStorage::Grouped { groups, scalar_idx } => {
            if let Some(sidx) = scalar_idx.as_ref() {
                if let Some(idx) = sidx.get(val) {
                    return Ok(groups[idx].1.as_mut_slice());
                }
            }
            scratch.group_keys.clear();
            scratch.group_keys.push(GroupKey::new(val));
            if let Some(idx) = groups.get_index_of(scratch.group_keys.as_slice()) {
                if let Some(sidx) = scalar_idx.as_mut() {
                    sidx.insert(val, idx);
                }
                return Ok(groups[idx].1.as_mut_slice());
            }
            let map_slots = groups.len();
            let gk = std::mem::replace(&mut scratch.group_keys, Vec::with_capacity(1));
            retained.add_group_landing(
                graph,
                map_slots,
                &gk,
                1,
                SeatShape::of::<AggAccum>(aggs.len()),
            )?;
            let kv = vec![val.clone()];
            let new_accs: Vec<AggAccum> = aggs.iter().map(ZeroHopAgg::new_accum).collect();
            let (idx, _) = groups.insert_full(gk, (kv, new_accs));
            if let Some(sidx) = scalar_idx.as_mut() {
                sidx.insert(val, idx);
            }
            Ok(groups[idx].1.as_mut_slice())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn slot_for_row<'t>(
    graph: &ExecGraph<'_>,
    params: &BTreeMap<String, Value>,
    id: NodeId,
    row_idx: usize,
    keys: &[ZeroHopOperand<'_>],
    aggs: &[ZeroHopAgg<'_>],
    scratch: &mut WorkerScratch,
    storage: &'t mut TableStorage,
    retained: &mut RetainedTotal,
) -> Result<&'t mut [AggAccum]> {
    match storage {
        TableStorage::Ungrouped(accs) => Ok(accs.as_mut_slice()),
        TableStorage::Grouped { groups, scalar_idx } => {
            scratch.key_vals.clear();
            scratch.group_keys.clear();
            for (k_idx, key) in keys.iter().enumerate() {
                let val = match key {
                    ZeroHopOperand::Node => bind_node_stub(graph, id),
                    ZeroHopOperand::NodeId => Value::Int(id),
                    ZeroHopOperand::Prop(_) => scratch.key_buf(k_idx)[row_idx]
                        .take()
                        .unwrap_or(Value::Null),
                    ZeroHopOperand::Expr(expr) | ZeroHopOperand::Substring { expr, .. } => {
                        eval(graph, &scratch.row, expr, params)?
                    }
                    ZeroHopOperand::Star => unreachable!("keys never hold Star"),
                };
                scratch.key_vals.push(val);
            }
            if keys.len() == 1 {
                if let Some(sidx) = scalar_idx.as_ref() {
                    if let Some(idx) = sidx.get(&scratch.key_vals[0]) {
                        return Ok(groups[idx].1.as_mut_slice());
                    }
                }
            }
            for val in &scratch.key_vals {
                scratch.group_keys.push(GroupKey::new(val));
            }
            if let Some(idx) = groups.get_index_of(scratch.group_keys.as_slice()) {
                if keys.len() == 1 {
                    if let Some(sidx) = scalar_idx.as_mut() {
                        sidx.insert(&scratch.key_vals[0], idx);
                    }
                }
                return Ok(groups[idx].1.as_mut_slice());
            }
            let map_slots = groups.len();
            let gk = std::mem::replace(&mut scratch.group_keys, Vec::with_capacity(keys.len()));
            retained.add_group_landing(
                graph,
                map_slots,
                &gk,
                scratch.key_vals.len(),
                SeatShape::of::<AggAccum>(aggs.len()),
            )?;
            let kv = std::mem::replace(&mut scratch.key_vals, Vec::with_capacity(keys.len()));
            let new_accs: Vec<AggAccum> = aggs.iter().map(ZeroHopAgg::new_accum).collect();
            let (idx, _) = groups.insert_full(gk, (kv, new_accs));
            if keys.len() == 1 {
                if let Some(sidx) = scalar_idx.as_mut() {
                    sidx.insert(&groups[idx].0[0], idx);
                }
            }
            Ok(groups[idx].1.as_mut_slice())
        }
    }
}

/// [`slot_for_borrowed_single`] for a key read in place from a record: a
/// group already in the index is found by probing with the borrowed value,
/// and an owned [`Value`] is built only for a group the index lacks.
#[inline]
fn slot_for_ref<'t>(
    graph: &ExecGraph<'_>,
    val: &ValueRef<'_>,
    aggs: &[ZeroHopAgg<'_>],
    scratch: &mut WorkerScratch,
    storage: &'t mut TableStorage,
    retained: &mut RetainedTotal,
) -> Result<&'t mut [AggAccum]> {
    let hit = match &*storage {
        TableStorage::Grouped {
            scalar_idx: Some(sidx),
            ..
        } => sidx.get_ref(val),
        _ => None,
    };
    match (hit, storage) {
        (Some(idx), TableStorage::Grouped { groups, .. }) => Ok(groups[idx].1.as_mut_slice()),
        (_, storage) => {
            slot_for_borrowed_single(graph, &val.to_owned(), aggs, scratch, storage, retained)
        }
    }
}

/// How one row's `substring` key was read: already sliced, or the raw value
/// the builtin's rules still apply to.
enum Substring<'a> {
    Part(&'a str),
    Raw(ValueRef<'a>),
}

/// Zero-copy guarded batch evaluation for clean MVCC snapshots when every key
/// and aggregate operand is a direct node property, `id(n)`, or `*` (no
/// `Expr`/`Node` re-entering store locks). Acquires [`NodeReadGuard`] once per
/// morsel and probes [`SingleScalarIndex`] directly on `&Value` with zero
/// per-row `Value` clones or `GroupKey` allocations.
fn try_eval_surviving_batch_guarded(
    graph: &ExecGraph<'_>,
    surviving: &[NodeId],
    keys: &[ZeroHopOperand<'_>],
    aggs: &[ZeroHopAgg<'_>],
    scratch: &mut WorkerScratch,
    table: &mut PartialTable,
) -> Result<bool> {
    if !graph.has_no_pending_writes()
        || graph.base().serving_store(graph.snapshot_ts()).is_some()
        || keys.len() > 1
    {
        return Ok(false);
    }
    let key_is_guarded = |op: &ZeroHopOperand<'_>| {
        matches!(
            op,
            ZeroHopOperand::Star
                | ZeroHopOperand::NodeId
                | ZeroHopOperand::Prop(_)
                | ZeroHopOperand::Substring { .. }
        )
    };
    let agg_is_guarded = |op: &ZeroHopOperand<'_>| {
        matches!(
            op,
            ZeroHopOperand::Star | ZeroHopOperand::NodeId | ZeroHopOperand::Prop(_)
        )
    };
    if !keys.iter().all(key_is_guarded) || !aggs.iter().all(|a| agg_is_guarded(&a.operand)) {
        return Ok(false);
    }
    let resolve_prop = |(name, tok): &NamedToken<PropKeyId>| -> Option<relate_names::PropKeyId> {
        name.with_str(|text| graph.prop_key_id_resolved(text, *tok))
    };
    let key_kid = keys
        .first()
        .and_then(|k| match k {
            ZeroHopOperand::Substring { prop, .. } => Some(prop),
            other => other.prop_token(),
        })
        .map(resolve_prop);
    let agg_kids: Vec<Option<relate_names::PropKeyId>> = aggs
        .iter()
        .map(|a| a.operand.prop_token().and_then(resolve_prop))
        .collect();

    let ts = graph.snapshot_ts();
    let nodes = graph.base().nodes_read_guard();
    let mut key_hint = 0;
    let mut agg_hints = vec![0; aggs.len()];
    let substring_kid = match (keys.first(), key_kid.flatten()) {
        (Some(ZeroHopOperand::Substring { .. }), Some(kid)) => Some(kid),
        _ => None,
    };
    let mut block = StrBlock::new();
    let mut miss_at = 0;
    for rows in surviving.chunks(STR_BLOCK) {
        if let Some(kid) = substring_kid {
            nodes.fill_str_block(&mut block, rows, kid, ts);
            miss_at = 0;
        }
        for (at, &id) in rows.iter().enumerate() {
            let accs = match keys.first() {
                None => match &mut table.storage {
                    TableStorage::Ungrouped(accs) => accs.as_mut_slice(),
                    TableStorage::Grouped { .. } => unreachable!("empty keys use Ungrouped"),
                },
                Some(ZeroHopOperand::NodeId) => {
                    let val = Value::Int(id);
                    slot_for_borrowed_single(
                        graph,
                        &val,
                        aggs,
                        scratch,
                        &mut table.storage,
                        &mut table.retained,
                    )?
                }
                Some(ZeroHopOperand::Prop(_)) => {
                    let val = key_kid
                        .flatten()
                        .and_then(|kid| nodes.value_at_hinted(id, kid, ts, &mut key_hint))
                        .unwrap_or(ValueRef::Null);
                    slot_for_ref(
                        graph,
                        &val,
                        aggs,
                        scratch,
                        &mut table.storage,
                        &mut table.retained,
                    )?
                }
                Some(ZeroHopOperand::Substring { start, len, .. }) => {
                    let end = len.map_or(usize::MAX, |l| start.saturating_add(l));
                    let span = len.unwrap_or(usize::MAX);
                    let year: [u8; 4];
                    // The batch's column answers a plain string by slicing its
                    // borrowed bytes and a packed timestamp's leading year from
                    // its integer; any other row reads its slot.
                    let read = match substring_kid {
                        None => Substring::Raw(ValueRef::Null),
                        Some(_) if block.is_valid(at) => {
                            let part = utf8_char_range(block.value(at), *start, span);
                            Substring::Part(
                                std::str::from_utf8(part).expect("record strings are UTF-8"),
                            )
                        }
                        Some(_) => {
                            let (miss_row, slot) = block.misses()[miss_at];
                            debug_assert_eq!(usize::from(miss_row), at);
                            miss_at += 1;
                            match slot.civil_year() {
                                Some(digits) if end <= 4 => {
                                    year = digits;
                                    let part = &year[(*start).min(4)..end];
                                    Substring::Part(
                                        std::str::from_utf8(part).expect("year digits are ASCII"),
                                    )
                                }
                                _ => Substring::Raw(slot.value()),
                            }
                        }
                    };
                    match read {
                        Substring::Part(part) => slot_for_ref(
                            graph,
                            &ValueRef::Str(StrRef::Record(part)),
                            aggs,
                            scratch,
                            &mut table.storage,
                            &mut table.retained,
                        )?,
                        Substring::Raw(read) => match read {
                            ValueRef::Null => slot_for_ref(
                                graph,
                                &ValueRef::Null,
                                aggs,
                                scratch,
                                &mut table.storage,
                                &mut table.retained,
                            )?,
                            ValueRef::Str(text) => {
                                let part = char_range(&text, *start..end);
                                slot_for_ref(
                                    graph,
                                    &ValueRef::Str(StrRef::Record(part)),
                                    aggs,
                                    scratch,
                                    &mut table.storage,
                                    &mut table.retained,
                                )?
                            }
                            // Any other type is the builtin's to answer (its type
                            // error), not a borrowed read.
                            other => {
                                let mut args = vec![other.to_owned(), Value::Int(*start as i64)];
                                if let Some(l) = len {
                                    args.push(Value::Int(
                                        i64::try_from(*l)
                                            .expect("literal bound is at most i32::MAX"),
                                    ));
                                }
                                let val = substring_call(graph, args)?;
                                slot_for_borrowed_single(
                                    graph,
                                    &val,
                                    aggs,
                                    scratch,
                                    &mut table.storage,
                                    &mut table.retained,
                                )?
                            }
                        },
                    }
                }
                Some(_) => unreachable!("guarded check admits only NodeId/Prop keys"),
            };
            for (a_idx, agg) in aggs.iter().enumerate() {
                match &agg.operand {
                    ZeroHopOperand::Star => accs[a_idx].add_count(1)?,
                    ZeroHopOperand::NodeId => {
                        accs[a_idx].offer_val(graph, &Value::Int(id), &mut table.retained)?;
                    }
                    ZeroHopOperand::Prop(_) => {
                        let val = agg_kids[a_idx]
                            .and_then(|kid| {
                                nodes.prop_at_hinted(id, kid, ts, &mut agg_hints[a_idx])
                            })
                            .unwrap_or(Value::Null);
                        accs[a_idx].offer_val(graph, &val, &mut table.retained)?;
                    }
                    _ => unreachable!("guarded check admits only Star/NodeId/Prop aggs"),
                }
            }
        }
    }
    drop(nodes);
    sync_group_charge(&table.retained, &mut table.charge)?;
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn eval_surviving_batch(
    ctx: ExecCtx<'_>,
    surviving: &[NodeId],
    var_name: Option<&str>,
    keys: &[ZeroHopOperand<'_>],
    aggs: &[ZeroHopAgg<'_>],
    scratch: &mut WorkerScratch,
    table: &mut PartialTable,
) -> Result<()> {
    let n = surviving.len();
    if n == 0 {
        return Ok(());
    }
    table.matched = table.matched.saturating_add(n as u64);

    let graph = ctx.graph;
    if try_eval_surviving_batch_guarded(graph, surviving, keys, aggs, scratch, table)? {
        return Ok(());
    }
    let params = ctx.params;
    for (k_idx, key) in keys.iter().enumerate() {
        if let Some(prop) = key.prop_token() {
            graph.node_prop_batch(surviving, prop, &mut scratch.key_buf(k_idx)[..n]);
        }
    }
    for (a_idx, agg) in aggs.iter().enumerate() {
        if let Some(prop) = agg.operand.prop_token() {
            graph.node_prop_batch(surviving, prop, &mut scratch.agg_buf(a_idx)[..n]);
        }
    }

    for (i, &id) in surviving.iter().enumerate() {
        if scratch.needs_row {
            if let Some(name) = var_name {
                scratch
                    .row
                    .insert(name.to_owned(), bind_node_stub(graph, id));
            }
        }

        let accs = slot_for_row(
            graph,
            params,
            id,
            i,
            keys,
            aggs,
            scratch,
            &mut table.storage,
            &mut table.retained,
        )?;
        for (a_idx, agg) in aggs.iter().enumerate() {
            match &agg.operand {
                ZeroHopOperand::Star => accs[a_idx].add_count(1)?,
                ZeroHopOperand::Node => {
                    accs[a_idx].offer_node(graph, id, &mut table.retained)?;
                }
                ZeroHopOperand::NodeId => {
                    accs[a_idx].offer_val(graph, &Value::Int(id), &mut table.retained)?;
                }
                ZeroHopOperand::Prop(_) => {
                    let val = scratch.agg_buf(a_idx)[i].take().unwrap_or(Value::Null);
                    accs[a_idx].offer_val(graph, &val, &mut table.retained)?;
                }
                ZeroHopOperand::Expr(expr) | ZeroHopOperand::Substring { expr, .. } => {
                    let val = eval(graph, &scratch.row, expr, params)?;
                    accs[a_idx].offer_val(graph, &val, &mut table.retained)?;
                }
            }
        }
    }

    sync_group_charge(&table.retained, &mut table.charge)?;
    Ok(())
}

/// Finalize a [`PartialTable`] into a [`FoldedReturn`].
fn finish_grouped_table(
    graph: &ExecGraph<'_>,
    output: &FoldOutput<'_>,
    table: PartialTable,
    ranks: &[Rank],
) -> Result<FoldedReturn> {
    let matched = table.matched;
    let mut out = Vec::new();
    push_finished_group_rows(
        output.items,
        ranks,
        table.storage.into_group_rows(),
        &mut out,
    )?;
    Ok(finish_folded_rows(graph, output, out)?.matched(matched))
}

/// Classify `output.items` into grouping keys, aggregate accumulators, and
/// their output positions. Returns `None` when any aggregate is unsupported or
/// the projection contains no aggregates.
fn classify_grouped_output<'a>(
    output: &'a FoldOutput<'a>,
    var_opt: Option<&SmallName>,
) -> Option<(Vec<ZeroHopOperand<'a>>, Vec<ZeroHopAgg<'a>>, Vec<Rank>)> {
    let mut keys = Vec::new();
    let mut aggs = Vec::new();
    let mut ranks = Vec::with_capacity(output.items.len());
    for item in output.items {
        if is_agg_expr(&item.expr) {
            let agg = classify_zero_hop_agg(&item.expr, var_opt)?;
            ranks.push(Rank::Agg(aggs.len()));
            aggs.push(agg);
        } else {
            ranks.push(Rank::Key(keys.len()));
            keys.push(classify_operand(&item.expr, var_opt));
        }
    }
    if aggs.is_empty() {
        return None;
    }
    Some((keys, aggs, ranks))
}

/// Parallelize 0-hop grouped (and non-count ungrouped) `MorselAgg` over a
/// read-only MVCC snapshot via [`parallel::run_stream_parallel`].
pub(super) fn try_fold_zero_hop_parallel_grouped(
    graph: &ExecGraph<'_>,
    rows: &[Row],
    path: &PathPattern,
    conjuncts: &[Expr],
    output: &FoldOutput<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<FoldedReturn>> {
    let Some(matched) = ZeroHopMatch::admit(rows, path) else {
        return Ok(None);
    };
    let entering = matched.entering;
    let Some((keys, aggs, ranks)) = classify_grouped_output(output, matched.shape.var_opt) else {
        return Ok(None);
    };

    let exec_ctx = ExecCtx::new(graph, params);
    let Some(ParallelZeroHop {
        stream,
        scan,
        budget,
    }) = matched.prepare_parallel(exec_ctx, conjuncts, output)?
    else {
        return Ok(None);
    };
    let final_table = if stream.is_empty() {
        PartialTable::new(graph, &keys, &aggs)?
    } else {
        let per_worker = WorkerScratch::byte_size(&keys, &aggs).max(CHARGE_QUANTUM_BYTES);
        let fold_lane = |lane_ctx: ExecCtx<'_>, source: BatchSource<'_>| -> Result<PartialTable> {
            let mut table = PartialTable::new(lane_ctx.graph, &keys, &aggs)?;
            let mut scratch = WorkerScratch::new(&keys, &aggs, entering)?;
            scan.for_each_surviving_batch(lane_ctx, source, |surviving| {
                eval_surviving_batch(
                    lane_ctx,
                    surviving,
                    scan.var_name(),
                    &keys,
                    &aggs,
                    &mut scratch,
                    &mut table,
                )
            })?;
            Ok(table)
        };
        let coordinator = PartialTable::new(graph, &keys, &aggs)?;
        if let Some(merged) = parallel::run_stream_parallel(
            exec_ctx,
            &stream,
            budget,
            per_worker,
            coordinator,
            |worker_ctx, source| fold_lane(worker_ctx, BatchSource::Parallel(source)),
            |acc, part| acc.merge_from(graph, aggs.len(), part),
        )? {
            merged
        } else {
            fold_lane(exec_ctx, BatchSource::Serial(&stream))?
        }
    };

    #[cfg(test)]
    super::kernels::kernel_engaged();
    Ok(Some(finish_grouped_table(
        graph,
        output,
        final_table,
        &ranks,
    )?))
}

/// Serial / write-overlay 0-hop grouped fold driven by ADR-0468's batch
/// scan/filter chain (`prepare_zero_hop_batch` + `ZeroHopBatchPlan::run`,
/// REL8-3252).
///
/// Serves WASM `-O2`, native serial (`RELATE_QUERY_THREADS=1`), small graphs
/// below the parallel budget, and uncommitted write overlays while preserving
/// `MatchOperator::BatchChain` and `ColumnZone` zone-skipping.
pub(super) fn try_fold_zero_hop_batch_grouped(
    graph: &ExecGraph<'_>,
    rows: &[Row],
    path: &PathPattern,
    conjuncts: &[Expr],
    output: &FoldOutput<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<FoldedReturn>> {
    let Some(matched) = ZeroHopMatch::admit(rows, path) else {
        return Ok(None);
    };
    let exec_ctx = ExecCtx::new(graph, params);
    let Some(batch_plan) = super::batch::prepare_zero_hop_batch(exec_ctx, rows, path, conjuncts)
    else {
        return Ok(None);
    };
    let Some((keys, aggs, ranks)) = classify_grouped_output(output, matched.shape.var_opt) else {
        return Ok(None);
    };
    let var_name = matched.shape.var_name();
    let mut table = PartialTable::new(graph, &keys, &aggs)?;
    let mut scratch = WorkerScratch::new(&keys, &aggs, matched.entering)?;
    batch_plan.run(|surviving| {
        eval_surviving_batch(
            exec_ctx,
            surviving,
            var_name.as_deref(),
            &keys,
            &aggs,
            &mut scratch,
            &mut table,
        )
    })?;
    Ok(Some(
        finish_grouped_table(graph, output, table, &ranks)?
            .operator(super::ladder_facts::MatchOperator::BatchChain),
    ))
}
