//! The rewrite unit's writer (ADR-0183 Decision 3, ADR-0534): the files
//! planning cut a unit into, each copying clean rows out of the kept
//! parts' previous shards and encoding the rest.

use super::columns::read_footers;
use super::{ids_in, span, Footers};
use crate::snapshot::native::*;

use std::ops::Range;
use std::sync::Arc;

use crate::codec::parquet::{
    encode_wide_rows, file_ceiling, merge_columns, preflight, with_part_shard_writer_to,
    ColumnType, ShardCursor, ShardError, ShardWriter, VfsChunkReader, COLUMN_CEILING,
    MAX_PROMOTED_KEY_TOTAL_BYTES,
};

/// The index in `kept` of the part whose previous shard holds clean `id`
/// and the unit copies, or `None` to encode it: `id` is dirty, lies in a
/// window (no previous shard), or belongs to a part the unit re-encodes
/// (ADR-0534), which `kept` leaves out. `kept` are sorted and disjoint, so
/// at most one covers `id` — the one predicate every run decision
/// consults. The index is the part's identity: two ids copy from the same
/// shard exactly when their indexes are equal.
fn source(kept: &[&ShardPart], dirty: &[i64], id: i64) -> Option<usize> {
    if dirty.binary_search(&id).is_ok() {
        return None;
    }
    let index = kept
        .partition_point(|part| part.id_lo <= id)
        .checked_sub(1)?;
    (id < kept[index].id_hi).then_some(index)
}

/// What a unit decided about its kept parts, fixed when it is built: the
/// inputs every run decision and copy reads, apart from the cursor the
/// copies advance.
pub(super) struct Inputs<'u> {
    /// The kind this unit rewrites, fixed by its pass.
    kind: Kind,
    /// The kept parts whose previous shards hold the unit's clean rows and
    /// which the unit copies; a part it re-encodes instead is not here
    /// (ADR-0534).
    kept: Vec<&'u ShardPart>,
    dirty: &'u [i64],
    /// Every file of the unit carries these columns: the ones the kept
    /// parts' previous shards carry (ADR-0534; a copied row's values live
    /// only through them) plus the kind's decided columns (ADR-0864), merged
    /// once. Every part of the kind takes the same decision, so the schema
    /// never depends on which id range a file covers.
    columns: Vec<(String, ColumnType)>,
}

/// Writes one rewrite unit's planned files (Decision 3), each copying clean
/// rows out of the kept parts' previous shards and encoding the rest,
/// through one cursor. Every file is a wide part (ADR-0534): its columns
/// carried from the parts it copies and promoted from the rows it encodes.
pub(super) struct UnitWriter<'i, 'u, 'a> {
    ctx: &'i mut ShardWrite<'a>,
    inputs: &'i Inputs<'u>,
    /// The one previous shard held open.
    open: Option<OpenShard>,
}

/// What a unit copies and re-encodes (ADR-0534): the columns its copied
/// parts' previous shards carry — a copied row's values live only through
/// them — and the kept parts it copies; the rest it re-encodes.
struct Carried<'p> {
    columns: Vec<(String, ColumnType)>,
    copied: Vec<&'p ShardPart>,
}

/// The previous shard the cursor reads: that of the kept part at `part`.
struct OpenShard {
    part: usize,
    cursor: ShardCursor,
}

impl<'u> Inputs<'u> {
    /// What the unit decided about `kept`, read once per unit and shared
    /// by every file task of the unit (ADR-0844).
    pub(super) fn new(
        ctx: &ShardWrite<'_>,
        kind: Kind,
        kept: &[&'u ShardPart],
        dirty: &'u [i64],
        footers: &mut Footers,
        decided: Arc<super::columns::Decision>,
    ) -> Result<Self> {
        let carried = Self::carried_columns(ctx, kind, kept, footers)?;
        // The unit carries its carried columns plus the kind's decided
        // columns — the wide schema with no promoted columns when none
        // promote (ADR-0534, ADR-0864).
        let columns = merge_columns(&carried.columns, decided.columns.clone(), decided.cap);
        Ok(Self {
            kind,
            kept: carried.copied,
            dirty,
            columns,
        })
    }

    /// The unit's carried columns and its kept parts, each marked for
    /// copy or re-encode (ADR-0534): the checkpoint reads every kept
    /// part's schema from its file and merges them; a part whose column
    /// disagrees with the unit's is re-encoded, its rows reground from
    /// the live graph, and a union wider than the column ceiling or heavier
    /// than the key-name budget re-encodes every part, the columns then
    /// coming from the decided columns alone.
    /// Every part is wide since ADR-0553, so every kept part carries a
    /// footer to read.
    fn carried_columns<'p>(
        ctx: &ShardWrite<'_>,
        kind: Kind,
        kept: &[&'p ShardPart],
        footers: &mut Footers,
    ) -> Result<Carried<'p>> {
        // Every kept part's footer is read once per checkpoint, whoever asks.
        read_footers(ctx, kind, kept.iter().copied(), footers)?;
        let mut carried = std::collections::BTreeMap::new();
        let mut copied = Vec::with_capacity(kept.len());
        for part in kept {
            // A kept part's rows are re-read, not re-derived (ADR-0534),
            // so its columns carry forward unchanged.
            let columns = &footers[&part.path];
            let disagrees = columns
                .iter()
                .any(|(key, ty)| carried.get(key).is_some_and(|held| *held != *ty));
            if !disagrees {
                carried.extend(columns.iter().cloned());
                copied.push(*part);
            }
        }
        let columns: Vec<(String, ColumnType)> = carried.into_iter().collect();
        // A union over the column ceiling, or whose names together pass the
        // key-name budget (ADR-0864), is not carried: the unit re-encodes
        // every part from the decided columns.
        let key_bytes: usize = columns.iter().map(|(key, _)| key.len()).sum();
        if columns.len() > COLUMN_CEILING || key_bytes > MAX_PROMOTED_KEY_TOTAL_BYTES {
            return Ok(Carried {
                columns: Vec::new(),
                copied: Vec::new(),
            });
        }
        Ok(Carried { columns, copied })
    }
}

impl<'i, 'u, 'a> UnitWriter<'i, 'u, 'a> {
    pub(super) fn new(ctx: &'i mut ShardWrite<'a>, inputs: &'i Inputs<'u>) -> Self {
        Self {
            ctx,
            inputs,
            open: None,
        }
    }

    /// Write one planned `file` of the unit: the part, or the parts it was
    /// halved into on an envelope miss, in id order.
    pub(super) fn write(&mut self, file: &Range<i64>, all_ids: &[i64]) -> Result<Vec<ShardPart>> {
        self.write_file(file.clone(), ids_in(all_ids, file))
    }

    /// Write `ids`, the live ids in `file`, as one part. A file of more than
    /// one id goes into a sink capped at the target, so a file over the
    /// target misses its envelope like one over the file ceiling or the
    /// reader's preflight, and is halved. A single row is capped by the file
    /// ceiling alone, so it can be written over the target. Every other
    /// failure fails the checkpoint, the refusal of a file with no rows
    /// included, which `build_file` raises before any halving.
    fn write_file(&mut self, file: Range<i64>, ids: &[i64]) -> Result<Vec<ShardPart>> {
        let one_row = ids.len() == 1;
        let cap = if one_row {
            file_ceiling()
        } else {
            self.ctx.file_cap()
        };
        match self.build_file(&file, ids, cap) {
            Ok(part) => Ok(vec![part]),
            Err(ShardError::Envelope(_)) if !one_row => {
                // Both halves start behind the cursor the missed file left.
                self.open = None;
                self.split_ids(file, ids)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Halve `ids` at its middle id and write each half, halved again on an
    /// envelope miss, like a planned file. `ids` must be at least two,
    /// strictly ascending and inside `file`, as the ids of a file
    /// [`write_file`](Self::write_file) halves are: then the middle id lies
    /// strictly inside `file`, and the two non-empty halves tile it.
    fn split_ids(&mut self, file: Range<i64>, ids: &[i64]) -> Result<Vec<ShardPart>> {
        debug_assert!(ids.len() >= 2 && ids.is_sorted_by(|a, b| a < b));
        debug_assert!(file.start <= ids[0] && ids[ids.len() - 1] < file.end);
        let (left, right) = ids.split_at(ids.len() / 2);
        let mid = right[0];
        let mut out = self.write_file(file.start..mid, left)?;
        out.extend(self.write_file(mid..file.end, right)?);
        Ok(out)
    }

    /// Write `ids` as one file of at most `cap` bytes: runs of copied
    /// clean rows and encoded rows through one writer, never a file per
    /// run. The file carries its columns — carried from the parts it
    /// copies plus the promoted keys of the rows it encodes — decided
    /// before the writer opens, the schema the writer and the batch
    /// builders share (ADR-0534). A file with no rows is refused before
    /// the writer closes, so before any envelope miss could halve it:
    /// publishing it would leave a manifest `read_manifest` rejects.
    fn build_file(
        &mut self,
        file: &Range<i64>,
        ids: &[i64],
        cap: u64,
    ) -> std::result::Result<ShardPart, ShardError> {
        let (graph, ts) = (self.ctx.graph, self.ctx.ts);
        let Inputs {
            kind,
            kept,
            dirty,
            columns,
        } = self.inputs;
        let kind = *kind;
        // ADR-0534: the rows the file encodes are its dirty and new ids
        // plus the rows of a kept part the unit re-encodes; `source` is
        // the one predicate — a copyable part or `None` to encode.
        let runs: Vec<(&[i64], Option<usize>)> = ids
            .chunk_by(|a, b| source(kept, dirty, *a) == source(kept, dirty, *b))
            .map(|run| (run, source(kept, dirty, run[0])))
            .collect();
        let vfs = Arc::clone(&self.ctx.target.vfs);
        let (inputs, open) = (self.inputs, &mut self.open);
        publish_candidate(self.ctx, kind, file, columns, cap, |writer| {
            let mut written = 0;
            for (run, part) in runs {
                written += match part {
                    Some(part) => copy(open, &vfs, inputs, part, run, writer)?,
                    None => encode_wide_rows(writer, graph, ts, kind, run, columns)?,
                };
            }
            if written == 0 {
                return Err(ShardError::Fatal(Error::storage(format!(
                    "Parquet shard [{}, {}) would hold no rows",
                    file.start, file.end
                ))));
            }
            Ok(written)
        })
    }
}

/// The one candidate-publication protocol every shard file runs
/// (ADR-0183): reserve a candidate under `file`, open its writer
/// under `columns` at `cap`, run `write` — which takes the writer — then
/// fsync the file and the kind's directory, preflight what a reader runs,
/// and stat the published file. The candidate is discarded, its failure
/// passed through, when any step refuses.
fn publish_candidate(
    ctx: &mut ShardWrite<'_>,
    kind: Kind,
    file: &Range<i64>,
    columns: &[(String, ColumnType)],
    cap: u64,
    write: impl FnOnce(
        &mut ShardWriter<&mut crate::vfs::CappedVfsWriter<'_>>,
    ) -> std::result::Result<usize, ShardError>,
) -> std::result::Result<ShardPart, ShardError> {
    let (path, mut output) = reserve_candidate(ctx, kind, file)?;
    let result =
        with_part_shard_writer_to(&mut *output, kind, columns, cap, write).and_then(|rows| {
            output.sync_all().map_err(ShardError::Fatal)?;
            ctx.target
                .vfs
                .sync_dir(kind.dir())
                .map_err(ShardError::Fatal)?;
            Ok(rows)
        });
    drop(output);
    let result = result.and_then(|rows| {
        let source = VfsChunkReader::open(Arc::clone(&ctx.target.vfs), &path, file_ceiling())
            .map_err(ShardError::Fatal)?;
        preflight(source).map_err(ShardError::Envelope)?;
        Ok(rows)
    });
    match result {
        Ok(rows) => {
            let bytes = ctx
                .target
                .vfs
                .metadata(&path)
                .map_err(ShardError::Fatal)?
                .len;
            Ok(ShardPart {
                path,
                id_lo: file.start,
                id_hi: file.end,
                rows: rows as u64,
                bytes,
            })
        }
        Err(error) => Err(discard_candidate(ctx, &path, error)),
    }
}

fn reserve_candidate(
    ctx: &mut ShardWrite<'_>,
    kind: Kind,
    file: &Range<i64>,
) -> std::result::Result<(String, Box<dyn crate::vfs::VfsFile>), ShardError> {
    ctx.anchor.ensure(ctx.target).map_err(ShardError::Fatal)?;
    let target = ctx.target;
    let dir = kind.dir();
    prepare_object_dir(target, dir, "shard directory").map_err(ShardError::Fatal)?;
    let (path, output) = reserve_exclusive(
        &*target.vfs,
        || ShardName::random(kind, file.start, file.end).map(|name| name.path()),
        ctx.owned,
        "Parquet shard part",
    )
    .map_err(ShardError::Fatal)?;
    Ok((path, output))
}

fn discard_candidate(ctx: &mut ShardWrite<'_>, path: &str, error: ShardError) -> ShardError {
    match ctx.target.vfs.remove_file(path) {
        Ok(()) => {
            ctx.owned.retain(|owned| owned != path);
            error
        }
        Err(cleanup) => ShardError::Fatal(Error::storage(format!(
            "{error:?}; could not remove failed Parquet candidate {path}: {cleanup}"
        ))),
    }
}

/// Copy `run`, clean ids of the kept part at `part`, out of its previous
/// shard. The held cursor serves the same part again: a unit's runs
/// ascend, and a halved file drops it before its halves, which start
/// behind it. Any other held shard is dropped before the next is read, so
/// at most one is held, and a failed copy consumes the cursor and holds
/// none.
fn copy<W: std::io::Write + Send + crate::codec::parquet::OutputLimit>(
    open: &mut Option<OpenShard>,
    vfs: &Arc<dyn crate::vfs::Vfs>,
    inputs: &Inputs<'_>,
    part: usize,
    run: &[i64],
    writer: &mut ShardWriter<W>,
) -> std::result::Result<usize, ShardError> {
    let held = open.take().filter(|open| open.part == part);
    let cursor = match held {
        Some(open) => open.cursor,
        None => {
            let kept = inputs.kept[part];
            ShardCursor::open(Arc::clone(vfs), &kept.path, inputs.kind, span(kept))?
        }
    };
    let cursor = cursor.take(run, writer)?;
    *open = Some(OpenShard { part, cursor });
    Ok(run.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::parquet::MAX_PROMOTED_KEY_BYTES;
    use crate::memory_store;
    use relate_executor::Graph;

    fn part(path: &str, lo: i64) -> ShardPart {
        ShardPart {
            path: path.to_owned(),
            id_lo: lo,
            id_hi: lo + 1,
            rows: 1,
            bytes: 1,
        }
    }

    /// `count` distinct promoted columns whose names are `len` bytes each.
    fn columns(tag: &str, count: usize, len: usize) -> Vec<(String, ColumnType)> {
        (0..count)
            .map(|i| {
                (
                    format!("{tag}{i:03}{}", "k".repeat(len - 4 - tag.len())),
                    ColumnType::Int,
                )
            })
            .collect()
    }

    /// The carried columns are mandatory for the rows a unit copies, but their
    /// names repeat in every footer: two kept parts that are each within the
    /// total key-name budget can still carry more than it between them, which
    /// a one-row file's footer cannot take (ADR-0086). Such a union is
    /// re-encoded from the decided columns, like a union over the ceiling.
    #[test]
    fn a_carried_union_over_the_key_budget_is_re_encoded() {
        let store = memory_store();
        let graph = Graph::default();
        let mut owned = Vec::new();
        let anchor = AnchorState::noop();
        let ctx = ShardWrite::new(
            &store,
            &graph,
            1,
            1 << 20,
            Rewrite::Incremental,
            &mut owned,
            &anchor,
        );
        let (a, b) = (part("a", 0), part("b", 1));
        // 20 columns of the largest name size per part: 1.3 MiB each, 2.6 MiB
        // together against the 2 MiB budget, 40 columns against the ceiling.
        let mut footers = Footers::new();
        footers.insert("a".into(), columns("a", 20, MAX_PROMOTED_KEY_BYTES));
        footers.insert("b".into(), columns("b", 20, MAX_PROMOTED_KEY_BYTES));
        let kept = [&a, &b];
        let carried = Inputs::carried_columns(&ctx, Kind::Node, &kept, &mut footers).unwrap();
        assert!(carried.columns.is_empty() && carried.copied.is_empty());

        // Within the budget the same shape is carried whole.
        let mut footers = Footers::new();
        footers.insert("a".into(), columns("a", 10, MAX_PROMOTED_KEY_BYTES));
        footers.insert("b".into(), columns("b", 10, MAX_PROMOTED_KEY_BYTES));
        let carried = Inputs::carried_columns(&ctx, Kind::Node, &kept, &mut footers).unwrap();
        assert_eq!(carried.columns.len(), 20);
        assert_eq!(carried.copied.len(), 2);
    }
}
