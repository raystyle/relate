//! `SinkStorage::SingleNode` group landing, charged property-key grouping, and
//! finish helpers for [`super::morsel_agg`].

use std::collections::hash_map::Entry as HashEntry;

use indexmap::map::Entry;
use indexmap::IndexMap;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{NodeId, Result, Value};
use relate_ir::Projection;
use relate_model::ConstraintType;
use relate_names::{NamedToken, PropKeyId};

use crate::eval::bytecode::BATCH_ROWS;
use crate::group_key::GroupKey;
use crate::hash_seed::IdMap;
use crate::overlay::{ExecGraph, RetainedTotal, SeatShape};
use crate::pattern_walk::{bind_node_stub, bind_rel_stub};
use crate::row::Row;

use super::agg_fold::Rank;
use super::morsel_agg::GroupChargeCadence;
use super::morsel_agg_types::{
    finish_accum_row, push_finished_group_rows, AggAccum, AggSpec, KeySpec, SingleScalarIndex,
};
use super::morsel_pipeline::MorselChunk;

/// Whether a `SingleNode(slot)` group key set is guaranteed unique across
/// distinct `NodeId`s on `slot`.
pub(super) enum KeyUniqueness {
    /// Distinct `NodeId`s can never collide (node variable in keys, or `NODE KEY`
    /// / `UNIQUE + EXISTS` constraint on a proven label).
    Always,
    /// Distinct `NodeId`s cannot collide as long as this `UNIQUE`-constrained
    /// property is non-null on every surviving anchor node.
    IfNonNull(NamedToken<PropKeyId>),
    /// Keys may collide across distinct `NodeId`s; post-merge is required.
    None,
}

/// Prove whether `key_specs` on a `SingleNode(slot)` anchor with required
/// `slot_labels` can never collide across distinct `NodeId`s.
pub(super) fn single_node_key_uniqueness(
    graph: &ExecGraph<'_>,
    slot: usize,
    slot_labels: &[NamedToken<relate_names::LabelId>],
    key_specs: &[KeySpec],
) -> KeyUniqueness {
    if key_specs
        .iter()
        .any(|k| matches!(k, KeySpec::Node(s) if *s == slot))
    {
        return KeyUniqueness::Always;
    }
    if slot_labels.is_empty() || graph.has_write_overlay() {
        return KeyUniqueness::None;
    }
    let constraints = graph.named_constraints();
    let prop_token = |name: &str| -> Option<NamedToken<PropKeyId>> {
        key_specs.iter().find_map(|k| match k {
            KeySpec::NodeProp(s, tok) if *s == slot && tok.0.with_str(|t| t == name) => {
                Some(tok.clone())
            }
            _ => None,
        })
    };
    let mut single_unique: Option<NamedToken<PropKeyId>> = None;
    let mut exists_props: Vec<String> = Vec::new();
    for c in &constraints {
        if c.relationship
            || c.properties.is_empty()
            || !slot_labels
                .iter()
                .any(|(l, _)| l.with_str(|s| s == c.label))
        {
            continue;
        }
        let Ok(ct) = c.kind.parse::<ConstraintType>() else {
            continue;
        };
        if ct.enforces_property_presence() && c.properties.len() == 1 {
            exists_props.push(c.properties[0].clone());
        }
        if !ct.enforces_uniqueness() || !c.properties.iter().all(|p| prop_token(p).is_some()) {
            continue;
        }
        if ct.enforces_property_presence() {
            return KeyUniqueness::Always;
        }
        if c.properties.len() == 1 && single_unique.is_none() {
            single_unique = prop_token(&c.properties[0]);
        }
    }
    let Some(tok) = single_unique else {
        return KeyUniqueness::None;
    };
    if exists_props
        .iter()
        .any(|p| tok.0.with_str(|t| t == p.as_str()))
    {
        KeyUniqueness::Always
    } else {
        KeyUniqueness::IfNonNull(tok)
    }
}

/// Total boxed `DistinctAcc` heap bytes allocated per new group across all
/// aggregate specs.
pub(super) fn boxed_distinct_seat_bytes(agg_specs: &[AggSpec]) -> u64 {
    agg_specs.iter().map(AggSpec::boxed_distinct_bytes).sum()
}

pub(super) fn land_single_node<'g>(
    graph: &ExecGraph<'_>,
    agg_specs: &[AggSpec],
    groups: &'g mut IdMap<NodeId, Vec<AggAccum>>,
    node_order: &mut Vec<NodeId>,
    retained: &mut RetainedTotal,
    node: NodeId,
) -> Result<&'g mut [AggAccum]> {
    match groups.entry(node) {
        HashEntry::Occupied(entry) => Ok(entry.into_mut().as_mut_slice()),
        HashEntry::Vacant(entry) => {
            retained.add_single_node_landing(
                graph,
                SeatShape::of::<AggAccum>(agg_specs.len()),
                boxed_distinct_seat_bytes(agg_specs),
            )?;
            node_order.push(node);
            let accs: Vec<AggAccum> = agg_specs.iter().map(AggAccum::new).collect();
            Ok(entry.insert(accs).as_mut_slice())
        }
    }
}

fn for_each_single_node_group(
    graph: &ExecGraph<'_>,
    key_specs: &[KeySpec],
    node_order: &[NodeId],
    mut groups: IdMap<NodeId, Vec<AggAccum>>,
    mut yield_group: impl FnMut(Vec<Value>, Vec<AggAccum>) -> Result<()>,
) -> Result<()> {
    let mut prop_bufs: Vec<Vec<Option<Value>>> = key_specs
        .iter()
        .map(|k| {
            if matches!(k, KeySpec::NodeProp(_, _)) {
                vec![None; BATCH_ROWS]
            } else {
                Vec::new()
            }
        })
        .collect();

    for chunk_ids in node_order.chunks(BATCH_ROWS) {
        let chunk_len = chunk_ids.len();
        for (k_idx, key) in key_specs.iter().enumerate() {
            if let KeySpec::NodeProp(_, prop) = key {
                graph.node_prop_batch(chunk_ids, prop, &mut prop_bufs[k_idx][..chunk_len]);
            }
        }
        for (i, node_id) in chunk_ids.iter().enumerate() {
            let accs = groups
                .remove(node_id)
                .expect("node_order only records keys inserted into groups");
            let mut key_vals = Vec::with_capacity(key_specs.len());
            for (k_idx, key) in key_specs.iter().enumerate() {
                let val = match key {
                    KeySpec::Node(_) => bind_node_stub(graph, *node_id),
                    KeySpec::NodeProp(_, _) => prop_bufs[k_idx][i].take().unwrap_or(Value::Null),
                    KeySpec::Rel(_) => unreachable!("Rel key not allowed in SingleNode"),
                };
                key_vals.push(val);
            }
            yield_group(key_vals, accs)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_single_node(
    graph: &ExecGraph<'_>,
    output_items: &[Projection],
    ranks: &[Rank],
    key_specs: &[KeySpec],
    agg_specs_len: usize,
    needs_post_merge: bool,
    groups: IdMap<NodeId, Vec<AggAccum>>,
    node_order: Vec<NodeId>,
    retained: &mut RetainedTotal,
    group_charge: &mut WorkspaceCharge,
    rows: &mut Vec<Row>,
) -> Result<()> {
    if groups.is_empty() {
        return Ok(());
    }

    if !needs_post_merge {
        rows.reserve(node_order.len());
        for_each_single_node_group(graph, key_specs, &node_order, groups, |key_vals, accs| {
            rows.push(finish_accum_row(output_items, ranks, &key_vals, accs)?);
            Ok(())
        })?;
    } else {
        let mut merged: IndexMap<Vec<GroupKey>, (Vec<Value>, Vec<AggAccum>)> =
            IndexMap::with_capacity(node_order.len());
        let mut cadence = GroupChargeCadence::default();
        for_each_single_node_group(graph, key_specs, &node_order, groups, |key_vals, accs| {
            let group_keys: Vec<GroupKey> = key_vals.iter().map(GroupKey::new).collect();
            let map_slots = merged.len();
            match merged.entry(group_keys) {
                Entry::Occupied(mut entry) => {
                    let (_, existing_accs) = entry.get_mut();
                    for (a, b) in existing_accs.iter_mut().zip(accs) {
                        a.merge_from(b, retained, graph)?;
                    }
                }
                Entry::Vacant(entry) => {
                    retained.add_group_landing(
                        graph,
                        map_slots,
                        entry.key(),
                        key_vals.len(),
                        SeatShape::of::<AggAccum>(agg_specs_len),
                    )?;
                    entry.insert((key_vals, accs));
                }
            }
            cadence.tick(retained, group_charge)
        })?;
        cadence.flush(retained, group_charge)?;
        push_finished_group_rows(output_items, ranks, merged.into_values(), rows)?;
    }
    Ok(())
}

/// Group `(NodeId, deg)` pairs by batched node-property keys into a charged
/// ordered [`IndexMap`] storing `(rep_node, total_deg)` (avoiding `Vec<Value>`
/// / `Vec<AggAccum>` / `Row` allocations for non-winning groups) and invoke
/// `on_group(rep_node, total_deg)` for each distinct group before releasing the
/// temporary map charge.
pub(super) fn for_each_grouped_node_degree(
    graph: &ExecGraph<'_>,
    props: &[&NamedToken<PropKeyId>],
    all_pairs: &[(NodeId, u64)],
    mut on_group: impl FnMut(NodeId, u64),
) -> Result<()> {
    let k_len = props.len();
    let mut prop_bufs: Vec<Vec<Option<Value>>> =
        (0..k_len).map(|_| vec![None; BATCH_ROWS]).collect();
    let mut id_buf = Vec::with_capacity(BATCH_ROWS);
    let mut groups: IndexMap<Vec<GroupKey>, (NodeId, u64)> = IndexMap::new();
    let mut retained = graph.retain_bytes(0)?;
    let mut group_charge = WorkspaceCharge::retain_with(|| retained.total())?;
    let seat = SeatShape::of::<(NodeId, u64)>(1);
    let mut cadence = GroupChargeCadence::default();

    for chunk in all_pairs.chunks(BATCH_ROWS) {
        graph.cancel_tick()?;
        id_buf.clear();
        id_buf.extend(chunk.iter().map(|&(id, _)| id));
        for (prop, buf) in props.iter().zip(&mut prop_bufs) {
            graph.node_prop_batch(&id_buf, prop, &mut buf[..chunk.len()]);
        }
        for (i, &(node_id, deg)) in chunk.iter().enumerate() {
            let mut key = Vec::with_capacity(k_len);
            for buf in &mut prop_bufs {
                let v = buf[i].take().unwrap_or(Value::Null);
                key.push(GroupKey::new(&v));
            }
            let map_slots = groups.len();
            match groups.entry(key) {
                Entry::Occupied(mut entry) => {
                    entry.get_mut().1 = entry.get().1.saturating_add(deg);
                }
                Entry::Vacant(entry) => {
                    retained.add_group_landing(graph, map_slots, entry.key(), 0, seat)?;
                    entry.insert((node_id, deg));
                }
            }
            cadence.tick(&retained, &mut group_charge)?;
        }
    }
    cadence.flush(&retained, &mut group_charge)?;

    for (_, (rep_node, total_deg)) in groups {
        on_group(rep_node, total_deg);
    }
    Ok(())
}

/// Land one row from `chunk` at index `r` into `SinkStorage::General`, probing
/// the shared [`SingleScalarIndex`] allocation-free when `scalar_idx` is
/// present (single `NodeProp` key).
#[allow(clippy::too_many_arguments)]
pub(super) fn land_general<'g>(
    graph: &ExecGraph<'_>,
    key_specs: &[KeySpec],
    agg_specs: &[AggSpec],
    scratch_keys: &[Vec<Option<Value>>],
    groups: &'g mut IndexMap<Vec<GroupKey>, (Vec<Value>, Vec<AggAccum>)>,
    scalar_idx: Option<&mut SingleScalarIndex>,
    retained: &mut RetainedTotal,
    chunk: &MorselChunk,
    r: usize,
) -> Result<&'g mut [AggAccum]> {
    if let Some(sidx) = scalar_idx {
        let val = scratch_keys[0][r].as_ref().unwrap_or(&Value::Null);
        if let Some(idx) = sidx.get(val) {
            return Ok(groups[idx].1.as_mut_slice());
        }
        let group_keys = vec![GroupKey::new(val)];
        if let Some(idx) = groups.get_index_of(&group_keys) {
            sidx.insert(val, idx);
            return Ok(groups[idx].1.as_mut_slice());
        }
        charge_new_general_group(graph, agg_specs, groups.len(), &group_keys, 1, retained)?;
        let fresh = agg_specs.iter().map(AggAccum::new).collect();
        let (idx, _) = groups.insert_full(group_keys, (vec![val.clone()], fresh));
        sidx.insert(val, idx);
        return Ok(groups[idx].1.as_mut_slice());
    }
    let mut vals = Vec::with_capacity(key_specs.len());
    for (k_idx, key) in key_specs.iter().enumerate() {
        let val = match key {
            KeySpec::Node(slot) => bind_node_stub(graph, chunk.nodes[*slot][r]),
            KeySpec::Rel(slot) => bind_rel_stub(graph, chunk.rels[*slot][r]),
            KeySpec::NodeProp(_, _) => scratch_keys[k_idx][r].clone().unwrap_or(Value::Null),
        };
        vals.push(val);
    }
    let group_keys: Vec<GroupKey> = vals.iter().map(GroupKey::new).collect();
    if let Some(idx) = groups.get_index_of(&group_keys) {
        return Ok(groups[idx].1.as_mut_slice());
    }
    charge_new_general_group(
        graph,
        agg_specs,
        groups.len(),
        &group_keys,
        vals.len(),
        retained,
    )?;
    let fresh = agg_specs.iter().map(AggAccum::new).collect();
    let (idx, _) = groups.insert_full(group_keys, (vals, fresh));
    Ok(groups[idx].1.as_mut_slice())
}

fn charge_new_general_group(
    graph: &ExecGraph<'_>,
    agg_specs: &[AggSpec],
    map_slots: usize,
    group_keys: &[GroupKey],
    key_count: usize,
    retained: &mut RetainedTotal,
) -> Result<()> {
    retained.add_group_landing(
        graph,
        map_slots,
        group_keys,
        key_count,
        SeatShape::of::<AggAccum>(agg_specs.len()),
    )?;
    let extra = boxed_distinct_seat_bytes(agg_specs);
    if extra > 0 {
        retained.add_bytes(graph, extra)?;
    }
    Ok(())
}
