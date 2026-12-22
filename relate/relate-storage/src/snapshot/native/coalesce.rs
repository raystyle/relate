//! Rewrite units (ADR-0183). A checkpoint rewrites id ranges as units, not
//! per previous part. It plans over the [`Slot`]s of the kind's layout: a
//! window, or a kept part that overlaps a dirty id, seeds a unit, and the
//! unit absorbs neighboring slots while its id range spans at most
//! `MAX_WINDOW` ids, its kept parts' files hold no more rows and bytes
//! together than one file can, and its live decoded bytes fit the target.
//! Planning cuts each unit into files in the same walk that sizes it: one
//! file for a unit that fits, byte-budgeted files for a lone seed over the
//! target. Each file copies clean rows out of the kept parts' previous
//! shards and encodes the rest. Kept parts outside every unit are kept as
//! is, and an incremental rewrite absorbs no neighbour at all.

mod columns;
#[cfg(test)]
pub(in crate::snapshot::native) use columns::walk_counts;
mod pool;
#[cfg(test)]
pub(in crate::snapshot::native) use pool::with_pool_width;
mod unit;

use super::layout::{lay_out, Slot};
use super::*;

use std::ops::Range;
use std::sync::Arc;

use crate::codec::parquet::{file_ceiling, ColumnType, DecodedBudget};
use columns::{decide_kind_columns, read_footers, sample_parts};
use unit::{Inputs, UnitWriter};

/// The column sets of the previous parts whose footers the checkpoint
/// already read, by part path: the decision and every unit read a part's
/// columns from here, so a footer is opened once per checkpoint.
pub(super) type Footers = std::collections::HashMap<String, Vec<(String, ColumnType)>>;

/// Rewrite one kind's previous `parts`, in any order, around its sorted
/// `dirty` ids: lay them out over the sorted live `all_ids` with new
/// windows `w` ids wide, plan the rewrite units and write them. Returns the
/// parts to publish and the replaced parts' paths to retire.
pub(super) fn rewrite(
    ctx: &mut ShardWrite<'_>,
    kind: Kind,
    parts: Vec<ShardPart>,
    all_ids: &[i64],
    dirty: &[i64],
    w: i64,
) -> Result<(Vec<ShardPart>, Vec<String>)> {
    // ADR-0864: a coalescing checkpoint reads clean shards anyway, so it
    // also samples a few previous parts' footers for the columns the store
    // promoted; an incremental one reads none beyond the parts it rewrites.
    // The sample is taken before the layout consumes the parts.
    let sample = if ctx.rewrite.absorbs() {
        sample_parts(&parts)
    } else {
        Vec::new()
    };
    // Decision 1: from here on the slots are disjoint.
    let (slots, mut retired) = lay_out(parts, all_ids, w);
    // Every footer read on the way is kept: the hysteresis reads them and
    // the units' carried columns reuse them.
    let mut footers = Footers::new();
    // The kind's promoted columns are decided once, before planning — the
    // page envelope a file is cut for depends on how many columns it
    // carries (ADR-0864) — and only when some slot is rewritten: a
    // checkpoint that keeps every part never reads the counts. The parts
    // about to be rewritten are read anyway, so their footers inform the
    // hysteresis at no cost.
    let rewrites = slots.iter().any(|slot| clean(slot, dirty).is_none());
    if !rewrites {
        // Every slot is a clean kept part (decision 4): all are reused
        // verbatim, in id order, and nothing is decided or read.
        let kept = slots.iter().filter_map(Slot::kept).cloned().collect();
        return Ok((kept, retired));
    }
    let rewritten: Vec<&ShardPart> = slots
        .iter()
        .filter(|slot| clean(slot, dirty).is_none())
        .filter_map(Slot::kept)
        .collect();
    read_footers(ctx, kind, rewritten, &mut footers)?;
    let sample: Vec<&ShardPart> = sample.iter().collect();
    let decision = decide_kind_columns(ctx, kind, &sample, &mut footers, all_ids)?;
    let steps = plan_units(ctx, kind, &slots, all_ids, dirty, decision.planning_columns)?;
    // Each unit's inputs are read once and shared by its file tasks; the
    // files of every unit are one flat task list (ADR-0844). The paths of
    // the kept parts a unit rewrites are retired with it: on a failure the
    // whole rewrite is dropped, so none is retired.
    let mut inputs = Vec::new();
    let mut tasks = Vec::new();
    for step in &steps {
        if let Step::Rewrite(unit) = step {
            let kept: Vec<&ShardPart> = slots[unit.slots.clone()]
                .iter()
                .filter_map(Slot::kept)
                .collect();
            retired.extend(kept.iter().map(|part| part.path.clone()));
            let unit_index = inputs.len();
            inputs.push(Inputs::new(
                ctx,
                kind,
                &kept,
                dirty,
                &mut footers,
                Arc::clone(&decision),
            )?);
            tasks.extend(unit.files.iter().map(|file| FileTask {
                unit: unit_index,
                file,
            }));
        }
    }
    let mut written = write_files(ctx, &tasks, &inputs, all_ids)?.into_iter();
    let mut out = Vec::with_capacity(slots.len());
    for step in steps {
        match step {
            // Decision 4: a part outside every unit is reused verbatim.
            Step::Keep(part) => out.push(part.clone()),
            Step::Rewrite(unit) => {
                for _ in &unit.files {
                    out.extend(written.next().expect("one result per planned file"));
                }
            }
        }
    }
    Ok((out, retired))
}

/// One planned file and the unit (an index into the units' inputs) it
/// belongs to.
struct FileTask<'a> {
    unit: usize,
    file: &'a Range<i64>,
}

/// Write every task's file on the pool (ADR-0844) and return each file's
/// parts in task order. Every candidate any task created is owned by `ctx`,
/// in task order, whether or not a later task failed: the caller removes
/// them on error. The earliest failing task's error is the one returned.
fn write_files(
    ctx: &mut ShardWrite<'_>,
    tasks: &[FileTask<'_>],
    inputs: &[Inputs<'_>],
    all_ids: &[i64],
) -> Result<Vec<Vec<ShardPart>>> {
    let (target, graph, ts, target_bytes, rewrite, anchor) = (
        ctx.target,
        ctx.graph,
        ctx.ts,
        ctx.target_bytes,
        ctx.rewrite,
        ctx.anchor,
    );
    let results = pool::map_ordered(tasks.len(), |task| {
        let FileTask { unit, file } = &tasks[task];
        let mut owned = Vec::new();
        let mut local =
            ShardWrite::new(target, graph, ts, target_bytes, rewrite, &mut owned, anchor);
        let parts = UnitWriter::new(&mut local, &inputs[*unit]).write(file, all_ids);
        // A failure stops the pool from claiming more files, and the
        // candidates this task created are owned either way.
        parts
            .map(|parts| (parts, std::mem::take(&mut owned)))
            .map_err(|error| (error, owned))
    });
    let mut written = Vec::with_capacity(tasks.len());
    let mut failure = None;
    for result in results {
        match result {
            Some(Ok((parts, owned))) => {
                ctx.owned.extend(owned);
                written.push(parts);
            }
            Some(Err((error, owned))) => {
                ctx.owned.extend(owned);
                failure.get_or_insert(error);
            }
            None => {}
        }
    }
    failure.map_or(Ok(written), Err)
}

/// What planning does with each slot, in id order.
pub(super) enum Step<'s> {
    /// Publish a clean kept part as is.
    Keep(&'s ShardPart),
    Rewrite(PlannedUnit),
}

/// A unit's member slots, as indexes into the sorted slots, and the files
/// planning cut it into: id ranges that tile the members' union range, or
/// none when the unit holds no live id.
pub(super) struct PlannedUnit {
    pub(super) slots: Range<usize>,
    pub(super) files: Vec<Range<i64>>,
}

impl Rewrite {
    /// Whether a unit may absorb its free neighbours (ADR-0183 Decision 2):
    /// compaction does, an incremental rewrite never reads a clean shard.
    fn absorbs(self) -> bool {
        match self {
            Self::Coalesce => true,
            Self::Incremental => false,
        }
    }
}

impl ShardWrite<'_> {
    /// The cap a file of more than one row is written into: the target, or
    /// the file ceiling were it lower.
    fn file_cap(&self) -> u64 {
        self.target_bytes.min(file_ceiling())
    }
}

/// Manifest rows and bytes of a unit's kept parts: what their files hold,
/// known without a graph walk.
#[derive(Clone, Copy)]
struct Published {
    rows: u64,
    bytes: u64,
}

impl Published {
    fn of(slot: &Slot) -> Self {
        let part = slot.kept();
        Self {
            rows: part.map_or(0, |part| part.rows),
            bytes: part.map_or(0, |part| part.bytes),
        }
    }

    /// These and `slot`'s together, when they stay within `max`.
    fn join(self, slot: &Slot, max: Self) -> Option<Self> {
        let other = Self::of(slot);
        let rows = self.rows.checked_add(other.rows)?;
        let bytes = self.bytes.checked_add(other.bytes)?;
        (rows <= max.rows && bytes <= max.bytes).then_some(Self { rows, bytes })
    }
}

/// Decisions 2-4: plan `slots`, sorted and disjoint with every live id in
/// one, in id order. A clean kept slot is kept unless a unit absorbs it;
/// every other slot is a seed, and each seed not yet in a unit starts one.
/// One walk measures the seed's live rows and cuts them into files. A seed
/// within the target absorbs free neighbors, left then right, while the
/// unit fits, and is one file; a seed over the target absorbs nothing and
/// keeps its cuts. Seeds are taken left to right, so no slot joins two
/// units. An incremental rewrite never absorbs, so its units are exactly
/// the seeding slots.
pub(super) fn plan_units<'s>(
    ctx: &ShardWrite<'_>,
    kind: Kind,
    slots: &'s [Slot],
    all_ids: &[i64],
    dirty: &[i64],
    columns: usize,
) -> Result<Vec<Step<'s>>> {
    let live = |range: &Range<i64>| ids_in(all_ids, range);
    // The id width of the union of `slots[lo..hi]`.
    let width = |lo: usize, hi: usize| slots[hi - 1].span().end - slots[lo].span().start;
    // One file's page envelope rows and byte cap.
    let max = Published {
        rows: kind.page_envelope_rows(columns) as u64,
        bytes: ctx.file_cap(),
    };
    let mut steps = Vec::new();
    let mut seed = 0;
    while seed < slots.len() {
        let slot = &slots[seed];
        if let Some(part) = clean(slot, dirty) {
            steps.push(Step::Keep(part));
            seed += 1;
            continue;
        }
        let ids = live(&slot.span());
        let (cuts, mut budget) = cut_seed(ctx, kind, ids, columns)?;
        let (mut lo, mut hi) = (seed, seed + 1);
        if ctx.rewrite.absorbs() && cuts.is_empty() && budget.within() {
            // Decision 2: the merged range spans at most `MAX_WINDOW` ids,
            // the ADR-0022 window bound; its kept parts' files hold no more
            // rows than one file's page envelope and no more bytes than its
            // cap between them, so files that miss together, such as the
            // halves of a file halved on an envelope miss, stay apart; and
            // its live rows fit the budget. The width and the manifest are
            // checked first, so a slot that cannot join is never measured.
            let mut published = Published::of(slot);
            let mut absorbs = |slot: &Slot, width: i64| -> Result<bool> {
                let joined = if width <= MAX_WINDOW {
                    published.join(slot, max)
                } else {
                    None
                };
                match joined {
                    Some(joined) if budget.fill_all(live(&slot.span()))? => {
                        published = joined;
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            };
            // A kept step not yet in a unit is the free slot left of `lo`.
            while matches!(steps.last(), Some(Step::Keep(_)))
                && absorbs(&slots[lo - 1], width(lo - 1, hi))?
            {
                steps.pop();
                lo -= 1;
            }
            while hi < slots.len() && absorbs(&slots[hi], width(lo, hi + 1))? {
                hi += 1;
            }
        }
        let range = slots[lo].span().start..slots[hi - 1].span().end;
        let files = if live(&range).is_empty() {
            Vec::new()
        } else {
            tile(range, cuts)
        };
        steps.push(Step::Rewrite(PlannedUnit {
            slots: lo..hi,
            files,
        }));
        seed = hi;
    }
    Ok(steps)
}

/// Cut `ids`, a seed's live ids, into files where the next row would pass
/// the target, the decoded envelope, or the kind's page-envelope row cap
/// (ADR-0534: a wide part's leaf columns make rows the binding bound),
/// measuring each row once. Returns the id each file after the first
/// starts at, and the budget holding the last file.
fn cut_seed<'g>(
    ctx: &ShardWrite<'g>,
    kind: Kind,
    ids: &[i64],
    columns: usize,
) -> Result<(Vec<i64>, DecodedBudget<'g>)> {
    let mut budget = DecodedBudget::new(ctx.graph, ctx.ts, kind, ctx.target_bytes, columns);
    let cuts = budget.cut(ids)?;
    Ok((cuts, budget))
}

fn span(part: &ShardPart) -> Range<i64> {
    part.id_lo..part.id_hi
}

/// The part of a kept `slot` no dirty id falls in.
fn clean<'s>(slot: &'s Slot, dirty: &[i64]) -> Option<&'s ShardPart> {
    slot.kept()
        .filter(|part| ids_in(dirty, &span(part)).is_empty())
}

/// `range` cut before each of `starts`, ascending ids strictly inside it:
/// the first file starts at `range.start`, each later one at its first id.
fn tile(range: Range<i64>, starts: Vec<i64>) -> Vec<Range<i64>> {
    let mut files = Vec::with_capacity(starts.len() + 1);
    let mut lo = range.start;
    for start in starts {
        files.push(lo..start);
        lo = start;
    }
    files.push(lo..range.end);
    files
}

/// The ids of sorted `ids` in `range`.
fn ids_in<'i>(ids: &'i [i64], range: &Range<i64>) -> &'i [i64] {
    let start = ids.partition_point(|id| *id < range.start);
    let end = start + ids[start..].partition_point(|id| *id < range.end);
    &ids[start..end]
}
