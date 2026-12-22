//! Recursive filesystem-tree snapshot shared across storage, engine, and CLI
//! tests.
//!
//! `snapshot_tree` records directories, exact regular-file bytes, and raw
//! symlink targets without following symlinks, normalizing separators to `/`
//! so assertions hold identically on Unix and Windows.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// One observed entry under a snapshotted directory root.
#[derive(Debug, PartialEq, Eq)]
pub enum EntrySnapshot {
    Dir,
    File(Vec<u8>),
    Symlink(PathBuf),
}

/// Entry kind classified once by [`visit_tree_entries`] from
/// `DirEntry::file_type` (without following symlinks). Unsupported special
/// entries (FIFOs, sockets, devices) panic inside [`Self::from_file_type`]
/// under the same fixture-failure policy as I/O errors and non-UTF-8 names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeEntryKind {
    Dir,
    File,
    Symlink,
}

impl TreeEntryKind {
    fn from_file_type(path: &Path, ft: fs::FileType) -> Self {
        if ft.is_symlink() {
            Self::Symlink
        } else if ft.is_dir() {
            Self::Dir
        } else if ft.is_file() {
            Self::File
        } else {
            panic!(
                "fixture tree holds unsupported entry type: {}",
                path.display()
            )
        }
    }
}

/// Shared recursive entry-level walk over `root` in deterministic sorted
/// entry order: yields `(path, rel, kind)` for every entry (directories,
/// regular files, and symlinks without following symlinks), with `/`-joined
/// UTF-8 relative paths and panic-on-I/O fixture policy. Panics on any I/O
/// error, non-UTF-8 entry name, or unsupported special entry under `root`.
pub(crate) fn visit_tree_entries(root: &Path, mut visit: impl FnMut(&Path, &str, TreeEntryKind)) {
    fn walk(dir: &Path, prefix: &str, visit: &mut impl FnMut(&Path, &str, TreeEntryKind)) {
        let mut ents: Vec<_> = fs::read_dir(dir).unwrap().map(|ent| ent.unwrap()).collect();
        ents.sort_by_key(|ent| ent.file_name());
        for ent in ents {
            let path = ent.path();
            let raw_name = ent.file_name();
            let name = raw_name.to_str().unwrap_or_else(|| {
                panic!("fixture tree holds non-UTF-8 entry: {}", path.display())
            });
            let rel = crate::virt_join(prefix, name);
            let kind = TreeEntryKind::from_file_type(&path, ent.file_type().unwrap());
            visit(&path, &rel, kind);
            if kind == TreeEntryKind::Dir {
                walk(&path, &rel, visit);
            }
        }
    }
    walk(root, "", &mut visit);
}

/// Recursively snapshot every entry under `root` (directories, regular file
/// bytes, and symlink targets without following them) so even an empty
/// `.relate/` directory or transient lock marker is caught.
///
/// # Panics
///
/// Panics on any filesystem error, non-UTF-8 entry name, or unsupported
/// special entry type (FIFO, socket, device) — a missing, unreadable, or
/// malformed fixture tree is a broken test fixture, never an empty snapshot.
pub fn snapshot_tree(root: &Path) -> BTreeMap<String, EntrySnapshot> {
    let mut out = BTreeMap::new();
    visit_tree_entries(root, |path, rel, kind| {
        let entry = match kind {
            TreeEntryKind::Symlink => EntrySnapshot::Symlink(fs::read_link(path).unwrap()),
            TreeEntryKind::Dir => EntrySnapshot::Dir,
            TreeEntryKind::File => EntrySnapshot::File(fs::read(path).unwrap()),
        };
        out.insert(rel.to_owned(), entry);
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown_vault::{seed_markdown_wikilink_vault, ADA_NOTE, GRACE_NOTE};

    #[test]
    fn snapshot_tree_records_dirs_and_file_bytes_for_seeded_vault() {
        let dir = tempfile::tempdir().unwrap();
        let vault = seed_markdown_wikilink_vault(dir.path());
        assert_eq!(vault, dir.path().join("vault"));

        let snap = snapshot_tree(&vault);
        assert_eq!(snap.get("Person"), Some(&EntrySnapshot::Dir));
        assert_eq!(
            snap.get("Person/Ada.md"),
            Some(&EntrySnapshot::File(ADA_NOTE.as_bytes().to_vec()))
        );
        assert_eq!(
            snap.get("Person/Grace.md"),
            Some(&EntrySnapshot::File(GRACE_NOTE.as_bytes().to_vec()))
        );
        assert_eq!(snap.len(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_tree_records_symlinks_without_following() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        crate::write_file(&outside.join("secret.md"), b"secret");

        let root = dir.path().join("root");
        fs::create_dir_all(&root).unwrap();
        symlink(&outside, root.join("linked_dir")).unwrap();
        symlink(dir.path().join("dangling"), root.join("broken_link")).unwrap();

        let snap = snapshot_tree(&root);
        assert_eq!(
            snap.get("linked_dir"),
            Some(&EntrySnapshot::Symlink(outside))
        );
        assert_eq!(
            snap.get("broken_link"),
            Some(&EntrySnapshot::Symlink(dir.path().join("dangling")))
        );
        assert_eq!(snap.len(), 2);
    }
}
