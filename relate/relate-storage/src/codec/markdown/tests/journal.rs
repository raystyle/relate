//! Journal-recovery tests (ADR-0406 §5/§7): the crash-window contract —
//! roll forward when everything landed, roll back (node files and the
//! view class alike) when it did not.

use std::collections::BTreeMap;

use super::{person_graph, read_manifest, signature};
use crate::codec::folder::FolderFiles;
use crate::codec::sidecar::{
    vault_stats, FileStat, SidecarCodec, SidecarManifest, VaultWalk, JOURNAL_DIR, JOURNAL_INTENT,
    JOURNAL_PREIMAGE, JOURNAL_STAGED,
};
use crate::vfs::{atomic_write, read_to_vec};
use crate::StoreTarget;

/// The module's one "the vault's current guarded stats" oracle: the
/// whole vault walked under the empty exclusion set, projected to the
/// manifest's stats shape — the fixture all three recovery tests
/// snapshot before staging their crash.
fn vault_stats_now(store: &StoreTarget) -> BTreeMap<String, FileStat> {
    vault_stats(
        &VaultWalk::new(&*store.vfs(), &FolderFiles::of_store(store))
            .vault()
            .unwrap(),
    )
}

/// An empty markdown sidecar — an intent's base.
fn bootstrap() -> SidecarManifest {
    SidecarManifest::bootstrap(SidecarCodec::Markdown)
}

/// Recover the store's pending journal as a load does.
fn recover_store(store: &StoreTarget) -> relate_core::Result<()> {
    FolderFiles::recover_store(store)
}

/// The crashed-checkpoint staging the rollback tests share: the
/// journal's copy of the old Ada content under `staged_root` (the
/// staged subtree, or the journal root an older engine staged at),
/// the pre-image listing every
/// path that existed before the checkpoint began (the node files the
/// walk sees plus the on-disk views, exactly as the real [`stage`]
/// records them), and the intent naming the caller's `intent_files` —
/// a files map the disk will not match, so recovery must roll back.
fn stage_crashed_checkpoint(
    store: &StoreTarget,
    staged_root: &str,
    ada_before: &[u8],
    old_stats: &BTreeMap<String, FileStat>,
    intent_files: BTreeMap<String, FileStat>,
) {
    let vfs = &*store.vfs();
    atomic_write(vfs, &format!("{staged_root}/Person/Ada.md"), ada_before).unwrap();
    let mut preimage: Vec<String> = old_stats.keys().cloned().collect();
    preimage.extend(
        VaultWalk::new(vfs, &FolderFiles::of_store(store))
            .view_paths()
            .unwrap(),
    );
    preimage.sort();
    atomic_write(
        vfs,
        JOURNAL_PREIMAGE,
        &serde_json::to_vec(&preimage).unwrap(),
    )
    .unwrap();
    let intent = SidecarManifest {
        files: intent_files,
        ..bootstrap()
    };
    atomic_write(vfs, JOURNAL_INTENT, &serde_json::to_vec(&intent).unwrap()).unwrap();
}

/// A partial checkpoint rolls back from either journal layout: the
/// staged subtree this engine writes, and the journal root an older
/// engine staged the old bytes at.
#[test]
fn journal_recovery_rolls_back_a_partial_checkpoint() {
    for staged_root in [JOURNAL_STAGED, JOURNAL_DIR] {
        rolls_back_a_partial_checkpoint_staged_at(staged_root);
    }
}

fn rolls_back_a_partial_checkpoint_staged_at(staged_root: &str) {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(crate::codec::SnapshotCodecKind::Markdown))
            .unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let vfs = store.vfs();
    let ada_before = read_to_vec(&*vfs, "Person/Ada.md").unwrap();

    // Simulate a crash mid-checkpoint: journal staged with the old
    // content, the intent naming two rewrites, the first one landed —
    // Ada holds the bytes the intent records, Grace still its old ones,
    // so the disk matches neither state and recovery must roll back.
    let old_stats = vault_stats_now(&store);
    let mut intent_files = old_stats.clone();
    intent_files.insert("Person/Ada.md".to_string(), FileStat::of(b"intended"));
    intent_files.insert("Person/Grace.md".to_string(), FileStat::of(b"not yet"));
    stage_crashed_checkpoint(&store, staged_root, &ada_before, &old_stats, intent_files);
    atomic_write(&*vfs, "Person/Ada.md", b"intended").unwrap();

    recover_store(&store).unwrap();
    assert_eq!(
        read_to_vec(&*vfs, "Person/Ada.md").unwrap(),
        ada_before,
        "the journaled old content is restored from {staged_root}"
    );
    assert!(!vfs.exists(JOURNAL_DIR).unwrap());
    // The old manifest still governs: a plain open replays nothing.
    let (graph, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    assert_eq!(signature(&graph).0.len(), 3);
}

#[test]
fn journal_rollback_deletes_a_newly_created_view_file() {
    // A crashed checkpoint that rendered a view for a label directory
    // the pre-image never held: the view class joins the deletion
    // candidates — `intent.files` never names views (they are
    // regenerated wholesale, never guarded), so without the class walk
    // the orphaned view would survive the rollback.
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(crate::codec::SnapshotCodecKind::Markdown))
            .unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let vfs = store.vfs();
    let ada_before = read_to_vec(&*vfs, "Person/Ada.md").unwrap();

    // The crashed run had already written a new Place label's node
    // file and its directory view; the journal holds the old Ada
    // content, the pre-image predates the Place label, and the intent
    // names a files map the disk does not match — recovery rolls back.
    let ithaca: &[u8] = b"---\ntype: Place\nname: Ithaca\n---\n";
    let old_stats = vault_stats_now(&store);
    let mut intent_files = old_stats.clone();
    intent_files.insert("Place/Ithaca.md".to_string(), FileStat::of(ithaca));
    intent_files.insert("Person/Ada.md".to_string(), FileStat::of(b"intended"));
    stage_crashed_checkpoint(
        &store,
        JOURNAL_STAGED,
        &ada_before,
        &old_stats,
        intent_files,
    );
    atomic_write(&*vfs, "Place/Ithaca.md", ithaca).unwrap();
    atomic_write(&*vfs, "Place/index.md", b"# Place\n\n").unwrap();

    recover_store(&store).unwrap();
    assert_eq!(
        read_to_vec(&*vfs, "Person/Ada.md").unwrap(),
        ada_before,
        "the journaled old content is restored"
    );
    assert!(
        !vfs.exists("Place/Ithaca.md").unwrap(),
        "the new node file is deleted"
    );
    assert!(
        !vfs.exists("Place/index.md").unwrap(),
        "the new view file is deleted with the label it was rendered for"
    );
    assert!(
        vfs.exists("index.md").unwrap(),
        "pre-existing views survive"
    );
    assert!(!vfs.exists(JOURNAL_DIR).unwrap());
}

#[test]
fn journal_recovery_publishes_forward_when_everything_landed() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(crate::codec::SnapshotCodecKind::Markdown))
            .unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let vfs = store.vfs();

    // Everything the intent names is on disk (stats match); the journal
    // only never got cleaned up. The intent is staged before the apply
    // writes its files, so it carries no mtimes.
    let stats: BTreeMap<String, FileStat> = vault_stats_now(&store)
        .into_iter()
        .map(|(path, stat)| {
            (
                path,
                FileStat {
                    mtime: None,
                    ..stat
                },
            )
        })
        .collect();
    // The pre-image precedes the intent, as the real staging writes it.
    let preimage: Vec<&String> = stats.keys().collect();
    atomic_write(
        &*vfs,
        JOURNAL_PREIMAGE,
        &serde_json::to_vec(&preimage).unwrap(),
    )
    .unwrap();
    atomic_write(
        &*vfs,
        JOURNAL_INTENT,
        &serde_json::to_vec(&SidecarManifest {
            checkpoint_lsn: 5,
            files: stats,
            ..bootstrap()
        })
        .unwrap(),
    )
    .unwrap();
    vfs.create_dir_all(JOURNAL_DIR).unwrap();

    recover_store(&store).unwrap();
    assert!(!vfs.exists(JOURNAL_DIR).unwrap());
    let manifest = read_manifest(&store).unwrap().unwrap();
    assert_eq!(manifest.checkpoint_lsn, 5, "the intent was published");
    // The roll-forward records the published files' mtimes, as the
    // apply would have: the next open's guard stays stat-first.
    assert!(!manifest.files.is_empty());
    assert!(
        manifest.files.values().all(|stat| stat.mtime.is_some()),
        "the rolled-forward manifest records mtimes"
    );
}
