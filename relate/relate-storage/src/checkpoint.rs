//! Checkpoint publication: the entry points that freeze a cut's image and
//! dump it through the codec, plus the WAL/snapshot metadata the write path
//! and the open read back. Keeps publication out of the crate's largest
//! module (`snapshot`); the sharded writer a cut steers is reached solely
//! through `codec_ops`'s Parquet row.

use relate_core::Result;
use relate_engine_api::CheckpointDirtyMarks;

use crate::codec::cut::{CheckpointCut, Rewrite};
use crate::wal::Wal;
use crate::{codec, StoreTarget};

pub fn checkpoint(
    target: &StoreTarget,
    graph: &dyn CheckpointDirtyMarks,
    ontology: Option<&str>,
) -> Result<crate::version::PublishedMarker> {
    checkpoint_with_lsn(target, graph, 0, ontology)
}

/// [`checkpoint`] with an explicit checkpoint LSN. The convenience
/// wrappers' admission resolution (ADR-0804): the sidecar's recorded
/// set — the set the graph's own load walked under — falling back to
/// the config's declared list for a store with no sidecar yet. Right
/// exactly for callers whose graph came from this store's own latest
/// load (the migrate-on-open path, the tests); a caller whose load
/// resolved a DIFFERENT set (an edited `relate.yaml` between the load
/// and this checkpoint) must call [`checkpoint_at`] with that set
/// instead.
pub fn checkpoint_with_lsn(
    target: &StoreTarget,
    graph: &dyn CheckpointDirtyMarks,
    checkpoint_lsn: u64,
    ontology: Option<&str>,
) -> Result<crate::version::PublishedMarker> {
    // A store with no sidecar YET falls back to the config's declared
    // list — a fresh destination whose carry (ADR-0719 decision 1)
    // plants the contract before the checkpoint runs. A config that
    // fails to read or parse refuses the checkpoint (never an
    // empty-set default over a broken contract); no config at all is
    // the absent-contract default — nothing excluded.
    let markdown_exclude = match crate::codec::sidecar::manifest_exclude(target)? {
        Some(recorded) => recorded,
        None => crate::store_config::peek_vfs_config(&*target.vfs())?
            .exclude()
            .to_vec(),
    };
    checkpoint_at(
        target,
        graph,
        checkpoint_lsn,
        graph.commit_ts(),
        ontology,
        &markdown_exclude,
    )
}

/// Snapshot of rows visible at `snapshot_ts` (ADR-0020 / ADR-0022 / ADR-0050),
/// for a caller that holds no concurrent writer: the checkpoint takes its
/// own image.
///
/// `ontology` is the store's current ontology document (ADR-0120), opaque
/// to storage: the Parquet codec publishes it as an immutable
/// `ontology/<128-bit-hex>.json` object selected by a v4 manifest, the JSON
/// codec inlines it in `graph.json` at the ontology encoding; `None` keeps
/// both codecs at the previous format. It is frozen into the cut with the
/// image, so the dump serves the document of its own cut.
pub fn checkpoint_at(
    target: &StoreTarget,
    graph: &dyn CheckpointDirtyMarks,
    checkpoint_lsn: u64,
    snapshot_ts: u64,
    ontology: Option<&str>,
    markdown_exclude: &[String],
) -> Result<crate::version::PublishedMarker> {
    // The session's markdown admission set (ADR-0804) is the CALLER's
    // — the set the graph being dumped was loaded under — an explicit
    // argument, never inferred here: an inference from the sidecar
    // would walk the census under the last checkpoint's record while
    // the caller's load resolved differently (an edited `relate.yaml`
    // between the load and this checkpoint), the exact mismatch
    // ADR-0804's session-set rule exists to prevent. Callers that
    // just loaded under the sidecar's own record pass it via the
    // [`checkpoint_with_lsn`] convenience; the migrate path and the
    // write engine thread the open's resolved set.
    let cut = CheckpointCut::take(
        graph,
        checkpoint_lsn,
        snapshot_ts,
        ontology,
        Rewrite::Coalesce,
        markdown_exclude.to_vec(),
    )?;
    checkpoint_at_image(target, &cut)
}

/// The same dump at a cut the caller already froze (ADR-0643):
/// [`CheckpointCut::take`] took the image — and the ontology document —
/// from the graph under the checkpoint's exclusive pin, and the graph is
/// read at the cut's snapshot timestamp under a snapshot pin. A failed dump
/// hands the image's dirty ids back, so the next checkpoint still covers
/// them.
///
/// `rewrite` picks the shard writer's policy: [`Rewrite::Coalesce`] absorbs
/// clean neighbours into each rewritten unit (ADR-0183 Decision 2), while
/// [`Rewrite::Incremental`] rewrites only the parts a dirty id seeds and
/// leaves every clean part untouched (ADR-0022 Decision 2), so a rotation
/// mid-load re-reads no clean shard. A whole-image codec has one image to
/// rewrite and ignores it.
pub fn checkpoint_at_image(
    target: &StoreTarget,
    cut: &CheckpointCut<'_>,
) -> Result<crate::version::PublishedMarker> {
    // The codec vocabulary's one behavioral surface (see `codec::codec_ops`):
    // a codec's writer is one table entry, not an arm here. The failed-dump
    // marks hand-back is the cut's own protocol. The returned marker is the
    // typed one the dump stamped (see `CheckpointDump`), so a caller that
    // must name the published marker records the fact, never a prediction.
    cut.dump_with_marks(|| (codec::codec_ops(target.snapshot_codec()).dump)(target, cut))
}

/// Create an empty WAL positioned at `checkpoint_lsn` (ADR-0156).
///
/// A later open replays nothing and the next commit is `checkpoint_lsn + 1`.
/// The caller has already published a snapshot at that LSN.
pub fn init_empty_wal(target: &StoreTarget, checkpoint_lsn: u64) -> Result<()> {
    let (vfs, prefix) = target.wal_vfs();
    let _wal = Wal::open(vfs, prefix, checkpoint_lsn)?;
    Ok(())
}

pub fn snapshot_data_bytes(target: &StoreTarget) -> Result<u64> {
    // The codec vocabulary's one behavioral surface (see `codec::codec_ops`):
    // a codec's sizer is one table entry, not an arm here.
    (codec::codec_ops(target.snapshot_codec()).snapshot_data_bytes)(target)
}

/// Whether the store has already published a checkpoint image — the
/// codec's own presence probe, one table entry per codec (the classic
/// codecs' root `manifest.json`, the markdown codec's `.relate/`
/// sidecar). The no-op checkpoint skip consults it (ADR-0646): a
/// checkpoint whose WAL holds nothing uncheckpointed over a published
/// snapshot has nothing to write.
pub fn has_published_snapshot(target: &StoreTarget) -> Result<bool> {
    // The codec vocabulary's one behavioral surface (see `codec::codec_ops`):
    // the published-image probe is one table entry, not an arm here.
    (codec::codec_ops(target.snapshot_codec()).has_published_snapshot)(target)
}

/// Published checkpoint LSN, or 0 when the store has no manifest yet.
///
/// Reads the LSN the codec's published image records, through the
/// codec's ops-table row: the classic codecs' root envelope (`codec`,
/// `checkpoint_lsn`, `commit_ts`), a markdown or folder store's
/// `.relate/` sidecar manifest. `0` when nothing is published yet.
pub fn published_checkpoint_lsn(target: &StoreTarget) -> Result<u64> {
    Ok((codec::codec_ops(target.snapshot_codec()).published_checkpoint_lsn)(target)?.unwrap_or(0))
}
