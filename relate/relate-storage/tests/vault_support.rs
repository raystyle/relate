//! The one toolkit the markdown-vault integration tests share (the
//! Odyssey e2e, the public-vault corpus, and the ADR corpus): the
//! fixture locator, the vault's node-file class, the guarded-file
//! vault signature (over the shared test-support VFS walk), the
//! fixture-copy helpers (the copy's own walk returning what it
//! copied), and the idempotent-re-checkpoint policy. Each including
//! test crate is its own crate and uses a subset, so unused items
//! would warn — allow it module-wide.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use relate_markdown::is_reserved_view_file_name;
use relate_storage::{StoreTarget, Vfs};
use relate_test_support::vfs_walk::walk_vfs;
use relate_test_support::virt_join;

/// The vendored Odyssey vault fixture (ADR-0406 §7).
pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/odyssey-vault")
}

/// The vault's node-file class, one spelling for every consumer: the
/// walk's own admission rule — `.md` and no reserved view name in the
/// final segment — through the grammar crate's one predicate (whole
/// file names at any depth, through the case fold — a suffix check
/// would also drop ordinary notes like `Blog.md`). The signature's
/// filter and the corpus oracle's count both consult it.
pub fn is_node_file(rel: &str) -> bool {
    let name = rel.rsplit_once('/').map(|(_, name)| name).unwrap_or(rel);
    rel.ends_with(".md") && !is_reserved_view_file_name(name)
}

/// Every guarded node file of the vault mapped to its byte length —
/// the idempotent-re-checkpoint signature.
pub fn vault_signature(store: &StoreTarget) -> BTreeMap<String, u64> {
    let vfs = store.vfs();
    walk_vfs(&*vfs, "")
        .into_iter()
        .filter(|path| is_node_file(path))
        .map(|path| {
            let bytes = relate_storage::read_to_vec(&*vfs, &path).unwrap();
            (path, bytes.len() as u64)
        })
        .collect()
}

/// Entry-handling policy for [`copy_tree`], the one recursive fixture walk
/// shared by host copies, VFS copies, and whole-root ownership checks.
#[derive(Clone, Copy)]
enum WalkPolicy {
    /// Vault content only: skip dot-entries at every depth and follow
    /// symlinks as ordinary file reads.
    VaultContent,
    /// Whole-root ownership mirror: skip only root-level dot-entries
    /// (such as a local `.relate/` sidecar in a tracked checkout), keep
    /// every nested entry including dot-markers and `.rl` bundles, and
    /// preserve Unix symlinks without recursing through them.
    PreserveNested,
}

enum Visit<'a> {
    Skip,
    Recurse,
    Emit(WalkEntry<'a>),
}

impl WalkPolicy {
    fn visit<'a>(
        self,
        rel: &str,
        name: &str,
        path: &'a Path,
        kind: &std::fs::FileType,
    ) -> Visit<'a> {
        let (skip_dot, preserve_symlinks) = match self {
            Self::VaultContent => (true, false),
            Self::PreserveNested => (rel.is_empty(), true),
        };
        if skip_dot && name.starts_with('.') {
            return Visit::Skip;
        }
        if kind.is_dir() && !kind.is_symlink() {
            return Visit::Recurse;
        }
        Visit::Emit(WalkEntry::from_leaf(
            path,
            preserve_symlinks && kind.is_symlink(),
        ))
    }
}

enum WalkEntry<'a> {
    File(&'a Path),
    #[cfg(unix)]
    Symlink(&'a Path),
}

impl<'a> WalkEntry<'a> {
    fn from_leaf(path: &'a Path, is_symlink: bool) -> Self {
        #[cfg(unix)]
        if is_symlink {
            return Self::Symlink(path);
        }
        #[cfg(not(unix))]
        let _ = is_symlink;
        Self::File(path)
    }

    fn path(self) -> &'a Path {
        match self {
            Self::File(path) => path,
            #[cfg(unix)]
            Self::Symlink(path) => path,
        }
    }
}

/// The one recursive fixture traversal, parameterized by [`WalkPolicy`],
/// for host copies, VFS copies, and whole-root ownership mirrors.
/// `sink` receives each emitted entry's store-relative path (joined
/// through `relate_test_support::virt_join`) and entry kind.
fn copy_tree(
    from: &Path,
    rel: &str,
    policy: WalkPolicy,
    sink: &mut dyn FnMut(&str, WalkEntry<'_>),
) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        match policy.visit(rel, &name, &path, &kind) {
            Visit::Skip => continue,
            Visit::Recurse => copy_tree(&path, &virt_join(rel, &name), policy, sink),
            Visit::Emit(leaf) => sink(&virt_join(rel, &name), leaf),
        }
    }
}

/// Copy a host directory tree to another host directory under `policy`,
/// creating parent directories as needed and returning the store-relative
/// paths written. Regular files use read + write so copied fixtures stay
/// writable even when source fixtures are read-only.
fn copy_host_tree(from: &Path, to: &Path, policy: WalkPolicy) -> Vec<String> {
    let mut copied = Vec::new();
    std::fs::create_dir_all(to).unwrap();
    copy_tree(from, "", policy, &mut |rel, entry| {
        let target = to.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        match entry {
            WalkEntry::File(src) => {
                let bytes = std::fs::read(src).unwrap();
                std::fs::write(&target, bytes).unwrap();
            }
            #[cfg(unix)]
            WalkEntry::Symlink(src) => {
                let link_target = std::fs::read_link(src).unwrap();
                std::os::unix::fs::symlink(link_target, &target).unwrap();
            }
        }
        copied.push(rel.to_string());
    });
    copied
}

/// Copy a host directory tree to another host directory, returning the
/// store-relative paths of the files the copy's own walk wrote — one
/// traversal, the fact it already has. Callers that need a count
/// filter the list through the node-file class; callers that don't
/// ignore it.
pub fn copy_dir(from: &Path, to: &Path) -> Vec<String> {
    copy_host_tree(from, to, WalkPolicy::VaultContent)
}

/// The idempotent-re-checkpoint policy, one spelling for the vault
/// e2e suites (the Odyssey fixture, the public-vault corpus, the ADR
/// corpus): the guarded-file signature is unchanged by a second
/// checkpoint of the reloaded graph — the canonical render is a fixed
/// point. `context` names the vault in the failure message.
pub fn assert_idempotent_recheckpoint(
    store: &relate_storage::StoreTarget,
    graph: &relate_executor::Graph,
    context: &str,
) {
    let before = vault_signature(store);
    relate_storage::checkpoint(store, graph, None).unwrap();
    let after = vault_signature(store);
    assert_eq!(before, after, "{context}: idempotent re-checkpoint");
}

/// Mirror a vault tree for whole-root ownership/nested-database checks:
/// skips only root-level dot-entries (such as a local `.relate/` sidecar
/// or lock marker left in a tracked checkout) while preserving every
/// nested entry — including nested dot-markers, `.rl` bundles, and Unix
/// symlinks — and returning the store-relative paths written.
pub fn copy_dir_preserving_nested(from: &Path, to: &Path) -> Vec<String> {
    copy_host_tree(from, to, WalkPolicy::PreserveNested)
}

/// Copy a host directory tree into a VFS at its root.
pub fn copy_dir_into_vfs(from: &Path, vfs: &dyn Vfs) {
    copy_tree(from, "", WalkPolicy::VaultContent, &mut |rel, entry| {
        let bytes = std::fs::read(entry.path()).unwrap();
        relate_storage::atomic_write(vfs, rel, &bytes).unwrap();
    });
}
