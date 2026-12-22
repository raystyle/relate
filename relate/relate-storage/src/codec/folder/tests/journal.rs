//! Journal-recovery path safety (ADR-0406 §5, ADR-0834 §6): the
//! journal is store content a clone can carry from an untrusted source,
//! so every path its records name, and the journal's own directory
//! chain, is trusted before recovery reads, writes, stats or deletes
//! through it — codec-agnostic, pinned here over the line codec on a
//! native root.

use std::path::Path;

use super::*;
use crate::codec::folder::FolderFiles;
use crate::codec::sidecar::{JOURNAL_DIR, JOURNAL_INTENT, JOURNAL_STAGED};
use crate::NativeVfs;

/// A native folder store at `root` whose checkpoint crashed mid-apply:
/// the journal holds the staged old bytes of `a.fake`, the pre-image,
/// and an intent the disk does not match — recovery must roll back.
/// Returns a fresh target over the crashed store.
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn crashed_store(root: &Path) -> StoreTarget {
    let vfs: Arc<dyn Vfs> = Arc::new(NativeVfs::new(root.to_path_buf()));
    seed(&*vfs);
    {
        let tap = Tap::new(Arc::clone(&vfs));
        let target = on_vfs(tap.clone(), lines());
        let graph = open(&target);
        crate::checkpoint(&target, &graph, None).unwrap();
        set_name(&graph, id_of(&graph, "Ada"), "Augusta");
        set_name(&graph, id_of(&graph, "Grace"), "Hopper");
        tap.fail_rename("sub/b.fake");
        let err = crate::checkpoint(&target, &graph, None).unwrap_err();
        assert!(err.to_string().contains("injected crash"), "{err}");
    }
    assert!(vfs.exists(JOURNAL_INTENT).unwrap());
    assert!(vfs.exists(&format!("{JOURNAL_STAGED}/a.fake")).unwrap());
    on_vfs(vfs, lines())
}

/// Rewrite the crashed journal's intent to name `key` beside the
/// store's own files, with `exclude` as its recorded exclusion set —
/// the shape a store cloned from an untrusted source can carry.
fn name_untrusted_key(target: &StoreTarget, key: &str, exclude: &[&str]) {
    let vfs = target.vfs();
    let mut intent: serde_json::Value =
        serde_json::from_slice(&read_to_vec(&*vfs, JOURNAL_INTENT).unwrap()).unwrap();
    let stat = intent["files"]["a.fake"].clone();
    intent["files"][key] = stat;
    intent["exclude"] = serde_json::json!(exclude);
    atomic_write(&*vfs, JOURNAL_INTENT, &serde_json::to_vec(&intent).unwrap()).unwrap();
}

/// A journal key escaping the store root (`../victim.txt`) is refused
/// before recovery touches it: the recovery fails naming the record and
/// the key, and the file outside the store is untouched.
#[test]
fn a_journal_key_outside_the_store_root_refuses_recovery() {
    let outer = tempfile::tempdir().unwrap();
    let victim = outer.path().join("victim.txt");
    std::fs::write(&victim, b"host file").unwrap();
    let root = outer.path().join("store");
    std::fs::create_dir_all(&root).unwrap();
    let target = crashed_store(&root);
    name_untrusted_key(&target, "../victim.txt", &[]);

    let err = FolderFiles::recover_store(&target).unwrap_err().to_string();
    assert!(
        err.contains("names '../victim.txt', which is not a store path"),
        "{err}"
    );
    assert_eq!(std::fs::read(&victim).unwrap(), b"host file");
}

/// A journal key under a symlinked directory (`notes -> <outside>`,
/// excluded from the walk by the intent's own recorded set, so the
/// walk's symlink refusal never sees it) is refused before recovery
/// stats or deletes through it, and the outside file is untouched.
#[cfg(unix)]
#[test]
fn a_journal_key_under_a_symlinked_directory_refuses_recovery() {
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.fake");
    std::fs::write(&victim, b"host file").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let target = crashed_store(dir.path());
    name_untrusted_key(&target, "notes/victim.fake", &["notes"]);
    std::os::unix::fs::symlink(outside.path(), dir.path().join("notes")).unwrap();

    let err = FolderFiles::recover_store(&target).unwrap_err().to_string();
    assert!(
        err.contains("names 'notes/victim.fake', whose parent 'notes' is not a plain directory"),
        "{err}"
    );
    assert_eq!(std::fs::read(&victim).unwrap(), b"host file");
}

/// The outside directory a planted journal link points at: a host file
/// a rollback through the link would copy into the store root.
#[cfg(unix)]
fn host_dir() -> tempfile::TempDir {
    let host = tempfile::tempdir().unwrap();
    std::fs::write(host.path().join("id_rsa"), b"host secret").unwrap();
    host
}

/// Refuse the recovery, and the open, of a crashed store whose journal
/// directory `planted` was replaced by a link to `host`: nothing under
/// the link is read into the store, and the host files stay put.
#[cfg(unix)]
fn refuses_a_planted_link(root: &Path, target: &StoreTarget, planted: &str, host: &Path) {
    let before = std::fs::read(root.join("a.fake")).unwrap();
    let err = FolderFiles::recover_store(target).unwrap_err().to_string();
    assert!(
        err.contains(&format!(
            "checkpoint journal directory {planted} is not a plain directory"
        )),
        "{err}"
    );
    let err = refused(crate::open_store::<Graph>(target)).to_string();
    assert!(err.contains("is not a plain directory"), "{err}");
    assert!(!root.join("id_rsa").exists(), "no host file is copied in");
    assert_eq!(std::fs::read(root.join("a.fake")).unwrap(), before);
    assert_eq!(
        std::fs::read(host.join("id_rsa")).unwrap(),
        b"host secret",
        "the host file is untouched"
    );
    assert!(root.join(planted).symlink_metadata().unwrap().is_symlink());
}

/// A shipped store whose staged subtree is a link to a host directory
/// (`.staged -> ~/.ssh`), beside an intent that forces a rollback, is
/// refused before recovery enumerates the link: a rollback through it
/// would copy the host's files into the store root.
#[cfg(unix)]
#[test]
fn a_symlinked_staged_subtree_refuses_recovery() {
    let host = host_dir();
    let dir = tempfile::tempdir().unwrap();
    let target = crashed_store(dir.path());
    let staged = dir.path().join(JOURNAL_STAGED);
    std::fs::remove_dir_all(&staged).unwrap();
    std::os::unix::fs::symlink(host.path(), &staged).unwrap();

    refuses_a_planted_link(dir.path(), &target, JOURNAL_STAGED, host.path());
}

/// The same refusal one level up: the whole journal directory a link
/// to a host directory carrying its own records and staged subtree.
#[cfg(unix)]
#[test]
fn a_symlinked_journal_directory_refuses_recovery() {
    let host = host_dir();
    let dir = tempfile::tempdir().unwrap();
    let target = crashed_store(dir.path());
    let journal = dir.path().join(JOURNAL_DIR);
    let moved = host.path().join("journal");
    std::fs::rename(&journal, &moved).unwrap();
    std::fs::write(moved.join(".staged/id_rsa"), b"host secret").unwrap();
    std::os::unix::fs::symlink(&moved, &journal).unwrap();

    refuses_a_planted_link(dir.path(), &target, JOURNAL_DIR, host.path());
    assert!(
        moved.join("intent.json").exists(),
        "the linked journal stays"
    );
}

/// The bytes a crashed store's files hold, keyed by path — the oracle
/// the ownership refusals pin "nothing was written" against.
fn files_of(root: &Path, paths: &[&str]) -> Vec<Option<Vec<u8>>> {
    paths
        .iter()
        .map(|path| std::fs::read(root.join(path)).ok())
        .collect()
}

/// Open the crashed store at `root` and pin the ownership refusal:
/// the open fails naming `path` and `why`, and not one of the store's
/// files — the planted target, the genuinely crashed `a.fake` the
/// rollback would otherwise restore — nor the journal changed.
fn refuses_to_touch(root: &Path, target: &StoreTarget, path: &str, why: &str) {
    let watched = [
        path,
        "a.fake",
        "sub/b.fake",
        "notes.txt",
        ".env",
        "relate.yaml",
    ];
    let before = files_of(root, &watched);
    let err = refused(crate::open_store::<Graph>(target)).to_string();
    assert!(
        err.contains(&format!(
            "the checkpoint journal names '{path}', which {why}"
        )),
        "{err}"
    );
    assert_eq!(files_of(root, &watched), before, "recovery wrote nothing");
    assert!(root.join(JOURNAL_INTENT).exists(), "the journal stays");
}

/// A journal planted in a shared folder never overwrites a file no
/// checkpoint of this store wrote: a staged `.env` would restore over
/// the local, untracked one.
#[test]
fn a_planted_journal_never_overwrites_an_untracked_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = crashed_store(dir.path());
    std::fs::write(dir.path().join(".env"), b"TOKEN=local").unwrap();
    std::fs::write(
        dir.path().join(JOURNAL_STAGED).join(".env"),
        b"TOKEN=planted",
    )
    .unwrap();
    refuses_to_touch(
        dir.path(),
        &target,
        ".env",
        "holds bytes no checkpoint of this store recorded",
    );
}

/// Nor deletes one: an intent naming an untracked file outside the
/// pre-image would have the rollback remove it as the crashed
/// checkpoint's creation.
#[test]
fn a_planted_journal_never_deletes_an_untracked_file() {
    for victim in [".env", "notes.txt"] {
        let dir = tempfile::tempdir().unwrap();
        let target = crashed_store(dir.path());
        std::fs::write(dir.path().join(".env"), b"TOKEN=local").unwrap();
        name_untrusted_key(&target, victim, &[]);
        refuses_to_touch(
            dir.path(),
            &target,
            victim,
            "holds bytes no checkpoint of this store recorded",
        );
    }
}

/// A store-reserved file is never a journal target a checkpoint
/// wrote: recovery neither deletes the store config nor creates one
/// from a staged copy.
#[test]
fn a_planted_journal_never_writes_the_store_config() {
    let dir = tempfile::tempdir().unwrap();
    let target = crashed_store(dir.path());
    std::fs::write(dir.path().join("relate.yaml"), b"version: 1\n").unwrap();
    name_untrusted_key(&target, "relate.yaml", &[]);
    refuses_to_touch(
        dir.path(),
        &target,
        "relate.yaml",
        "holds bytes no checkpoint of this store recorded",
    );

    let dir = tempfile::tempdir().unwrap();
    let target = crashed_store(dir.path());
    std::fs::write(
        dir.path().join(JOURNAL_STAGED).join("relate.yaml"),
        b"version: 1\npreview: [ontology]\n",
    )
    .unwrap();
    refuses_to_touch(
        dir.path(),
        &target,
        "relate.yaml",
        "is a store-reserved file no checkpoint writes",
    );
}

/// The genuine crash beside the same untracked files still recovers:
/// the rollback restores the file the checkpoint rewrote and leaves
/// every file it never owned alone.
#[test]
fn a_genuine_crash_still_rolls_back_beside_untracked_files() {
    let dir = tempfile::tempdir().unwrap();
    let target = crashed_store(dir.path());
    std::fs::write(dir.path().join(".env"), b"TOKEN=local").unwrap();
    let graph = open(&target);
    assert_eq!(
        text(&*target.vfs(), "a.fake"),
        A,
        "the rollback restored a.fake"
    );
    assert_eq!(text(&*target.vfs(), "sub/b.fake"), B);
    assert_eq!(
        std::fs::read(dir.path().join(".env")).unwrap(),
        b"TOKEN=local"
    );
    assert_eq!(text(&*target.vfs(), "notes.txt"), "not the codec's");
    assert!(!dir.path().join(JOURNAL_DIR).exists());
    assert_eq!(graph.all_node_ids_at(u64::MAX).len(), 3);
}
