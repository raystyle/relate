//! The folder store's checkpoint passes (ADR-0406 §5, ADR-0834 §6): the
//! guarded census with its external-write guard, and the copy-on-write
//! journaled apply that publishes the planned files and the manifest.

use std::collections::{BTreeMap, BTreeSet};

use relate_core::Result;

use super::journal;
use super::layout::ENGINE_DIR;
use super::manifest::{read_manifest, write_manifest, SidecarManifest};
use super::vault::read::read_bytes;
use super::vault::{walked_drift_stat_first, DriftSummary, VaultWalk, WalkedPath};
use crate::codec::folder::FolderFiles;
use crate::vfs::{atomic_write_batch, Vfs};
use crate::StoreTarget;

/// The guarded files by raw on-disk path, with their bytes.
pub(in crate::codec) type GuardedFiles = BTreeMap<String, Vec<u8>>;

pub(in crate::codec) struct StatFirstCensus {
    pub(in crate::codec) previous: Option<SidecarManifest>,
    pub(in crate::codec) paths: Vec<WalkedPath>,
    pub(in crate::codec) views: Vec<String>,
}

pub(in crate::codec) enum DeltaIntent<'a> {
    Write(&'a str, &'a [u8]),
    Delete(&'a str),
}

impl<'a> DeltaIntent<'a> {
    fn path(&self) -> &'a str {
        match self {
            Self::Write(path, _) | Self::Delete(path) => path,
        }
    }
}

pub(in crate::codec) struct ApplyDelta<'a> {
    pub(in crate::codec) preimage_paths: &'a BTreeSet<String>,
    pub(in crate::codec) intents: &'a [DeltaIntent<'a>],
}

fn wal_has_uncheckpointed_writes(target: &StoreTarget, checkpoint_lsn: u64) -> Result<bool> {
    let (wal_vfs, wal_prefix) = target.wal_vfs();
    let wal = crate::wal::Wal::open_readonly_checkpointed(
        wal_vfs,
        wal_prefix,
        checkpoint_lsn,
        relate_core::Error::WAL_PAYLOAD_CAP_BYTES,
    )?;
    Ok(wal.lsn > checkpoint_lsn)
}

pub(in crate::codec) fn stat_first_census(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
) -> Result<StatFirstCensus> {
    let previous = read_manifest(target, class)?;
    let vfs = target.vfs();
    let (paths, views) = VaultWalk::new(&*vfs, class).walked_both()?;
    if let Some(previous) = &previous {
        let drift = walked_drift_stat_first(&*vfs, class, &paths, previous)?;
        if !drift.is_empty() {
            return Err(changed_while_open_at_lsn(
                target,
                class,
                &drift,
                previous.checkpoint_lsn,
            )?);
        }
    }
    Ok(StatFirstCensus {
        previous,
        paths,
        views,
    })
}

pub(in crate::codec) fn changed_while_open_at_lsn(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    drift: &DriftSummary,
    checkpoint_lsn: u64,
) -> Result<relate_core::Error> {
    Ok(changed_while_open(
        class,
        drift,
        wal_has_uncheckpointed_writes(target, checkpoint_lsn)?,
    ))
}

/// The external-write guard's refusal (ADR-0406 §5): a guarded file
/// changed on disk while the store was open.
pub(in crate::codec) fn changed_while_open(
    class: &FolderFiles<'_>,
    drift: &DriftSummary,
    wal_dirty: bool,
) -> relate_core::Error {
    let detail = if drift.is_empty() {
        String::new()
    } else {
        format!(" ({drift})")
    };
    if wal_dirty {
        class.error(format!(
            "the {} changed on disk while the database was open{detail} with uncheckpointed \
             writes pending in {ENGINE_DIR}/wal/; revert the external edits to checkpoint or \
             reopen, or close the database and remove {ENGINE_DIR}/wal/ to discard uncheckpointed \
             writes and load the files on disk (concurrent writers are not merged)",
            class.noun()
        ))
    } else {
        class.error(format!(
            "the {} changed on disk while the database was open{detail}; close the database and \
             reopen to load your edits (concurrent writers are not merged)",
            class.noun()
        ))
    }
}

enum PreimageTarget<'a> {
    Delete(&'a str),
    Overwrite(&'a str, &'a [u8]),
}

impl<'a> PreimageTarget<'a> {
    fn path(&self) -> &'a str {
        match self {
            Self::Delete(path) | Self::Overwrite(path, _) => path,
        }
    }
}

pub(in crate::codec) fn apply_journaled_delta(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    graph: &dyn relate_engine_api::GraphExport,
    delta: ApplyDelta<'_>,
    manifest: SidecarManifest,
) -> Result<SidecarManifest> {
    let vfs = target.vfs();
    let mut seen = BTreeSet::new();
    let mut deletable = Vec::new();
    let mut targets: Vec<PreimageTarget<'_>> = Vec::with_capacity(delta.intents.len());
    let mut to_write: Vec<(&str, &[u8])> = Vec::new();
    for intent in delta.intents {
        let path = intent.path();
        if !seen.insert(path) {
            return Err(class.error(format!("checkpoint delta names '{path}' more than once")));
        }
        match *intent {
            DeltaIntent::Delete(path) => {
                if !delta.preimage_paths.contains(path) {
                    return Err(class.error(format!(
                        "checkpoint delta deletes '{path}', which is not in the checkpoint pre-image"
                    )));
                }
                deletable.push(path.to_owned());
                targets.push(PreimageTarget::Delete(path));
            }
            DeltaIntent::Write(path, bytes) => {
                if delta.preimage_paths.contains(path) {
                    targets.push(PreimageTarget::Overwrite(path, bytes));
                } else {
                    to_write.push((path, bytes));
                }
            }
        }
    }
    let to_read: Vec<&str> = targets.iter().map(PreimageTarget::path).collect();
    let old_bytes = read_bytes(&*vfs, &to_read)?;
    let mut staged: Vec<(&str, Vec<u8>)> = Vec::new();
    for (target_item, old) in targets.into_iter().zip(old_bytes) {
        match target_item {
            PreimageTarget::Delete(path) => staged.push((path, old)),
            PreimageTarget::Overwrite(path, new_bytes) => {
                if old.as_slice() != new_bytes {
                    staged.push((path, old));
                    to_write.push((path, new_bytes));
                }
            }
        }
    }
    to_write.sort_by_key(|(path, _)| *path);
    let preimage: Vec<&str> = delta.preimage_paths.iter().map(String::as_str).collect();
    let staged_refs: Vec<(&str, &[u8])> = staged.iter().map(|(p, b)| (*p, b.as_slice())).collect();
    journal::stage_prepared(target, class, &preimage, &staged_refs, &manifest)?;
    let vfs = &*vfs;
    if !deletable.is_empty() {
        vfs.remove_files(&deletable)
            .map_err(|e| class.error(format!("removing files: {e}")))?;
    }
    atomic_write_batch(vfs, &to_write)?;
    prune_emptied_dirs(vfs, class, &deletable)?;
    let manifest = manifest.with_recorded_mtimes(vfs, to_write.iter().map(|(path, _)| *path))?;
    write_manifest(vfs, class, &manifest)?;
    crate::schema_files::finish_checkpoint(target, graph, manifest.ontology.as_deref())?;
    journal::clear(target, class)?;
    Ok(manifest)
}

/// Remove every directory the deletions left empty, deepest first, up to
/// the store root: a label directory whose files are all gone goes with
/// them. A directory still holding anything — an attachment, a hidden
/// file, a file the walk excludes — is the user's and stays.
fn prune_emptied_dirs(vfs: &dyn Vfs, class: &FolderFiles<'_>, deleted: &[String]) -> Result<()> {
    let mut dirs: Vec<&str> = deleted.iter().flat_map(|path| ancestors(path)).collect();
    dirs.sort_by(|a, b| {
        b.matches('/')
            .count()
            .cmp(&a.matches('/').count())
            .then(b.cmp(a))
    });
    dirs.dedup();
    for dir in dirs {
        if vfs.exists(dir)? && vfs.list_dir(dir)?.is_empty() {
            vfs.remove_dir_all(dir)
                .map_err(|e| class.error(format!("removing empty directory {dir}: {e}")))?;
        }
    }
    Ok(())
}

/// Every proper ancestor directory of a store-relative path, nearest
/// first.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/')
        .map(move |(at, _)| &path[..at])
        .rev()
}
