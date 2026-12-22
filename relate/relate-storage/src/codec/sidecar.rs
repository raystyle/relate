//! The `.relate/` sidecar of a folder store (ADR-0406 §3–§5,
//! ADR-0834 §6, ADR-0877): the folder host's engine state beside the
//! store's own files, with the WAL under the hidden `.relate/`.
//!
//! The host's machinery over its one guarded class
//! ([`FolderFiles`](super::folder::FolderFiles)) lives here: the layout
//! vocabulary ([`layout`]), the sidecar manifest and its one probe
//! ([`manifest`]), the guarded-file walk and its stat guards
//! ([`vault`], under the walk-admission exclusion set of
//! [`super::exclude`]), the copy-on-write journal ([`journal`]), the
//! guarded census and the journaled apply ([`checkpoint`]), the
//! stable-id assigner ([`ids`]), and the path policy ([`paths`]).

use relate_core::Result;

use super::exclude::VaultExclusions;
use super::folder::FolderFiles;
use super::ReplayWindow;
#[cfg(not(target_arch = "wasm32"))]
use crate::codec::SnapshotCodecKind;
use crate::StoreTarget;

/// ADR-0623's adoption subsystem: the shape-verdict classification,
/// the adoption refusals and rename error, and the
/// caller-supplied-VFS adapter — the one home for the knowledge both
/// adoptions share. The adoption family rides ungated: the
/// caller-supplied-VFS adoption compiles on wasm32 and speaks the same
/// refusals the native adoption does.
mod adoption;
mod checkpoint;
mod ids;
mod journal;
mod layout;
mod manifest;
mod vault;

pub(crate) use adoption::prepare_legacy_engine_dir_vfs;
// The native adoption's exports: only the native ownership path
// (`relate-storage/src/native_ownership.rs`, itself native-only) reads
// them, so the wasm32 build has no importer.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use adoption::{adoption_refusal, adoption_rename_error, AdoptionVerdict, EngineEntry};
#[cfg(test)]
pub(in crate::codec) use checkpoint::changed_while_open;
pub(in crate::codec) use checkpoint::{
    apply_journaled_delta, changed_while_open_at_lsn, stat_first_census, ApplyDelta, DeltaIntent,
    GuardedFiles, StatFirstCensus,
};
pub(in crate::codec) use ids::{IdAssigner, IdKind};
pub(in crate::codec) use journal::{pending_journal_paths, recover};
#[cfg(test)]
pub(in crate::codec) use layout::LEGACY_MANIFEST;
pub(crate) use layout::{
    engine_dir, engine_dir_probe_error, legacy_sidecar_error, LegacySidecarRepair, SidecarSpelling,
    ENGINE_DIR, LEGACY_ENGINE_DIR, MANIFEST, WAL_DIR,
};
#[cfg(test)]
pub(in crate::codec) use layout::{JOURNAL_DIR, JOURNAL_INTENT, JOURNAL_PREIMAGE, JOURNAL_STAGED};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use manifest::probe_manifest_at;
#[cfg(test)]
pub(in crate::codec) use manifest::MAX_SIDECAR;
pub(crate) use manifest::{
    has_store_files, manifest_exclude, published_checkpoint_lsn, read_manifest_cold,
    read_manifest_core, sidecar_evidence, ManifestProbe, ResolvedSidecar, SidecarCodec,
    SidecarManifest,
};
pub(in crate::codec) use manifest::{probe_sidecar, read_manifest, write_manifest, FileStat};
pub(in crate::codec) use vault::read::{read_bytes, read_walked};
#[cfg(test)]
pub(in crate::codec) use vault::read::{take_read_workers, with_read_workers};
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::codec) use vault::visible_sorted_entries;
#[cfg(test)]
pub(in crate::codec) use vault::DRIFT_PATH_CAP;
pub(in crate::codec) use vault::{file_name, vault_stats, DriftSummary, VaultWalk, WalkedPath};

pub(in crate::codec) fn drift_since_checkpoint(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
) -> Result<DriftSummary> {
    let Some(manifest) = read_manifest(target, class)? else {
        return Ok(DriftSummary::default());
    };
    vault::vault_drift_stat_first(&VaultWalk::new(&*target.vfs(), class), &manifest)
}

/// The folder store's dirty-WAL guard (ADR-0406 §5): with WAL records
/// past the checkpoint LSN, replaying deltas over a store that changed
/// underneath is refused instead of corrupting the base.
pub(in crate::codec) fn check_open_guard(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    window: &ReplayWindow,
) -> Result<()> {
    if window.wal_lsn > window.checkpoint_lsn {
        let drift = drift_since_checkpoint(target, class)?;
        if !drift.is_empty() {
            return Err(class.error(format!(
                "the {} changed on disk while uncheckpointed writes were pending ({drift}); \
                 revert the external edits to replay the pending WAL, or remove {ENGINE_DIR}/wal/ \
                 to discard uncheckpointed writes and load the files on disk",
                class.noun()
            )));
        }
    }
    Ok(())
}

/// The folder store's snapshot bytes, summed from metadata alone — the
/// paths-only walk never fetches content — under the exclusion set the
/// sidecar records (ADR-0804): excluded paths are not the store's data.
/// The cold read never refuses a legacy sidecar an info path has no
/// business refusing, and the sidecar it resolved — whichever spelling —
/// counts by the length of the bytes it read.
pub(in crate::codec) fn snapshot_data_bytes(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    sidecar: Option<&ResolvedSidecar>,
) -> Result<u64> {
    let (exclusions, mut sum) = match sidecar {
        Some(sidecar) => (VaultExclusions::of(&sidecar.manifest.exclude), sidecar.len),
        None => (VaultExclusions::none(), 0),
    };
    for walked in VaultWalk::under(&*target.vfs(), class, &exclusions).paths()? {
        sum = sum.saturating_add(walked.meta.len);
    }
    Ok(sum)
}

/// Whether a caller-supplied VFS target (already known to hold no
/// published sidecar manifest and no WAL at the default VFS prefix) may
/// attach a virtual empty in-memory WAL for read-only loading
/// (ADR-0807): allowed iff neither engine directory (`.relate/wal` nor
/// `.cypherlite/wal`) holds WAL segments.
pub(crate) fn admits_virtual_readonly_wal(target: &StoreTarget) -> Result<bool> {
    let vfs = target.vfs();
    for spelling in SidecarSpelling::ALL {
        if crate::wal::has_segments(&*vfs, spelling.wal_dir())? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Refuse the store reset on a folder store (ADR-0406 §6): its files
/// are hand-authored content — deleting them is the user's call, by
/// hand. The refusal names the store by the noun of the codec its
/// sidecar evidences at either spelling (a store not yet adopted is
/// still a folder store); the reset entry stays codec-neutral.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn refuse_reset(dir: &std::path::Path) -> Result<()> {
    let Some(kind) = manifest::sidecar_kind_at_either(dir) else {
        return Ok(());
    };
    let noun = kind.store_noun();
    Err(relate_core::Error::storage(format!(
        "refusing to reset a {noun} store; delete its {ENGINE_DIR}/ directory (or the legacy \
         {LEGACY_ENGINE_DIR}/ one) and its files by hand"
    )))
}

/// The folder store's one pre-lease entry point (ADR-0406 §3,
/// ADR-0623, ADR-0834 §2): it decides "is this open a folder store,
/// and whose" once, here at the composition site — an explicit request
/// for a folder-store codec, or an engine-written sidecar at
/// **either** spelling, so no pre-lease check depends on the
/// store-layer adoption having happened (the adoption runs last,
/// immediately before the lease) — and the steps below work from that
/// one fact, never re-deriving. The explicit-request guard fires only
/// for a request over a directory carrying a classic codec's
/// root-level store evidence (`graph.json`, a Parquet object family):
/// routing the default WAL into `.relate/` and leasing it would write
/// engine state into another codec's store before `resolve_codec`
/// could refuse the mismatched request. The fact then becomes the
/// pre-lease WAL hint — the sidecar codec, or `None`, no evidence (the
/// classic codecs share one `wal/` layout; a folder of files alone is
/// not a store until it is opened as one).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn prepare_lease(
    path: &std::path::Path,
    requested: Option<SnapshotCodecKind>,
) -> Result<Option<SnapshotCodecKind>> {
    let requested_sidecar = requested.filter(|codec| codec.is_folder_store());
    if let Some(codec) = requested_sidecar {
        if crate::codec::has_classic_store_evidence_at(path)? {
            return Err(relate_core::Error::storage(format!(
                "mixed snapshot codecs: the directory carries snapshot-file evidence; an \
                 explicit {codec} open would create WAL engine state inside it"
            )));
        }
    }
    Ok(requested_sidecar.or_else(|| manifest::sidecar_kind_at_either(path)))
}

#[cfg(test)]
mod tests;
