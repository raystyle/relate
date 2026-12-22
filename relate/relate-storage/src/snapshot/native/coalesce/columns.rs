//! The kind's promoted columns, decided once per checkpoint (ADR-0864):
//! the footers a checkpoint already read name the store's previous column
//! set, the kind's global property counts say which keys deserve a column,
//! and the decision carries the derived cap and the column count planning
//! sizes the page envelope for.

use super::{pool, span, Footers};
use crate::snapshot::native::*;

use std::sync::Arc;

use crate::codec::parquet::{
    count_rows, decide_columns, previous_shard_columns, ColumnType, COLUMN_CEILING,
};
use relate_engine_api::GlobalCounts;

/// How many previous parts a coalescing checkpoint samples for the store's
/// previous column set: the first, the middle and the last by id. The
/// manifest carries no column sets, so the hysteresis reads footers; an
/// incremental checkpoint reads none beyond its rewritten parts' (ADR-0183),
/// a coalescing one a bounded sample, never every part. Parts written under a
/// kind-level decision (ADR-0864) share their columns, bar the ones a part
/// carried over, so a sample stands for the store.
const PREVIOUS_SAMPLE: usize = 3;

/// The previous parts a coalescing checkpoint samples (see
/// [`PREVIOUS_SAMPLE`]), by id.
pub(super) fn sample_parts(parts: &[ShardPart]) -> Vec<ShardPart> {
    let mut order: Vec<&ShardPart> = parts.iter().collect();
    order.sort_by_key(|part| part.id_lo);
    let mut picks: Vec<usize> = Vec::new();
    if !order.is_empty() {
        let last = order.len() - 1;
        for at in [0, last / 2, last].into_iter().take(PREVIOUS_SAMPLE) {
            if !picks.contains(&at) {
                picks.push(at);
            }
        }
    }
    picks.into_iter().map(|at| order[at].clone()).collect()
}

/// Read the footers of `parts` not already in `footers` (ADR-0864): each
/// previous part's columns are read once per checkpoint, whoever asks.
pub(super) fn read_footers<'p>(
    ctx: &ShardWrite<'_>,
    kind: Kind,
    parts: impl IntoIterator<Item = &'p ShardPart>,
    footers: &mut Footers,
) -> Result<()> {
    for part in parts {
        if !footers.contains_key(&part.path) {
            let columns =
                previous_shard_columns(Arc::clone(&ctx.target.vfs), &part.path, kind, span(part))?;
            footers.insert(part.path.clone(), columns);
        }
    }
    Ok(())
}

/// What a checkpoint decided for one kind (ADR-0864): its promoted columns,
/// most deserving first; the cap on how many a file may take as new
/// promotions, derived from the kind's size; and how many columns planning
/// should size the page envelope for.
pub(super) struct Decision {
    pub(super) columns: Vec<(String, ColumnType)>,
    pub(super) cap: usize,
    pub(super) planning_columns: usize,
}

/// The kind's promoted columns (ADR-0864): the counts decided against the
/// store's previous column set — the union of the footers read so far, topped
/// up with the `sample`'s.
pub(super) fn decide_kind_columns(
    ctx: &ShardWrite<'_>,
    kind: Kind,
    sample: &[&ShardPart],
    footers: &mut Footers,
    all_ids: &[i64],
) -> Result<Arc<Decision>> {
    read_footers(ctx, kind, sample.iter().copied(), footers)?;
    let counts = kind_counts(ctx, kind, all_ids);
    let previous = previous_union(footers);
    let columns = decide_columns(&counts, &previous);
    let cap = kind.column_cap(all_ids.len());
    // A file carries what it newly promotes (at most the cap) and what it
    // carries over from the parts it copies: size the envelope for the
    // larger of the decision and the previous columns. A unit that carries
    // more than that misses its envelope and is halved (ADR-0183).
    let planning_columns = columns
        .len()
        .min(cap)
        .max(previous.len())
        .min(COLUMN_CEILING);
    Ok(Arc::new(Decision {
        columns,
        cap,
        planning_columns,
    }))
}

/// The columns the footers read so far promote (ADR-0864): their union. A
/// key two of them promote with different types is promoted by none (its
/// type is not settled), so it needs the full promotion share again.
fn previous_union(footers: &Footers) -> Vec<(String, ColumnType)> {
    let mut union: std::collections::BTreeMap<String, Promoted> = Default::default();
    for columns in footers.values() {
        for (key, ty) in columns {
            union
                .entry(key.clone())
                .and_modify(|held| {
                    if *held != Promoted::As(*ty) {
                        *held = Promoted::Conflicting;
                    }
                })
                .or_insert(Promoted::As(*ty));
        }
    }
    union
        .into_iter()
        .filter_map(|(key, held)| match held {
            Promoted::As(ty) => Some((key, ty)),
            Promoted::Conflicting => None,
        })
        .collect()
}

/// What the footers read so far say about one key.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Promoted {
    /// Every footer that promotes the key promotes it with this type.
    As(ColumnType),
    /// Two footers promote it with different types.
    Conflicting,
}

/// Live ids one walk chunk covers: large enough that a chunk's fold
/// dwarfs claiming it, small enough that the pool stays busy.
const COUNT_CHUNK: usize = 16 * 1024;

/// The kind's global property counts (ADR-0864): the graph's own when it
/// keeps them (the cut serves the counts it froze), otherwise one fold over
/// every live row, split over the checkpoint's pool — the same counts, so
/// the stored schema never depends on which route ran.
fn kind_counts(ctx: &ShardWrite<'_>, kind: Kind, all_ids: &[i64]) -> GlobalCounts {
    match ctx.graph.global_property_counts(kind.entity()) {
        Some(counts) => counts,
        None => walk_counts(ctx.graph, ctx.ts, kind, all_ids),
    }
}

/// The walk route: one fold over the live rows `all_ids` names, in chunks
/// on the checkpoint's pool, merged by summing.
pub(in crate::snapshot::native) fn walk_counts(
    graph: &dyn relate_engine_api::GraphExport,
    ts: u64,
    kind: Kind,
    all_ids: &[i64],
) -> GlobalCounts {
    let chunks: Vec<&[i64]> = all_ids.chunks(COUNT_CHUNK).collect();
    let parts = pool::map_all(chunks.len(), |chunk| {
        count_rows(chunks[chunk], |id| match kind {
            Kind::Node => graph.node_at(id, ts).map(|node| node.into_properties()),
            Kind::Rel => graph.rel_at(id, ts).map(|rel| rel.into_properties()),
        })
    });
    let mut total = GlobalCounts::default();
    for part in &parts {
        total.merge(part);
    }
    total
}
