//! The copy-on-write checkpoint journal (ADR-0406 §5, ADR-0834 §6).
//!
//! Before a checkpoint overwrites or deletes the first guarded file,
//! the current content of every to-be-touched file is copied under
//! `.relate/checkpoint-journal/.staged/<relpath>` and the *intent* —
//! the full new manifest — is written atomically into the journal. A
//! journal an older engine wrote staged at
//! `.relate/checkpoint-journal/<relpath>` and recovers too. An open
//! that finds a journal therefore knows the mismatch it may see is an
//! engine crash, not an external edit, and either rolls forward (the
//! store already matches the intent: publish it) or back (restore the
//! journaled contents, remove the new files, and let the WAL replay as
//! normal over the old base).
//!
//! A journal is store content a shared or cloned folder can carry from
//! another source, so recovery touches only what the engine provably
//! owns ([`Owned`]): a rollback overwrites or deletes a file only when
//! its current bytes are ones a checkpoint of this store recorded, and
//! otherwise refuses the open naming the file, before any write.

use super::super::exclude::VaultExclusions;
use super::super::paths::{
    aliased_parent, check_store_path, is_reserved_root_file, metadata_if_present,
};
use super::layout::{ENGINE_DIR, JOURNAL_DIR, JOURNAL_INTENT, JOURNAL_PREIMAGE, JOURNAL_STAGED};
use super::manifest::{read_manifest, write_manifest, SidecarManifest};
use super::vault::{engine_entries, file_name, stats_drift, vault_stats, VaultWalk};
use crate::codec::folder::FolderFiles;
use crate::vfs::{atomic_write, atomic_write_batch, read_to_vec, virt_join, Vfs, VfsEntryKind};
use crate::StoreTarget;
use relate_core::Result;
use std::collections::{BTreeMap, BTreeSet};

/// Recover a pending journaled checkpoint, if any (ADR-0406 §5), over
/// the store's guarded class.
pub(in crate::codec) fn recover(target: &StoreTarget, family: &FolderFiles<'_>) -> Result<()> {
    let vfs = target.vfs();
    trust_journal_dirs(&*vfs, family)?;
    if !vfs.exists(JOURNAL_DIR)? {
        return Ok(());
    }
    if vfs.exists(JOURNAL_INTENT)? {
        let intent = read_intent(&*vfs, family)?;
        // The crashed checkpoint walked under the exclusion set its own
        // intent manifest records (ADR-0804) — the recovery walk
        // compiles the same set, so the roll-forward comparison sees
        // exactly the file class the intent's stats were recorded over.
        let exclusions = VaultExclusions::of(&intent.exclude);
        let files = VaultWalk::under(&*vfs, family, &exclusions).vault()?;
        if stats_drift(&vault_stats(&files), &intent, family).is_empty() {
            let paths: Vec<String> = intent.files.keys().cloned().collect();
            let published = intent.with_recorded_mtimes(&*vfs, &paths)?;
            write_manifest(&*vfs, family, &published)?;
        } else {
            let owned = Owned {
                intent: &intent,
                published: read_manifest(target, family)?,
            };
            rollback(&*vfs, &owned, family)?;
        }
    }
    // A journal without an intent crashed before any store write: the
    // store is untouched and the old manifest still governs. The journal
    // leaves through the same removal a successful checkpoint's clear
    // performs — the one journal-removal spelling.
    clear(target, family)
}

/// Every path a pending checkpoint names — the files its intent records
/// and the files its pre-image held — or `None` when no intent is
/// pending: the paths the recovery walk must admit beside the class's
/// selection (ADR-0863), so a file the crashed checkpoint was to delete
/// still counts as on disk.
pub(in crate::codec) fn pending_journal_paths(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
) -> Result<Option<BTreeSet<String>>> {
    let vfs = target.vfs();
    trust_journal_dirs(&*vfs, class)?;
    if !vfs.exists(JOURNAL_INTENT)? {
        return Ok(None);
    }
    let intent = read_intent(&*vfs, class)?;
    let mut paths = read_preimage(&*vfs, class)?;
    paths.extend(intent.files.into_keys());
    Ok(Some(paths))
}

/// The journal's own directory chain — the engine directory, the
/// journal, its staged subtree — proven plain directories by the VFS's
/// no-follow stat before recovery probes, reads or enumerates anything
/// under it. The journal is store content a clone can carry from an
/// untrusted source, and every VFS read below it follows a symlinked
/// directory: a `.staged -> ~/.ssh` link would have the rollback copy
/// host files into the store root. An absent directory ends the chain
/// (nothing beyond it exists to redirect); a directory present in any
/// other shape is refused naming it. [`aliased_parent`] polices a
/// record key's parents; this is the inclusive chain of the journal's
/// own fixed directories, which no key names.
fn trust_journal_dirs(vfs: &dyn Vfs, class: &FolderFiles<'_>) -> Result<()> {
    for dir in [ENGINE_DIR, JOURNAL_DIR, JOURNAL_STAGED] {
        let Some(meta) = metadata_if_present(vfs, dir)? else {
            return Ok(());
        };
        if meta.kind != VfsEntryKind::Dir {
            return Err(class.error(format!(
                "checkpoint journal directory {dir} is not a plain directory (symlinks refused)"
            )));
        }
    }
    Ok(())
}

/// The pending intent, in the sidecar manifest's one wire type, every
/// file it names trusted as a store path ([`trust_journal_path`]).
fn read_intent(vfs: &dyn Vfs, class: &FolderFiles<'_>) -> Result<SidecarManifest> {
    let intent: SidecarManifest = read_record(vfs, class, JOURNAL_INTENT)?;
    for path in intent.files.keys() {
        trust_journal_path(vfs, class, JOURNAL_INTENT, path)?;
    }
    Ok(intent)
}

/// A store path an on-disk journal record names, trusted before
/// recovery stats, writes or deletes it: the records are store content
/// a clone can carry from an untrusted source, so each path must pass
/// the store path rule ([`check_store_path`]: canonical, root-relative,
/// no hidden directory, no engine directory) and reach the root
/// through plain directories only ([`aliased_parent`], the VFS's
/// no-follow stat) — a `..` key or a key under a symlinked directory
/// would reach a host file outside the store. Refused naming the
/// record and the key.
fn trust_journal_path(
    vfs: &dyn Vfs,
    class: &FolderFiles<'_>,
    record: &str,
    path: &str,
) -> Result<()> {
    if let Err(reason) = check_store_path(path) {
        return Err(class.error(format!(
            "checkpoint journal record {record} names '{path}', which is not a store path: \
             {reason}"
        )));
    }
    if let Some(parent) = aliased_parent(vfs, path)? {
        return Err(class.error(format!(
            "checkpoint journal record {record} names '{path}', whose parent '{parent}' is not \
             a plain directory (symlinks refused)"
        )));
    }
    Ok(())
}

/// The files recovery may overwrite or delete: the stats the engine
/// recorded for the files it wrote — the interrupted checkpoint's
/// intent (what its apply writes) and the sidecar published before it
/// (the guarded files as the checkpoint found them). A genuine crash
/// leaves every file it touched either as it was (the published stat)
/// or as the apply wrote it (the intent's), or gone; a journal planted
/// beside files no checkpoint of this store wrote — a local `.env`, an
/// untracked note — names bytes neither records.
struct Owned<'a> {
    intent: &'a SidecarManifest,
    published: Option<SidecarManifest>,
}

impl Owned<'_> {
    /// Refuse, before recovery writes anything, a `path` the engine
    /// cannot prove it owns: present with bytes no recorded stat
    /// matches, or present in any shape but a plain file. An absent path
    /// needs no proof — nothing there is lost — except a store-reserved
    /// root file (the store config, the committed ontology): no
    /// checkpoint ever writes one, so recovery creates none, and
    /// overwrites or deletes one only when a recorded stat (which only a
    /// sidecar guarding the store's own files carries) matches it.
    fn check(&self, vfs: &dyn Vfs, class: &FolderFiles<'_>, path: &str) -> Result<()> {
        let refuse = |why: &str| {
            Err(class.error(format!(
                "the checkpoint journal names '{path}', which {why}; recovery touches only files \
                 a checkpoint of this store wrote — if the journal under {JOURNAL_DIR} is not \
                 this store's, remove it by hand"
            )))
        };
        let Some(meta) = metadata_if_present(vfs, path)? else {
            if is_reserved_root_file(path) {
                return refuse("is a store-reserved file no checkpoint writes");
            }
            return Ok(());
        };
        if meta.kind != VfsEntryKind::File {
            return refuse("is not a plain file");
        }
        let bytes = read_to_vec(vfs, path)?;
        let recorded = [Some(self.intent), self.published.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|manifest| manifest.files.get(path));
        for stat in recorded {
            if !stat.differs_from(&bytes) {
                return Ok(());
            }
        }
        refuse("holds bytes no checkpoint of this store recorded")
    }
}

/// One journal record (the intent, in the sidecar manifest's one wire
/// type, or the pre-image path set), parsed and refused in the store's
/// words naming the record — the journal's one record-read policy.
fn read_record<T: serde::de::DeserializeOwned>(
    vfs: &dyn Vfs,
    class: &FolderFiles<'_>,
    record: &str,
) -> Result<T> {
    serde_json::from_slice(&read_to_vec(vfs, record)?)
        .map_err(|e| class.error(format!("invalid checkpoint journal record {record}: {e}")))
}

/// Restore the journaled old contents, remove files the intent would
/// have created, and leave the old manifest in charge. A file is
/// "newly created" only if it is absent from the journal's pre-image —
/// the paths that existed before the checkpoint began: a file that
/// predates the checkpoint was journaled (or untouched) and is
/// restored, never deleted. The class's view files join the deletion
/// candidates with the same class-diff the markdown apply tail's
/// stale-view prune performs: every view file on disk absent from the
/// pre-image is one the crashed checkpoint created — views are
/// regenerated wholesale, never guarded, so `intent.files` never names
/// them; a codec without views never has its rollback delete a file it
/// did not guard. The deletion walks under the
/// intent's own recorded exclusion set (ADR-0804): the crashed run
/// never wrote into an excluded path, so nothing there is its creation
/// to remove — the set compiles inside, from the intent's own record,
/// never handed in by a caller that could substitute the session's
/// open-time set and silently change which files the rollback deletes.
///
/// Every guarded file the rollback would restore or delete proves its
/// ownership first ([`Owned::check`]), all of them before the first
/// write: one the engine cannot prove it wrote refuses the recovery
/// with the store untouched. The views are the class's own by contract
/// — reserved names every checkpoint rewrites wholesale — and need no
/// proof.
fn rollback(vfs: &dyn Vfs, owned: &Owned<'_>, class: &FolderFiles<'_>) -> Result<()> {
    let intent = owned.intent;
    let exclusions = VaultExclusions::of(&intent.exclude);
    let journaled = journaled_files(vfs, class)?;
    let preimage = read_preimage(vfs, class)?;
    let is_created = |path: &str| -> Result<bool> {
        Ok(!journaled.contains_key(path) && !preimage.contains(path) && vfs.exists(path)?)
    };
    let mut created_guarded = Vec::new();
    for path in intent.files.keys() {
        if is_created(path)? {
            created_guarded.push(path.clone());
        }
    }
    for path in journaled.keys().chain(&created_guarded) {
        if !class.is_view(path) {
            owned.check(vfs, class, path)?;
        }
    }
    let mut created_views = Vec::new();
    for path in VaultWalk::under(vfs, class, &exclusions).view_paths()? {
        if is_created(&path)? {
            created_views.push(path);
        }
    }
    let restores: Vec<(&str, &[u8])> = journaled
        .iter()
        .map(|(relpath, old)| (relpath.as_str(), old.as_slice()))
        .collect();
    atomic_write_batch(vfs, &restores)?;
    let mut to_remove = created_guarded;
    to_remove.extend(created_views);
    if !to_remove.is_empty() {
        vfs.remove_files(&to_remove)
            .map_err(|e| class.error(format!("rolling back new files: {e}")))?;
    }
    Ok(())
}

/// The staged pre-image path set. A journal with an intent but no
/// pre-image is internally inconsistent (the intent is written last)
/// and fails closed rather than guessing which files are new.
fn read_preimage(vfs: &dyn Vfs, class: &FolderFiles<'_>) -> Result<BTreeSet<String>> {
    let preimage: BTreeSet<String> = read_record(vfs, class, JOURNAL_PREIMAGE)?;
    for path in &preimage {
        trust_journal_path(vfs, class, JOURNAL_PREIMAGE, path)?;
    }
    Ok(preimage)
}

/// Every journaled file's old bytes, keyed by its store-relative path:
/// staged under [`JOURNAL_STAGED`] — or, for a journal an older engine
/// staged at the journal root, under [`JOURNAL_DIR`] beside the
/// journal's own records, which never restore. A journal is one layout
/// or the other: the staged subtree's presence decides, and the older
/// layout can never hold it (its staged paths are never hidden).
fn journaled_files(vfs: &dyn Vfs, class: &FolderFiles<'_>) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut journaled = BTreeMap::new();
    let staged_root = if vfs.exists(JOURNAL_STAGED)? {
        collect_journaled(vfs, class, JOURNAL_STAGED, "", &mut journaled)?;
        JOURNAL_STAGED
    } else {
        collect_journaled(vfs, class, JOURNAL_DIR, "", &mut journaled)?;
        // The journal's own records never restore into the store —
        // rolling either back would write an engine-owned file into
        // the user's store root.
        for record in [JOURNAL_INTENT, JOURNAL_PREIMAGE] {
            journaled.remove(file_name(record));
        }
        JOURNAL_DIR
    };
    for path in journaled.keys() {
        trust_journal_path(vfs, class, staged_root, path)?;
    }
    Ok(journaled)
}

/// Collect every journaled file under `dir`, keyed by its
/// store-relative path. The recursion carries the journal-relative
/// directory alongside the on-disk one, so the store path is joined
/// from the entry name — never re-derived by stripping the journal
/// prefix off the walked path. The traversal is the walk's one
/// engine-owned-tree enumeration (`engine_entries`: sorted, hidden
/// entries as the class's scope walks them, symlinks refused, the
/// dir/file split the enumeration owns) over the journal directory —
/// state the engine authored wholesale, so it enumerates
/// with no admission policy: every entry under it is restorable store
/// content by construction (ADR-0804's set governs the guarded walk,
/// never the journal's own recovery payload).
fn collect_journaled(
    vfs: &dyn Vfs,
    class: &FolderFiles<'_>,
    dir: &str,
    rel_dir: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    let entries = engine_entries(vfs, class, dir)?;
    for full in entries.dirs {
        let rel = virt_join(rel_dir, file_name(&full));
        collect_journaled(vfs, class, &full, &rel, out)?;
    }
    for file in entries.files {
        let full = file.path;
        let rel = virt_join(rel_dir, file_name(&full));
        out.insert(rel, read_to_vec(vfs, &full)?);
    }
    Ok(())
}

pub(super) fn stage_prepared(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    preimage_paths: &[&str],
    staged: &[(&str, &[u8])],
    manifest: &SidecarManifest,
) -> Result<()> {
    let vfs = target.vfs();
    let preimage = serde_json::to_vec(preimage_paths)
        .map_err(|e| class.error(format!("serializing checkpoint pre-image: {e}")))?;
    let mut batch: Vec<(String, &[u8])> = Vec::with_capacity(staged.len() + 1);
    for &(path, old) in staged {
        batch.push((virt_join(JOURNAL_STAGED, path), old));
    }
    batch.push((JOURNAL_PREIMAGE.to_string(), &preimage));
    atomic_write_batch(&*vfs, &batch)?;
    let intent = serde_json::to_vec(manifest)
        .map_err(|e| class.error(format!("serializing checkpoint intent: {e}")))?;
    atomic_write(&*vfs, JOURNAL_INTENT, &intent)?;
    Ok(())
}

/// Remove the journal after a successful checkpoint.
pub(super) fn clear(target: &StoreTarget, class: &FolderFiles<'_>) -> Result<()> {
    let vfs = target.vfs();
    if vfs.exists(JOURNAL_DIR)? {
        vfs.remove_dir_all(JOURNAL_DIR)
            .map_err(|e| class.error(format!("removing checkpoint journal: {e}")))?;
    }
    Ok(())
}
